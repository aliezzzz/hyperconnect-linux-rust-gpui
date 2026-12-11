use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    #[serde(default)]
    pub file_transfer: bool,
    #[serde(default)]
    pub clipboard: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub device_type: String,
    pub online: bool,
    pub same_account: bool,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub capabilities: Capabilities,
}

impl Device {
    pub fn kind_label(&self) -> &str {
        match self.device_type.as_str() {
            "phone" => "手机",
            "pad" => "平板",
            "pc" => "电脑",
            _ => "设备",
        }
    }

    pub fn subtitle(&self) -> String {
        self.model_name
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.name.clone())
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatus {
    pub logged_in: bool,
    pub user_id: Option<String>,
    pub display_name: Option<String>,
    pub token_available: bool,
    #[serde(default)]
    pub certs_error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeatureSettings {
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub file_transfer_save_directory: Option<String>,
    #[serde(default)]
    pub download_path: Option<String>,
    #[serde(default)]
    pub clipboard_enabled: bool,
}

impl FeatureSettings {
    pub fn download_dir(&self) -> Option<&str> {
        self.file_transfer_save_directory
            .as_deref()
            .or(self.download_path.as_deref())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Transfer {
    pub operation_id: String,
    pub device_id: String,
    pub device_name: Option<String>,
    pub updated_at_ms: Option<u64>,
    pub direction: String,
    pub status: String,
    pub progress: u8,
    pub current_size: u64,
    pub total_size: u64,
    pub file_name: Option<String>,
    pub save_path: Option<String>,
    pub error: Option<String>,
}

impl Transfer {
    pub fn from_event(params: &Value) -> Option<Self> {
        Some(Self {
            operation_id: params.get("operationId")?.as_str()?.to_owned(),
            device_id: params
                .get("deviceId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            device_name: params
                .get("deviceName")
                .and_then(Value::as_str)
                .map(str::to_owned),
            updated_at_ms: params.get("updatedAtMs").and_then(Value::as_u64),
            direction: params
                .get("direction")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            status: params
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            progress: params
                .get("progress")
                .and_then(Value::as_u64)
                .unwrap_or_default() as u8,
            current_size: params
                .get("currentSize")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
            total_size: params
                .get("totalSize")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
            file_name: params
                .get("fileName")
                .and_then(Value::as_str)
                .map(str::to_owned),
            save_path: params
                .get("savePath")
                .and_then(Value::as_str)
                .map(str::to_owned),
            error: params
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }

    pub fn terminal(&self) -> bool {
        matches!(
            self.status.as_str(),
            "completed" | "failed" | "cancelled" | "rejected"
        )
    }

    pub fn status_label(&self) -> &str {
        match self.status.as_str() {
            "pending" => "等待中",
            "waitingPeerConfirm" => "等待手机确认",
            "running" => "传输中",
            "completed" => "已完成",
            "failed" => "失败",
            "cancelled" => "已取消",
            "rejected" => "已拒绝",
            other => other,
        }
    }
}

pub fn format_transfer_date(milliseconds: u64) -> Option<String> {
    let seconds = libc::time_t::try_from(milliseconds / 1000).ok()?;
    let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
    // localtime_r writes the result into this thread's buffer on success.
    let local = unsafe {
        if libc::localtime_r(&seconds, local.as_mut_ptr()).is_null() {
            return None;
        }
        local.assume_init()
    };
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local.tm_year + 1900,
        local.tm_mon + 1,
        local.tm_mday,
        local.tm_hour,
        local.tm_min
    ))
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
