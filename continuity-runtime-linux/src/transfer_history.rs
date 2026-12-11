use mi_continuity_linux::{private, share_queue::TransferUpdate};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs::File,
    io::Read,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const FILE_NAME: &str = "transfer-history.json";
const HISTORY_LIMIT: usize = 80;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    #[serde(flatten)]
    pub transfer: TransferUpdate,
    device_name: Option<String>,
    updated_at_ms: u64,
}

#[derive(Default)]
pub struct History {
    finished: VecDeque<Record>,
    active: VecDeque<Record>,
    revision: u64,
}

impl History {
    pub fn load(dir: &Path) -> Self {
        match Self::read(dir) {
            Ok(history) => history,
            Err(error) => {
                eprintln!("[Continuity] Cannot read transfer history: {error:#}");
                Self::default()
            }
        }
    }

    fn read(dir: &Path) -> anyhow::Result<Self> {
        let file = match File::open(dir.join(FILE_NAME)) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error.into()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
        anyhow::ensure!(bytes.len() as u64 <= MAX_FILE_BYTES, "file is too large");
        let records: Vec<Record> = serde_json::from_slice(&bytes)?;
        let mut finished = VecDeque::new();
        for record in records
            .into_iter()
            .filter(|record| record.transfer.terminal())
        {
            push_recent(&mut finished, record);
        }
        Ok(Self {
            finished,
            ..Self::default()
        })
    }

    pub fn update(
        &mut self,
        mut transfer: TransferUpdate,
        device_name: Option<String>,
        dir: &Path,
    ) -> Option<(&Record, u64)> {
        let id = &transfer.operation_id;
        if self
            .finished
            .iter()
            .any(|record| &record.transfer.operation_id == id)
        {
            return None;
        }
        let previous = self
            .active
            .iter()
            .position(|record| &record.transfer.operation_id == id)
            .and_then(|index| self.active.remove(index));
        if let Some(previous) = &previous {
            if transfer.file_name.is_none() {
                transfer.file_name = previous.transfer.file_name.clone();
            }
        }
        let updated_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let record = Record {
            transfer,
            device_name: device_name.or_else(|| previous.and_then(|record| record.device_name)),
            updated_at_ms,
        };
        let records = if record.transfer.terminal() {
            push_recent(&mut self.finished, record);
            if let Err(error) = serde_json::to_vec(&self.finished)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| private::save(&dir.join(FILE_NAME), &bytes))
            {
                eprintln!("[Continuity] Cannot save transfer history: {error:#}");
            }
            &self.finished
        } else {
            push_recent(&mut self.active, record);
            &self.active
        };
        self.revision += 1;
        records.back().map(|record| (record, self.revision))
    }

    pub fn snapshot(&self) -> serde_json::Value {
        let mut records: Vec<_> = self.finished.iter().chain(&self.active).collect();
        records.sort_by_key(|record| record.updated_at_ms);
        records.drain(..records.len().saturating_sub(HISTORY_LIMIT));
        serde_json::json!({ "transfers": records, "revision": self.revision })
    }
}

fn push_recent(records: &mut VecDeque<Record>, record: Record) {
    records.retain(|previous| previous.transfer.operation_id != record.transfer.operation_id);
    records.push_back(record);
    if records.len() > HISTORY_LIMIT {
        records.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_result_replaces_progress_and_survives_reload() {
        let dir = std::env::temp_dir().join(format!(
            "hc-history-test-{:016x}",
            u64::from_ne_bytes(private::random().unwrap())
        ));
        let mut history = History::default();
        let mut transfer = TransferUpdate {
            operation_id: "recv-test".into(),
            device_id: "phone".into(),
            direction: "receive".into(),
            status: "running".into(),
            progress: 50,
            current_size: 2,
            total_size: 4,
            file_name: Some("照片.png".into()),
            file_count: 1,
            save_path: Some("/tmp/received".into()),
            error: None,
        };
        history.update(transfer.clone(), Some("测试手机".into()), &dir);
        assert_eq!(history.snapshot()["transfers"][0]["status"], "running");
        assert!(!dir.join(FILE_NAME).exists());

        let stale_progress = transfer.clone();
        transfer.status = "completed".into();
        transfer.progress = 100;
        transfer.current_size = 4;
        transfer.file_name = None;
        history.update(transfer, None, &dir);
        assert!(history.update(stale_progress, None, &dir).is_none());
        assert_eq!(history.snapshot()["revision"], 2);

        let reloaded = History::read(&dir).unwrap().snapshot();
        let records = reloaded["transfers"].as_array().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["status"], "completed");
        assert_eq!(records[0]["deviceName"], "测试手机");
        assert_eq!(records[0]["fileName"], "照片.png");
        assert_eq!(records[0]["savePath"], "/tmp/received");
        assert!(records[0]["updatedAtMs"].as_u64().unwrap() > 0);
        std::fs::remove_file(dir.join(FILE_NAME)).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
