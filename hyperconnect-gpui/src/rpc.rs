//! Unix-socket JSON-RPC client for the continuity daemon.
//!
//! The daemon owns all networking state. The UI is a thin client which can
//! disconnect and reconnect without interrupting transfers or clipboard sync.

use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::OpenOptions,
    io::{Read, Write},
    os::fd::AsRawFd,
    os::unix::{fs::OpenOptionsExt, net::UnixStream},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

pub fn socket_path() -> String {
    for var in ["HYPERCONNECT_SOCKET", "MICLAW_INTERCONNECT_SOCK"] {
        if let Ok(value) = std::env::var(var) {
            if !value.is_empty() {
                return value;
            }
        }
    }
    let uid = unsafe { libc::getuid() };
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
        if !xdg.is_empty() {
            return format!("{xdg}/hyperconnect-continuity.sock");
        }
    }
    format!("/tmp/hyperconnect-continuity-{uid}.sock")
}

fn daemon_binary() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let candidate = parent.join("mi-continuity-linux");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join("mi-continuity-linux"))
            .find(|candidate| candidate.is_file())
    })
}

pub fn stop_daemon() -> Result<()> {
    let path = socket_path();
    let stream = match UnixStream::connect(&path) {
        Ok(stream) => stream,
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(());
        }
        Err(err) => return Err(err).context("无法连接当前守护进程"),
    };
    let expected = daemon_binary()
        .context("找不到用于重启的 mi-continuity-linux")?
        .canonicalize()?;
    let mut credentials = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            credentials.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error()).context("无法识别守护进程");
    }
    let credentials = unsafe { credentials.assume_init() };
    anyhow::ensure!(
        credentials.pid > 0 && credentials.uid == unsafe { libc::getuid() },
        "套接字不属于当前用户的守护进程"
    );
    let running = std::fs::read_link(format!("/proc/{}/exe", credentials.pid))?;
    // Linux appends this suffix after Cargo replaces a running executable.
    let mut replaced = expected.as_os_str().to_owned();
    replaced.push(" (deleted)");
    anyhow::ensure!(
        running == expected || running.as_os_str() == replaced,
        "当前套接字由另一套安装占用：{}",
        running.display()
    );
    if unsafe { libc::kill(credentials.pid, libc::SIGTERM) } != 0 {
        return Err(std::io::Error::last_os_error()).context("无法停止守护进程");
    }
    for _ in 0..40 {
        if let Err(err) = UnixStream::connect(&path) {
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) {
                return Ok(());
            }
            return Err(err).context("无法确认守护进程已停止");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    anyhow::bail!("等待守护进程退出超时")
}

fn ensure_daemon() {
    let path = socket_path();
    if UnixStream::connect(&path).is_ok() {
        return;
    }
    let Some(daemon) = daemon_binary() else {
        return;
    };
    let log_path = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|home| home.join(".local/share"))
        })
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("hyperconnect-gpui/daemon.log");
    let mut command = Command::new(daemon);
    command.stdin(Stdio::null());
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&log_path)
    {
        Ok(file) => {
            if let Ok(stdout) = file.try_clone() {
                command.stdout(stdout);
            }
            command.stderr(file);
        }
        Err(_) => {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    let _ = command.spawn();
}

pub struct RpcClient {
    writer: Mutex<UnixStream>,
    next_id: AtomicU64,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Result<Value, String>>>>>,
    events: async_channel::Sender<Value>,
}

impl RpcClient {
    pub fn connect() -> Result<(Arc<Self>, async_channel::Receiver<Value>)> {
        ensure_daemon();
        let path = socket_path();
        let stream = (0..40)
            .find_map(|_| {
                if let Ok(stream) = UnixStream::connect(&path) {
                    Some(stream)
                } else {
                    std::thread::sleep(Duration::from_millis(250));
                    None
                }
            })
            .with_context(|| format!("无法连接互联守护进程: {path}"))?;

        let mut reader = stream.try_clone().context("无法克隆 socket")?;
        let (event_tx, event_rx) = async_channel::unbounded();
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let client = Arc::new(Self {
            writer: Mutex::new(stream),
            next_id: AtomicU64::new(1),
            pending: pending.clone(),
            events: event_tx,
        });

        let weak = Arc::downgrade(&client);
        let thread_client = client.clone();
        std::thread::spawn(move || {
            let mut len_buf = [0u8; 4];
            loop {
                if reader.read_exact(&mut len_buf).is_err() {
                    break;
                }
                let len = u32::from_be_bytes(len_buf) as usize;
                if len == 0 || len > 16 * 1024 * 1024 {
                    break;
                }
                let mut body = vec![0u8; len];
                if reader.read_exact(&mut body).is_err() {
                    break;
                }
                let Ok(message) = serde_json::from_slice::<Value>(&body) else {
                    continue;
                };
                if std::env::var_os("HYPERCONNECT_DEBUG").is_some() {
                    eprintln!("[rpc] <- {message}");
                }
                if let Some(id) = message.get("id").and_then(Value::as_u64) {
                    let result = if let Some(error) = message.get("error") {
                        Err(error.to_string())
                    } else {
                        Ok(message.get("result").cloned().unwrap_or(Value::Null))
                    };
                    if let Some(sender) = thread_client.pending.lock().unwrap().remove(&id) {
                        let _ = sender.send(result);
                    }
                } else if message.get("method").is_some() {
                    let _ = thread_client.events.send_blocking(message);
                }
            }
            if let Some(client) = weak.upgrade() {
                for (_, sender) in client.pending.lock().unwrap().drain() {
                    let _ = sender.send(Err("互联守护进程已断开连接".to_owned()));
                }
            }
        });

        Ok((client, event_rx))
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value> {
        if std::env::var_os("HYPERCONNECT_DEBUG").is_some() {
            let mut printable = params.clone();
            if method == "interconnect.syncAccount" {
                if let Some(object) = printable.as_object_mut() {
                    if object.contains_key("passToken") {
                        object.insert("passToken".to_owned(), Value::String("***".to_owned()));
                    }
                }
            }
            eprintln!("[rpc] -> {method} {printable}");
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = mpsc::channel();
        self.pending.lock().unwrap().insert(id, sender);
        let body = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))?;
        {
            let mut writer = self.writer.lock().unwrap();
            writer.write_all(&(body.len() as u32).to_be_bytes())?;
            writer.write_all(&body)?;
            writer.flush()?;
        }
        let result = receiver.recv_timeout(Duration::from_secs(15));
        if result.is_err() {
            self.pending.lock().unwrap().remove(&id);
        }
        let result = result.map_err(|_| anyhow::anyhow!("RPC 调用超时: {method}"))?;
        result.map_err(|error| anyhow::anyhow!(error))
    }
}
