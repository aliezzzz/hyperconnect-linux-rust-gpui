//! Linux continuity-runtime JSON-RPC host for HyperConnect AI (小米互传).
mod transfer_history;

use mi_continuity_linux::{
    account,
    handshake::{self, SessionConfig, SyncEvent},
    mdns::{DiscoveredEndpoint, MdnsBrowser},
    private,
    share_queue::{self, ProgressSink, TransferUpdate},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{IpAddr, SocketAddr},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone)]
struct DeviceEntry {
    id: String,
    name: String,
    device_type: String,
    addr: SocketAddr,
    online: bool,
    same_account: bool,
    can_share: bool,
    model_name: String,
}

#[derive(Clone)]
struct ActiveTransfer {
    operation_id: String,
    device_id: String,
    status: String,
    progress: u8,
    running: bool,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct CachedEndpoint {
    addr: SocketAddr,
    device_id_hex: String,
    device_type: u8,
    model: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct RuntimeSettings {
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default)]
    download_dir: Option<PathBuf>,
    #[serde(default = "default_true")]
    clipboard_enabled: bool,
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        Self {
            device_name: None,
            download_dir: None,
            clipboard_enabled: true,
        }
    }
}

fn default_true() -> bool {
    true
}

fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("settings.json")
}

fn load_settings(data_dir: &Path) -> RuntimeSettings {
    std::fs::read(settings_path(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn mitalk_id_path(data_dir: &Path) -> PathBuf {
    data_dir.join("mitalk-id.txt")
}

fn load_mitalk_id(data_dir: &Path) -> Option<String> {
    std::fs::read_to_string(mitalk_id_path(data_dir))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn save_mitalk_id(data_dir: &Path, id: &str) {
    let _ = private::save(&mitalk_id_path(data_dir), id.as_bytes());
}

fn local_continuity_id(data_dir: &Path) -> Option<String> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let raw = std::fs::read_to_string(data_dir.join("device.json")).ok()?;
    let identity: account::DeviceIdentity = serde_json::from_str(&raw).ok()?;
    let bytes = URL_SAFE_NO_PAD.decode(&identity.did).ok()?;
    Some(bytes.iter().map(|b| format!("{b:02X}")).collect())
}

fn endpoint_cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("last-endpoints.json")
}

fn load_cached_endpoints(data_dir: &Path) -> Vec<CachedEndpoint> {
    let Ok(raw) = std::fs::read_to_string(endpoint_cache_path(data_dir)) else {
        return Vec::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_cached_endpoints(data_dir: &Path, items: &[CachedEndpoint]) {
    if let Ok(json) = serde_json::to_string_pretty(items) {
        let _ = private::save(&endpoint_cache_path(data_dir), json.as_bytes());
    }
}

fn fallback_endpoints_from_cache(
    cached: &[CachedEndpoint],
    peer_ips: &[IpAddr],
) -> Vec<DiscoveredEndpoint> {
    let mut out = Vec::new();
    let mut seen_addrs = Vec::new();
    let now = Instant::now();

    // Prioritize known live peer IPs (e.g. ADB / manual probe) paired with cached KCP ports.
    let mut ports = Vec::new();
    for c in cached {
        if !ports.contains(&c.addr.port()) {
            ports.push(c.addr.port());
        }
    }
    for &ip in peer_ips {
        for &port in &ports {
            let addr = SocketAddr::new(ip, port);
            if !seen_addrs.contains(&addr) {
                seen_addrs.push(addr);
                let tmpl = cached.iter().find(|c| c.addr.port() == port);
                out.push(DiscoveredEndpoint {
                    addr,
                    device_id_hex: tmpl
                        .map(|c| c.device_id_hex.clone())
                        .unwrap_or_else(|| format!("peer-{ip}")),
                    device_type: tmpl.map(|c| c.device_type).unwrap_or(1),
                    model: tmpl.and_then(|c| c.model.clone()),
                    last_seen: now,
                });
            }
        }
    }
    for c in cached {
        if !seen_addrs.contains(&c.addr) {
            seen_addrs.push(c.addr);
            out.push(DiscoveredEndpoint {
                addr: c.addr,
                device_id_hex: c.device_id_hex.clone(),
                device_type: c.device_type,
                model: c.model.clone(),
                last_seen: now,
            });
        }
    }
    out
}

struct RuntimeState {
    device_name: Option<String>,
    data_dir: PathBuf,
    download_dir: PathBuf,
    privacy_agreed: bool,
    clipboard_enabled: bool,
    logged_in: bool,
    user_id: Option<String>,
    c_user_id: Option<String>,
    pass_token: Option<String>,
    nick_name: Option<String>,
    session: Option<account::Session>,
    certs_ready: bool,
    certs_error: Option<String>,
    mitalk_id: Option<String>,
    republish_sessions: bool,
    discovered: HashMap<SocketAddr, DiscoveredEndpoint>,
    cached_endpoints: Vec<CachedEndpoint>,
    manual_probe_ips: Vec<IpAddr>,
    devices: HashMap<SocketAddr, DeviceEntry>,
    selected_device_id: Option<String>,
    active_transfer: Option<ActiveTransfer>,
    transfer_history: transfer_history::History,
    force_mdns_refresh: bool,
    seq: u64,
}

impl RuntimeState {
    fn settings(&self) -> RuntimeSettings {
        RuntimeSettings {
            device_name: self.device_name.clone(),
            download_dir: Some(self.download_dir.clone()),
            clipboard_enabled: self.clipboard_enabled,
        }
    }

    fn persist_settings(&self) {
        if let Ok(bytes) = serde_json::to_vec_pretty(&self.settings()) {
            let _ = private::save(&settings_path(&self.data_dir), &bytes);
        }
    }

    fn device_list_json(&self) -> Vec<Value> {
        let mut list: Vec<&DeviceEntry> = self.devices.values().collect();
        list.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        let mut seen_ids = std::collections::HashSet::new();
        list.retain(|d| seen_ids.insert(d.id.clone()));
        let has_selected = self
            .selected_device_id
            .as_ref()
            .is_some_and(|sid| list.iter().any(|d| &d.id == sid));
        list.into_iter()
            .enumerate()
            .map(|(idx, d)| {
                let selected = if has_selected {
                    self.selected_device_id.as_deref() == Some(d.id.as_str())
                } else {
                    idx == 0
                };
                json!({
                    "id": d.id,
                    "name": d.name,
                    "type": d.device_type,
                    "online": d.online,
                    "selected": selected,
                    "sameAccount": d.same_account,
                    "history": true,
                    "interconnectEligible": d.same_account,
                    "connectionState": if d.online { "connected" } else { "offline" },
                    "modelCode": d.device_type,
                    "modelName": d.model_name,
                    "marketName": d.model_name,
                    "capabilities": {
                        "fileTransfer": d.can_share,
                        "clipboard": d.online && d.same_account,
                        "networkCollaboration": false,
                        "hotspot": false,
                        "distributedCamera": false,
                        "padExtension": false
                    }
                })
            })
            .collect()
    }
}

fn default_download_dir() -> PathBuf {
    let base = if let Some(xdg) = std::env::var_os("XDG_DOWNLOAD_DIR") {
        let p = PathBuf::from(xdg);
        if p.is_absolute() { Some(p) } else { None }
    } else {
        None
    };
    let base = base.unwrap_or_else(|| {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        let user_dirs = home.join(".config/user-dirs.dirs");
        if let Ok(content) = std::fs::read_to_string(&user_dirs) {
            for line in content.lines() {
                if let Some(val) = line.trim().strip_prefix("XDG_DOWNLOAD_DIR=") {
                    let cleaned = val
                        .trim_matches('"')
                        .replace("$HOME", &home.to_string_lossy());
                    let p = PathBuf::from(cleaned);
                    if p.is_absolute() {
                        return p;
                    }
                }
            }
        }
        home.join("Downloads")
    });
    if base.file_name().is_some_and(|n| n == "HyperConnect") {
        base
    } else {
        base.join("HyperConnect")
    }
}

fn data_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/tmp"))
                .join(".local/share")
        });
    base.join("hyperconnect-continuity")
}

fn send_frame(tx: &mpsc::Sender<Vec<u8>>, val: &Value) {
    if let Ok(bytes) = serde_json::to_vec(val) {
        let len = (bytes.len() as u32).to_be_bytes();
        let mut frame = Vec::with_capacity(4 + bytes.len());
        frame.extend_from_slice(&len);
        frame.extend_from_slice(&bytes);
        let _ = tx.send(frame);
    }
}

fn emit_event(tx: &mpsc::Sender<Vec<u8>>, method: &str, params: Value) {
    send_frame(
        tx,
        &json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        }),
    );
}

fn emit_devices(state: &Arc<Mutex<RuntimeState>>, tx: &mpsc::Sender<Vec<u8>>) {
    let devices = {
        let guard = state.lock().unwrap();
        guard.device_list_json()
    };
    emit_event(
        tx,
        "interconnect.deviceListChanged",
        json!({ "devices": devices }),
    );
    emit_event(
        tx,
        "interconnect.fileTransferDeviceListChanged",
        json!({ "devices": devices }),
    );
}

fn enroll_account_background(state: Arc<Mutex<RuntimeState>>) {
    let (user_id, c_user_id, pass_token, dir) = {
        let guard = state.lock().unwrap();
        let Some(uid) = guard.user_id.clone() else {
            return;
        };
        let Some(pt) = guard.pass_token.clone() else {
            return;
        };
        (uid, guard.c_user_id.clone(), pt, guard.data_dir.clone())
    };
    std::thread::spawn(move || {
        let session_path = dir.join("session.json");
        let requested_type = mi_continuity_linux::networking::device_type();
        let matching_device_cert =
            account::device_certificate_matches(&dir, &user_id, requested_type);
        let cached_ok = account::read_session(&session_path)
            .ok()
            .filter(|s| s.user_id == user_id);
        // Switching back to the compatibility profile only needs a new device
        // certificate when the account session and its certificate still work.
        let session = if let Some(s) = cached_ok.filter(|s| {
            if !dir.join("lv2-cert.pem").exists() {
                return false;
            }
            if matching_device_cert {
                return true;
            }
            if let Err(err) = account::device_certificate(s, &dir) {
                eprintln!(
                    "[Continuity] Device certificate renewal with cached session failed: {err:#}"
                );
                return false;
            }
            true
        }) {
            s
        } else {
            match account::login_with_passtoken(&user_id, c_user_id.as_deref(), &pass_token) {
                Ok(s) => {
                    if let Err(err) = account::account_certificate(&s, &dir.join("lv2-cert.pem")) {
                        eprintln!("[Continuity] lv2Cert enrollment failed: {err:#}");
                        if let Ok(mut g) = state.lock() {
                            g.certs_error = Some(format!("{err:#}"));
                        }
                        return;
                    }
                    if let Err(err) = account::device_certificate(&s, &dir) {
                        eprintln!("[Continuity] lyra/getCert enrollment failed: {err:#}");
                        if let Ok(mut g) = state.lock() {
                            g.certs_error = Some(format!("{err:#}"));
                        }
                        return;
                    }
                    if let Ok(bytes) = serde_json::to_vec(&s) {
                        let _ = private::save(&session_path, &bytes);
                    }
                    s
                }
                Err(err) => {
                    eprintln!("[Continuity] passToken -> miconnect login failed: {err:#}");
                    if let Ok(mut g) = state.lock() {
                        g.certs_error = Some(format!("{err:#}"));
                    }
                    return;
                }
            }
        };

        eprintln!(
            "[Continuity] Xiaomi miconnect certificates ready for user {}",
            session.user_id
        );
        if let Ok(mut g) = state.lock() {
            g.session = Some(session);
            g.certs_ready = true;
            g.certs_error = None;
        }
    });
}

fn device_type_str(t: u64) -> &'static str {
    match t {
        1 => "phone",
        2 | 3 => "pad",
        4 | 5 | 14 | 21 => "pc",
        _ => "phone",
    }
}

fn emit_transfer_update(
    state: &Arc<Mutex<RuntimeState>>,
    tx: &mpsc::Sender<Vec<u8>>,
    u: TransferUpdate,
    fallback_device_name: Option<&str>,
) {
    let Ok(mut g) = state.lock() else { return };
    let device_name = g
        .devices
        .values()
        .find(|device| device.id == u.device_id)
        .map(|device| device.name.clone())
        .or_else(|| fallback_device_name.map(str::to_owned));
    let active = (!u.terminal()).then(|| ActiveTransfer {
        operation_id: u.operation_id.clone(),
        device_id: u.device_id.clone(),
        status: u.status.clone(),
        progress: u.progress,
        running: true,
    });
    let data_dir = g.data_dir.clone();
    let Some((record, revision)) = g.transfer_history.update(u, device_name, &data_dir) else {
        return;
    };
    let operation_id = record.transfer.operation_id.clone();
    let mut payload = json!(record);
    payload["revision"] = json!(revision);
    if active.is_some()
        || g.active_transfer
            .as_ref()
            .is_some_and(|t| t.operation_id == operation_id)
    {
        g.active_transfer = active;
    }
    // Queue progress in the same order as the updates to the history.
    emit_event(tx, "interconnect.transferProgress", payload);
}

fn start_supervisor(
    state: Arc<Mutex<RuntimeState>>,
    tx: mpsc::Sender<Vec<u8>>,
    stop: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let mut browser = match MdnsBrowser::new() {
            Ok(b) => Some(b),
            Err(err) => {
                eprintln!("[Continuity] Failed to bind mDNS socket: {err:#}");
                None
            }
        };
        struct SessionHandle {
            handle: std::thread::JoinHandle<()>,
            stop: Arc<AtomicBool>,
        }
        let mut sessions: HashMap<SocketAddr, SessionHandle> = HashMap::new();

        while !stop.load(Ordering::Relaxed) {
            let (
                ready,
                refresh,
                republish,
                session_opt,
                data_dir,
                receive_dir,
                mitalk_id,
                clipboard_enabled,
                device_name,
                cached_snapshot,
                manual_ips,
            ) = {
                let mut g = state.lock().unwrap();
                let r = g.privacy_agreed && g.logged_in && g.certs_ready && g.session.is_some();
                let ref_now = g.force_mdns_refresh;
                let rep_now = g.republish_sessions;
                g.force_mdns_refresh = false;
                g.republish_sessions = false;
                (
                    r,
                    ref_now,
                    rep_now,
                    g.session.clone(),
                    g.data_dir.clone(),
                    g.download_dir.clone(),
                    g.mitalk_id.clone(),
                    g.clipboard_enabled,
                    g.device_name.clone(),
                    g.cached_endpoints.clone(),
                    g.manual_probe_ips.clone(),
                )
            };

            if republish {
                // Keep each slot until its old session finishes cleaning up.
                for s in sessions.values() {
                    s.stop.store(true, Ordering::Relaxed);
                }
            }

            if let Some(b) = browser.as_mut() {
                let mut unicast_peers = manual_ips.clone();
                for ep in &cached_snapshot {
                    let ip = ep.addr.ip();
                    if !unicast_peers.contains(&ip) {
                        unicast_peers.push(ip);
                    }
                }
                b.set_unicast_peers(unicast_peers.clone());
                if refresh {
                    b.send_query();
                }
                let live_eps = b.poll();
                let mut cache_to_save: Option<Vec<CachedEndpoint>> = None;
                let effective_eps = if !live_eps.is_empty() {
                    let new_cache: Vec<CachedEndpoint> = live_eps
                        .iter()
                        .map(|ep| CachedEndpoint {
                            addr: ep.addr,
                            device_id_hex: ep.device_id_hex.clone(),
                            device_type: ep.device_type,
                            model: ep.model.clone(),
                        })
                        .collect();
                    if new_cache != cached_snapshot {
                        cache_to_save = Some(new_cache);
                    }
                    live_eps
                } else {
                    fallback_endpoints_from_cache(&cached_snapshot, &unicast_peers)
                };

                let mut changed = false;
                {
                    let mut g = state.lock().unwrap();
                    if let Some(ref updated_cache) = cache_to_save {
                        g.cached_endpoints = updated_cache.clone();
                        save_cached_endpoints(&g.data_dir, updated_cache);
                    }
                    let mut current_addrs = std::collections::HashSet::new();
                    for ep in &effective_eps {
                        current_addrs.insert(ep.addr);
                        g.discovered.insert(ep.addr, ep.clone());
                    }
                    g.discovered.retain(|addr, _| current_addrs.contains(addr));
                    let before = g.devices.len();
                    g.devices.retain(|addr, _| {
                        current_addrs.contains(addr) || share_queue::is_connected(*addr)
                    });
                    if g.devices.len() != before {
                        changed = true;
                    }
                }
                if changed {
                    emit_devices(&state, &tx);
                }
            }

            if !ready {
                for (_, s) in sessions.drain() {
                    s.stop.store(true, Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }

            let session = session_opt.unwrap();
            let targets: Vec<DiscoveredEndpoint> = {
                let g = state.lock().unwrap();
                g.discovered.values().cloned().collect()
            };

            let target_addrs: std::collections::HashSet<SocketAddr> =
                targets.iter().map(|e| e.addr).collect();
            sessions.retain(|addr, s| {
                if !target_addrs.contains(addr) && !share_queue::is_connected(*addr) {
                    s.stop.store(true, Ordering::Relaxed);
                }
                if s.handle.is_finished() {
                    let mut removed = false;
                    if let Ok(mut g) = state.lock() {
                        removed = g.devices.remove(addr).is_some();
                    }
                    if removed {
                        emit_devices(&state, &tx);
                    }
                    false
                } else {
                    true
                }
            });

            for ep in targets {
                sessions.entry(ep.addr).or_insert_with(|| {
                    let s_stop = Arc::new(AtomicBool::new(false));
                    let s_stop_c = s_stop.clone();
                    let st = state.clone();
                    let tx_c = tx.clone();
                    let cfg = SessionConfig {
                        device_name: device_name.clone(),
                        data_dir: data_dir.clone(),
                        receive_dir: receive_dir.clone(),
                        session: session.clone(),
                        mitalk_id: mitalk_id.clone(),
                        clipboard_enabled,
                    };
                    let fallback_model = ep.model.clone().unwrap_or_else(|| "Xiaomi Device".into());
                    let fallback_type = device_type_str(u64::from(ep.device_type)).to_owned();
                    let addr = ep.addr;

                    let handle = std::thread::spawn(move || {
                        let mut backoff = 2u64;
                        while !s_stop_c.load(Ordering::Relaxed) {
                            let st_ev = st.clone();
                            let tx_ev = tx_c.clone();
                            let fm = fallback_model.clone();
                            let ft = fallback_type.clone();
                            let recv_dir_str = cfg.receive_dir.to_string_lossy().into_owned();
                            let incoming_meta: Mutex<HashMap<String, (String, usize, u64)>> =
                                Mutex::new(HashMap::new());
                            let res = handshake::sync_target(&cfg, addr, &s_stop_c, &|ev| {
                                match ev {
                                    SyncEvent::Connected => {
                                        share_queue::set_connected(addr, true);
                                    }
                                    SyncEvent::PeerCapabilities(peer) => {
                                        let dev_type = device_type_str(peer.device_type);
                                        let peer_id = peer.id.clone();
                                        let peer_cid: String = peer_id.chars().take(8).collect();
                                        let peer_name = if peer.name.is_empty() {
                                            fm.clone()
                                        } else {
                                            peer.name.clone()
                                        };
                                        let peer_services = peer.services.clone();
                                        let entry = DeviceEntry {
                                            id: peer.id.clone(),
                                            name: peer_name.clone(),
                                            device_type: dev_type.into(),
                                            addr,
                                            online: true,
                                            same_account: true,
                                            can_share: peer.can_share_files(),
                                            model_name: fm.clone(),
                                        };
                                        if let Ok(mut g) = st_ev.lock() {
                                            g.devices.retain(|existing_addr, d| {
                                                *existing_addr == addr || d.id != peer.id
                                            });
                                            g.devices.insert(addr, entry);
                                        }
                                        emit_devices(&st_ev, &tx_ev);
                                        emit_event(
                                            &tx_ev,
                                            "continuity.event.transport_restored",
                                            json!({}),
                                        );
                                        let dev_obj = json!({
                                            "continuityId": peer_cid,
                                            "deviceName": peer_name,
                                            "deviceType": dev_type,
                                            "hasWlan": true
                                        });
                                        emit_event(
                                            &tx_ev,
                                            "continuity.event.device_presence",
                                            json!({
                                                "state": "online",
                                                "device": dev_obj
                                            }),
                                        );
                                        for svc in peer_services {
                                            if svc.name == "assistantA2a" || svc.name == "assistantFile" {
                                                use base64::{Engine, engine::general_purpose::STANDARD};
                                                let mut ev = json!({
                                                    "serviceName": svc.name,
                                                    "source": "service",
                                                    "state": "online",
                                                    "device": dev_obj
                                                });
                                                if !svc.data.is_empty() {
                                                    ev["serviceDataBase64"] =
                                                        json!(STANDARD.encode(&svc.data));
                                                }
                                                emit_event(
                                                    &tx_ev,
                                                    "continuity.event.service_presence",
                                                    ev,
                                                );
                                            }
                                        }
                                    }
                                    SyncEvent::IncomingStarted {
                                        operation_id,
                                        file_name,
                                        file_count,
                                        total_size,
                                    } => {
                                        if let Ok(mut m) = incoming_meta.lock() {
                                            m.insert(
                                                operation_id.clone(),
                                                (file_name.clone(), file_count, total_size),
                                            );
                                        }
                                        let dev_id = st_ev
                                            .lock()
                                            .ok()
                                            .and_then(|g| g.devices.get(&addr).map(|d| d.id.clone()))
                                            .unwrap_or_else(|| addr.to_string());
                                        emit_transfer_update(
                                            &st_ev,
                                            &tx_ev,
                                            TransferUpdate {
                                                operation_id,
                                                device_id: dev_id,
                                                direction: "receive".into(),
                                                status: "running".into(),
                                                progress: 0,
                                                current_size: 0,
                                                total_size,
                                                file_name: Some(file_name),
                                                file_count,
                                                save_path: Some(recv_dir_str.clone()),
                                                error: None,
                                            },
                                            Some(&fm),
                                        );
                                    }
                                    SyncEvent::IncomingProgress {
                                        operation_id,
                                        received,
                                        total,
                                    } => {
                                        let meta = incoming_meta
                                            .lock()
                                            .ok()
                                            .and_then(|m| m.get(&operation_id).cloned());
                                        let (file_name, file_count) = match meta {
                                            Some((n, c, _)) => (Some(n), c),
                                            None => (None, 1),
                                        };
                                        let dev_id = st_ev
                                            .lock()
                                            .ok()
                                            .and_then(|g| g.devices.get(&addr).map(|d| d.id.clone()))
                                            .unwrap_or_else(|| addr.to_string());
                                        let pct = if total == 0 {
                                            100
                                        } else {
                                            ((u128::from(received) * 100) / u128::from(total))
                                                .min(100) as u8
                                        };
                                        emit_transfer_update(
                                            &st_ev,
                                            &tx_ev,
                                            TransferUpdate {
                                                operation_id,
                                                device_id: dev_id,
                                                direction: "receive".into(),
                                                status: "running".into(),
                                                progress: pct,
                                                current_size: received,
                                                total_size: total,
                                                file_name,
                                                file_count,
                                                save_path: Some(recv_dir_str.clone()),
                                                error: None,
                                            },
                                            Some(&fm),
                                        );
                                    }
                                    SyncEvent::IncomingCompleted {
                                        operation_id,
                                        files,
                                    } => {
                                        let meta = incoming_meta
                                            .lock()
                                            .ok()
                                            .and_then(|mut m| m.remove(&operation_id));
                                        let (file_name, meta_count, total_size) = match meta {
                                            Some((n, c, sz)) => (Some(n), c, sz.max(1)),
                                            None => (None, files as usize, 1),
                                        };
                                        let dev_id = st_ev
                                            .lock()
                                            .ok()
                                            .and_then(|g| g.devices.get(&addr).map(|d| d.id.clone()))
                                            .unwrap_or_else(|| addr.to_string());
                                        emit_transfer_update(
                                            &st_ev,
                                            &tx_ev,
                                            TransferUpdate {
                                                operation_id,
                                                device_id: dev_id,
                                                direction: "receive".into(),
                                                status: "completed".into(),
                                                progress: 100,
                                                current_size: total_size,
                                                total_size,
                                                file_name,
                                                file_count: (files as usize).max(meta_count),
                                                save_path: Some(recv_dir_str.clone()),
                                                error: None,
                                            },
                                            Some(&fm),
                                        );
                                    }
                                    SyncEvent::IncomingFailed {
                                        operation_id,
                                        error,
                                    } => {
                                        let meta = incoming_meta
                                            .lock()
                                            .ok()
                                            .and_then(|mut m| m.remove(&operation_id));
                                        let (file_name, file_count, total_size) = match meta {
                                            Some((n, c, sz)) => (Some(n), c, sz),
                                            None => (None, 1, 0),
                                        };
                                        let dev_id = st_ev
                                            .lock()
                                            .ok()
                                            .and_then(|g| g.devices.get(&addr).map(|d| d.id.clone()))
                                            .unwrap_or_else(|| addr.to_string());
                                        emit_transfer_update(
                                            &st_ev,
                                            &tx_ev,
                                            TransferUpdate {
                                                operation_id,
                                                device_id: dev_id,
                                                direction: "receive".into(),
                                                status: "failed".into(),
                                                progress: 0,
                                                current_size: 0,
                                                total_size,
                                                file_name,
                                                file_count,
                                                save_path: None,
                                                error: Some(error),
                                            },
                                            Some(&fm),
                                        );
                                    }
                                    SyncEvent::ClipboardSent(n) => {
                                        eprintln!("[Continuity] Clipboard -> phone synced ({n})");
                                    }
                                    SyncEvent::ClipboardReceived(n) => {
                                        eprintln!("[Continuity] Phone -> Linux clipboard updated ({n} bytes)");
                                    }
                                    SyncEvent::ClipboardImageOffered => {
                                        eprintln!("[Continuity] Clipboard image offered to phone");
                                    }
                                    _ => {}
                                }
                            });
                            let unfinished = incoming_meta.into_inner().unwrap_or_default();
                            if !unfinished.is_empty() {
                                let device_id = st.lock().ok()
                                    .and_then(|g| g.devices.get(&addr).map(|device| device.id.clone()))
                                    .unwrap_or_else(|| addr.to_string());
                                for (operation_id, (file_name, file_count, total_size)) in unfinished {
                                    emit_transfer_update(&st, &tx_c, TransferUpdate {
                                        operation_id,
                                        device_id: device_id.clone(),
                                        direction: "receive".into(),
                                        status: "failed".into(),
                                        progress: 0,
                                        current_size: 0,
                                        total_size,
                                        file_name: Some(file_name),
                                        file_count,
                                        save_path: None,
                                        error: Some("连接已结束，接收中断".into()),
                                    }, Some(&fm));
                                }
                            }
                            share_queue::set_connected(addr, false);
                            let removed_dev =
                                st.lock().ok().and_then(|mut g| g.devices.remove(&addr));
                            if let Some(dev) = removed_dev {
                                emit_devices(&st, &tx_c);
                                let cid: String = dev.id.chars().take(8).collect();
                                emit_event(
                                    &tx_c,
                                    "continuity.event.device_presence",
                                    json!({
                                        "state": "offline",
                                        "device": {
                                            "continuityId": cid,
                                            "deviceName": dev.name,
                                            "deviceType": dev.device_type,
                                            "hasWlan": false
                                        }
                                    }),
                                );
                            }
                            if s_stop_c.load(Ordering::Relaxed) {
                                break;
                            }
                            if let Err(err) = res {
                                eprintln!(
                                    "[Continuity] Session to {} ({}) ended: {err:#}; retry in {}s",
                                    addr, ft, backoff
                                );
                                share_queue::fail_pending(addr, &format!("{err:#}"));
                            }
                            for _ in 0..backoff * 4 {
                                if s_stop_c.load(Ordering::Relaxed) {
                                    return;
                                }
                                std::thread::sleep(Duration::from_millis(250));
                            }
                            backoff = (backoff * 2).min(20);
                        }
                    });
                    SessionHandle {
                        handle,
                        stop: s_stop,
                    }
                });
            }

            std::thread::sleep(Duration::from_millis(250));
        }
    });
}

fn handle_rpc(
    method: &str,
    params: &Value,
    state: &Arc<Mutex<RuntimeState>>,
    tx: &mpsc::Sender<Vec<u8>>,
) -> Result<Value, (i64, String)> {
    match method {
        "interconnect.ping" => Ok(json!({ "ok": true })),
        "interconnect.getPlatformStatus" => Ok(json!({
            "platform": "linux",
            "nativeHostAvailable": true,
            "availability": "ready",
            "protocolVersion": "1.0.0",
            "hostVersion": "1.2.0-linux",
            "supportedMethods": [
                "interconnect.ping",
                "interconnect.getPlatformStatus",
                "interconnect.getAccountStatus",
                "interconnect.syncAccount",
                "interconnect.acceptPrivacyConsent",
                "interconnect.withdrawPrivacyConsent",
                "interconnect.listDevices",
                "interconnect.switchDevice",
                "interconnect.removeDevice",
                "interconnect.probeDeviceIp",
                "interconnect.refreshFileTransferDiscovery",
                "interconnect.openFileTransfer",
                "interconnect.sendFileTransfer",
                "interconnect.cancelFileTransfer",
                "interconnect.getFileTransferStatus",
                "interconnect.getTransferHistory",
                "interconnect.getFeatureSettings",
                "interconnect.setFeatureSetting",
                "interconnect.getNetworkStatus",
                "interconnect.getPrivateNetworkStatus",
                "interconnect.getLocationAuthorizationStatus",
                "interconnect.requestLocationPermission",
                "interconnect.checkEnv"
            ]
        })),
        "interconnect.getAccountStatus" => {
            let g = state.lock().unwrap();
            Ok(json!({
                "loggedIn": g.logged_in,
                "userId": g.user_id,
                "displayName": g.nick_name.clone().or_else(|| g.user_id.clone()),
                "tokenAvailable": g.certs_ready,
                "certsError": g.certs_error,
                "source": "native-host"
            }))
        }
        "interconnect.syncAccount" => {
            let logged_in = params
                .get("loggedIn")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !logged_in {
                let mut g = state.lock().unwrap();
                g.logged_in = false;
                g.user_id = None;
                g.c_user_id = None;
                g.pass_token = None;
                g.session = None;
                g.certs_ready = false;
                g.devices.clear();
                drop(g);
                emit_devices(state, tx);
                return Ok(json!({ "accepted": true }));
            }
            let uid = params
                .get("userId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let c_uid = params
                .get("cUserId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let pt = params
                .get("passToken")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let nick = params
                .get("nickName")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let changed = {
                let mut g = state.lock().unwrap();
                let c = g.user_id != uid || g.pass_token != pt || !g.certs_ready;
                g.logged_in = true;
                g.user_id = uid;
                g.c_user_id = c_uid;
                g.pass_token = pt;
                g.nick_name = nick;
                c
            };
            if changed {
                enroll_account_background(state.clone());
            }
            Ok(json!({ "accepted": true }))
        }
        "interconnect.acceptPrivacyConsent" => {
            {
                let mut g = state.lock().unwrap();
                g.privacy_agreed = true;
                g.force_mdns_refresh = true;
            }
            Ok(json!({ "accepted": true, "operationId": "linux-accept-privacy" }))
        }
        "interconnect.withdrawPrivacyConsent" => {
            {
                let mut g = state.lock().unwrap();
                g.privacy_agreed = false;
                g.devices.clear();
            }
            emit_devices(state, tx);
            Ok(json!({ "accepted": true, "operationId": "linux-withdraw-privacy" }))
        }
        "interconnect.listDevices" => {
            let devices = {
                let mut g = state.lock().unwrap();
                let _ = std::fs::create_dir_all(&g.download_dir);
                g.force_mdns_refresh = true;
                g.device_list_json()
            };
            Ok(json!({ "devices": devices }))
        }
        "interconnect.switchDevice" => {
            let device_id = params
                .get("deviceId")
                .and_then(Value::as_str)
                .ok_or((-32602, "Missing deviceId".to_owned()))?;
            let exists = {
                let mut g = state.lock().unwrap();
                let found = g.devices.values().any(|d| d.id == device_id);
                if found {
                    g.selected_device_id = Some(device_id.to_owned());
                }
                found
            };
            if exists {
                emit_devices(state, tx);
                Ok(json!({ "accepted": true }))
            } else {
                Ok(json!({ "accepted": false, "reason": "Device not found" }))
            }
        }
        "interconnect.removeDevice" => {
            let device_id = params.get("deviceId").and_then(Value::as_str);
            let mut removed_addrs = Vec::new();
            let mut cache_update: Option<(PathBuf, Vec<CachedEndpoint>)> = None;
            {
                let mut g = state.lock().unwrap();
                if let Some(did) = device_id {
                    if g.selected_device_id.as_deref() == Some(did) {
                        g.selected_device_id = None;
                    }
                    g.devices.retain(|addr, d| {
                        if d.id == did {
                            removed_addrs.push(*addr);
                            false
                        } else {
                            true
                        }
                    });
                    for addr in &removed_addrs {
                        g.discovered.remove(addr);
                        share_queue::set_connected(*addr, false);
                    }
                    let before_cache = g.cached_endpoints.len();
                    g.cached_endpoints
                        .retain(|c| !removed_addrs.contains(&c.addr));
                    if g.cached_endpoints.len() != before_cache {
                        cache_update = Some((g.data_dir.clone(), g.cached_endpoints.clone()));
                    }
                }
            }
            if let Some((dir, items)) = cache_update {
                save_cached_endpoints(&dir, &items);
            }
            emit_devices(state, tx);
            Ok(json!({ "accepted": true }))
        }
        "interconnect.probeDeviceIp" => {
            let ip = params
                .get("ip")
                .and_then(Value::as_str)
                .and_then(|raw| raw.trim().parse::<IpAddr>().ok())
                .ok_or((-32602, "Invalid IPv4 address".to_owned()))?;
            {
                let mut g = state.lock().unwrap();
                if !g.manual_probe_ips.contains(&ip) {
                    g.manual_probe_ips.push(ip);
                }
                g.force_mdns_refresh = true;
            }
            Ok(json!({ "accepted": true }))
        }
        "interconnect.refreshFileTransferDiscovery" => {
            {
                let mut g = state.lock().unwrap();
                g.force_mdns_refresh = true;
            }
            Ok(json!({ "accepted": true }))
        }
        "interconnect.getFeatureSettings" => {
            let (dir, clipboard_enabled, device_name) = {
                let g = state.lock().unwrap();
                (
                    g.download_dir.to_string_lossy().into_owned(),
                    g.clipboard_enabled,
                    g.device_name.clone(),
                )
            };
            Ok(json!({
                "settings": {
                    "deviceName": device_name,
                    "fileTransferEnabled": true,
                    "fileTransferSaveDirectory": dir,
                    "downloadPath": dir,
                    "clipboardEnabled": clipboard_enabled,
                    "crossDeviceClipboardEnabled": clipboard_enabled,
                    "networkCollaborationEnabled": false,
                    "keyboardMouseShareEnabled": false
                }
            }))
        }
        "interconnect.setFeatureSetting" => {
            let key = params.get("key").and_then(Value::as_str).unwrap_or("");
            if key == "deviceName" {
                let name = params
                    .get("value")
                    .and_then(Value::as_str)
                    .ok_or((-32602, "请输入设备名称".to_owned()))?
                    .trim();
                if name.chars().count() > 48 || name.chars().any(char::is_control) {
                    return Err((
                        -32602,
                        "设备名称最多 48 个字符，不能包含控制字符".to_owned(),
                    ));
                }
                let name = (!name.is_empty()).then(|| name.to_owned());
                let mut g = state.lock().unwrap();
                if g.device_name != name {
                    if g.active_transfer.is_some() {
                        return Err((-32000, "请等文件传输结束后再更改设备名称".to_owned()));
                    }
                    let mut settings = g.settings();
                    settings.device_name = name.clone();
                    serde_json::to_vec_pretty(&settings)
                        .map_err(anyhow::Error::from)
                        .and_then(|bytes| private::save(&settings_path(&g.data_dir), &bytes))
                        .map_err(|err| (-32000, format!("无法保存设备名称：{err}")))?;
                    g.device_name = name.clone();
                    g.republish_sessions = true;
                }
                return Ok(json!({ "accepted": true, "deviceName": name }));
            }
            if key == "fileTransferSaveDirectory" || key == "downloadPath" {
                if let Some(val) = params.get("value").and_then(Value::as_str) {
                    let p = PathBuf::from(val.trim());
                    if p.is_absolute() {
                        let _ = std::fs::create_dir_all(&p);
                        let mut g = state.lock().unwrap();
                        g.download_dir = p;
                        g.republish_sessions = true;
                        g.persist_settings();
                        return Ok(json!({ "accepted": true }));
                    }
                    return Ok(json!({ "accepted": false, "reason": "Invalid directory path" }));
                }
                return Ok(json!({
                    "accepted": false,
                    "reason": "Missing directory value"
                }));
            }
            if key == "clipboardEnabled" || key == "crossDeviceClipboardEnabled" {
                if let Some(enabled) = params.get("value").and_then(Value::as_bool) {
                    let mut g = state.lock().unwrap();
                    g.clipboard_enabled = enabled;
                    g.republish_sessions = true;
                    g.persist_settings();
                    return Ok(json!({
                        "accepted": true,
                        "clipboardEnabled": enabled
                    }));
                }
                return Ok(json!({
                    "accepted": false,
                    "reason": "Missing clipboardEnabled boolean value"
                }));
            }
            Ok(json!({ "accepted": true }))
        }
        "interconnect.getNetworkStatus" => {
            let lan = !mi_continuity_linux::mdns::local_ipv4_interfaces().is_empty();
            Ok(json!({
                "connected": lan,
                "networkType": if lan { "wifi" } else { "none" },
                "hotspotActive": false,
                "lanAvailable": lan,
                "ssid": "LAN"
            }))
        }
        "interconnect.getPrivateNetworkStatus" => Ok(json!({
            "type": "a",
            "isPrivateNetworkAorB": true
        })),
        "interconnect.getLocationAuthorizationStatus" => Ok(json!({
            "authorization": "granted",
            "canRequest": false
        })),
        "interconnect.requestLocationPermission" => Ok(json!({
            "accepted": true,
            "authorization": "granted",
            "canRequest": false,
            "requestSubmitted": false
        })),
        "interconnect.checkEnv" => {
            let g = state.lock().unwrap();
            let lan = !mi_continuity_linux::mdns::local_ipv4_interfaces().is_empty();
            Ok(json!({
                "wifiEnabled": lan,
                "bluetoothEnabled": false,
                "accountLoggedIn": g.logged_in && g.certs_ready,
                "interconnectEnabled": g.privacy_agreed,
                "allReady": lan && g.logged_in && g.certs_ready && g.privacy_agreed,
                "fixedItems": []
            }))
        }
        "interconnect.getTransferHistory" => Ok(state.lock().unwrap().transfer_history.snapshot()),
        "interconnect.getFileTransferStatus" => {
            let g = state.lock().unwrap();
            if let Some(t) = g.active_transfer.as_ref() {
                Ok(json!({
                    "running": t.running,
                    "status": t.status,
                    "progress": t.progress,
                    "operationId": t.operation_id,
                    "deviceId": t.device_id
                }))
            } else {
                Ok(json!({
                    "running": false,
                    "status": "idle",
                    "progress": 0
                }))
            }
        }
        "interconnect.sendFileTransfer" => {
            let device_id = params
                .get("deviceId")
                .and_then(Value::as_str)
                .ok_or((-32602, "Missing deviceId".to_owned()))?;
            let paths: Vec<PathBuf> = params
                .get("filePaths")
                .and_then(Value::as_array)
                .ok_or((-32602, "Missing filePaths".to_owned()))?
                .iter()
                .filter_map(Value::as_str)
                .map(PathBuf::from)
                .collect();
            if paths.is_empty() {
                return Err((-32602, "filePaths must not be empty".to_owned()));
            }
            let (target_addr, device_name, op_id) = {
                let mut g = state.lock().unwrap();
                let (addr, device_name) = g
                    .devices
                    .values()
                    .find(|d| d.id == device_id && d.online && d.can_share)
                    .map(|d| (d.addr, d.name.clone()))
                    .ok_or((
                        -32000,
                        "Target device is not online or connected".to_owned(),
                    ))?;
                g.seq += 1;
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis();
                (addr, device_name, format!("ft-linux-{ts}-{}", g.seq))
            };
            let st_c = state.clone();
            let tx_c = tx.clone();
            let sink: ProgressSink = Arc::new(move |upd| {
                emit_transfer_update(&st_c, &tx_c, upd, Some(&device_name));
            });
            share_queue::enqueue(
                op_id.clone(),
                device_id.to_owned(),
                target_addr,
                paths,
                sink,
            );
            Ok(json!({
                "accepted": true,
                "operationId": op_id
            }))
        }
        "interconnect.openFileTransfer" => {
            if let (Some(did), Some(arr)) = (
                params.get("deviceId").and_then(Value::as_str),
                params.get("filePaths").and_then(Value::as_array),
            ) {
                if !arr.is_empty() {
                    return handle_rpc(
                        "interconnect.sendFileTransfer",
                        &json!({ "deviceId": did, "filePaths": arr }),
                        state,
                        tx,
                    );
                }
            }
            Ok(json!({
                "accepted": true,
                "operationId": "open-file-transfer"
            }))
        }
        "interconnect.cancelFileTransfer" | "interconnect.cancelReceiveTransfer" => {
            let op_id = params
                .get("operationId")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    state
                        .lock()
                        .unwrap()
                        .active_transfer
                        .as_ref()
                        .map(|t| t.operation_id.clone())
                });
            if let Some(id) = op_id {
                share_queue::cancel(&id);
                return Ok(json!({ "accepted": true, "operationId": id }));
            }
            Ok(json!({ "accepted": false, "reason": "No active transfer" }))
        }
        "continuity.setMitalkId" => {
            let id = params
                .get("mitalkId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .ok_or((
                    -32602,
                    "continuity.setMitalkId requires string field 'mitalkId'".to_owned(),
                ))?;
            {
                let mut g = state.lock().unwrap();
                let changed = g.mitalk_id.as_deref() != Some(id);
                g.mitalk_id = Some(id.to_owned());
                save_mitalk_id(&g.data_dir, id);
                if changed {
                    g.republish_sessions = true;
                }
            }
            emit_event(tx, "continuity.event.transport_restored", json!({}));
            Ok(json!({ "ok": true }))
        }
        "continuity.getLocalContinuityId" => {
            let ddir = state.lock().unwrap().data_dir.clone();
            Ok(json!({ "continuityId": local_continuity_id(&ddir).unwrap_or_default() }))
        }
        "continuity.getTrustedDeviceList" => {
            let g = state.lock().unwrap();
            let devices: Vec<Value> = g
                .devices
                .values()
                .map(|d| {
                    let cid: String = d.id.chars().take(8).collect();
                    json!({
                        "continuityId": cid,
                        "deviceName": d.name,
                        "deviceType": d.device_type,
                        "hasWlan": d.online
                    })
                })
                .collect();
            Ok(json!({ "devices": devices }))
        }
        "continuity.getFileServiceOnline" => {
            let g = state.lock().unwrap();
            let lyra_ids: Vec<String> = g
                .devices
                .values()
                .filter(|d| d.online && d.can_share)
                .map(|d| d.id.chars().take(8).collect())
                .collect();
            Ok(json!({ "lyraIds": lyra_ids }))
        }
        "continuity.send_message" => Ok(json!({ "arriveCode": 0 })),
        "continuity.shutdown" => Ok(json!({ "ok": true })),
        "interconnect.respondToTransfer"
        | "interconnect.sendFileListConfirmed"
        | "interconnect.respondToHotspotConfirm"
        | "interconnect.respondToHotspotDisconnectConfirm" => Ok(json!({ "accepted": true })),
        _ => Ok(json!({
            "accepted": false,
            "reason": format!("Method {method} is not supported on Linux")
        })),
    }
}

fn parse_socket_arg() -> String {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--socket" {
            if let Some(val) = args.next() {
                return val;
            }
        } else if let Some(val) = arg.strip_prefix("--socket=") {
            return val.to_owned();
        }
    }
    for var in ["HYPERCONNECT_SOCKET", "MICLAW_INTERCONNECT_SOCK"] {
        if let Ok(val) = std::env::var(var) {
            if !val.is_empty() {
                return val;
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

fn bind_listener(path: &str) -> anyhow::Result<UnixListener> {
    if Path::new(path).exists() {
        if UnixStream::connect(path).is_ok() {
            anyhow::bail!("another continuity daemon is already listening on {path}");
        }
        let _ = std::fs::remove_file(path);
    }
    let listener = UnixListener::bind(path)?;
    let permissions = std::fs::Permissions::from_mode(0o600);
    let _ = std::fs::set_permissions(path, permissions);
    Ok(listener)
}

fn peer_uid(stream: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut cred = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            cred.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if rc == 0 {
        Some(unsafe { cred.assume_init() }.uid)
    } else {
        None
    }
}

fn send_socket_hello(tx: &mpsc::Sender<Vec<u8>>) {
    send_frame(
        tx,
        &json!({
            "jsonrpc": "2.0",
            "id": "handshake-1",
            "method": "system.handshake",
            "params": {
                "clientName": "continuity-runtime",
                "clientVersion": "1.2.0",
                "protocolVersion": "1.0.0"
            }
        }),
    );
    send_frame(
        tx,
        &json!({
            "jsonrpc": "2.0",
            "method": "interconnect.hello",
            "params": {
                "client": "continuity-runtime",
                "protocolVersion": "1.0.0"
            }
        }),
    );
}

fn main() {
    let sock_path = parse_socket_arg();
    let ddir = data_dir();
    let _ = std::fs::create_dir_all(&ddir);
    let settings = load_settings(&ddir);
    let dl_dir = settings
        .download_dir
        .clone()
        .unwrap_or_else(default_download_dir);
    let _ = std::fs::create_dir_all(&dl_dir);

    eprintln!("[Continuity] Starting mi-continuity-linux, socket={sock_path}");

    let listener = match bind_listener(&sock_path) {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("[Continuity] Failed to bind {sock_path}: {err:#}");
            std::process::exit(1);
        }
    };

    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let stop = Arc::new(AtomicBool::new(false));
    let current_stream: Arc<Mutex<Option<UnixStream>>> = Arc::new(Mutex::new(None));

    // A single writer drains the event channel and writes to whichever UI is
    // currently connected. When no UI is connected frames are discarded, while
    // the daemon keeps discovery, transfers and clipboard sync alive.
    let current_writer = current_stream.clone();
    std::thread::spawn(move || {
        while let Ok(frame) = rx.recv() {
            let mut guard = current_writer.lock().unwrap();
            if let Some(stream) = guard.as_mut() {
                if stream.write_all(&frame).is_err() || stream.flush().is_err() {
                    *guard = None;
                }
            }
        }
    });

    let cached_endpoints = load_cached_endpoints(&ddir);
    let mitalk_id = load_mitalk_id(&ddir);
    let state = Arc::new(Mutex::new(RuntimeState {
        device_name: settings.device_name,
        transfer_history: transfer_history::History::load(&ddir),
        data_dir: ddir,
        download_dir: dl_dir,
        privacy_agreed: true,
        clipboard_enabled: settings.clipboard_enabled,
        logged_in: false,
        user_id: None,
        c_user_id: None,
        pass_token: None,
        nick_name: None,
        session: None,
        certs_ready: false,
        certs_error: None,
        mitalk_id,
        republish_sessions: false,
        discovered: HashMap::new(),
        cached_endpoints,
        manual_probe_ips: Vec::new(),
        devices: HashMap::new(),
        selected_device_id: None,
        active_transfer: None,
        force_mdns_refresh: false,
        seq: 0,
    }));

    start_supervisor(state.clone(), tx.clone(), stop.clone());

    let uid = unsafe { libc::getuid() };
    eprintln!("[Continuity] Listening for GPUI clients on {sock_path}");

    for incoming in listener.incoming() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let stream = match incoming {
            Ok(stream) => stream,
            Err(err) => {
                eprintln!("[Continuity] Accept failed: {err}");
                continue;
            }
        };
        match peer_uid(&stream) {
            Some(peer) if peer == uid => {}
            other => {
                eprintln!("[Continuity] Rejected client uid {other:?} (expected {uid})");
                continue;
            }
        }
        let mut reader = match stream.try_clone() {
            Ok(reader) => reader,
            Err(err) => {
                eprintln!("[Continuity] Failed to clone client stream: {err}");
                continue;
            }
        };

        *current_stream.lock().unwrap() = Some(stream);
        eprintln!("[Continuity] UI connected");
        send_socket_hello(&tx);
        emit_devices(&state, &tx);

        let mut len_buf = [0u8; 4];
        loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if reader.read_exact(&mut len_buf).is_err() {
                break;
            }
            let len = u32::from_be_bytes(len_buf) as usize;
            if len == 0 || len > 16 * 1024 * 1024 {
                eprintln!("[Continuity] Invalid JSON-RPC frame size {len}");
                break;
            }
            let mut body = vec![0u8; len];
            if reader.read_exact(&mut body).is_err() {
                break;
            }
            let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
                continue;
            };
            if let (Some(id), Some(method)) = (
                msg.get("id").cloned(),
                msg.get("method").and_then(Value::as_str),
            ) {
                let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
                match handle_rpc(method, &params, &state, &tx) {
                    Ok(result) => send_frame(
                        &tx,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": result
                        }),
                    ),
                    Err((code, message)) => send_frame(
                        &tx,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": code, "message": message }
                        }),
                    ),
                }
            }
        }

        *current_stream.lock().unwrap() = None;
        eprintln!("[Continuity] UI disconnected; waiting for the next client");
    }

    stop.store(true, Ordering::Relaxed);
    let _ = std::fs::remove_file(&sock_path);
    eprintln!("[Continuity] Shutting down.");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip_preserves_download_and_clipboard() {
        let dir = std::env::temp_dir().join(format!("hc-settings-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = RuntimeSettings {
            device_name: Some("我的笔记本".into()),
            download_dir: Some(PathBuf::from("/tmp/hc-received")),
            clipboard_enabled: false,
        };
        private::save(
            &settings_path(&dir),
            &serde_json::to_vec(&settings).unwrap(),
        )
        .unwrap();
        let loaded = load_settings(&dir);
        assert_eq!(
            loaded.download_dir.as_deref(),
            Some(Path::new("/tmp/hc-received"))
        );
        assert!(!loaded.clipboard_enabled);
        assert_eq!(loaded.device_name.as_deref(), Some("我的笔记本"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_download_dir_appends_hyperconnect() {
        let p = default_download_dir();
        assert_eq!(p.file_name().and_then(|n| n.to_str()), Some("HyperConnect"));
    }

    #[test]
    fn device_list_marks_interconnect_eligible_and_respects_selected() {
        let addr1: SocketAddr = "192.168.1.2:45537".parse().unwrap();
        let addr2: SocketAddr = "192.168.1.3:45537".parse().unwrap();
        let mut devices = HashMap::new();
        devices.insert(
            addr1,
            DeviceEntry {
                id: "dev-a".into(),
                name: "Alpha".into(),
                device_type: "phone".into(),
                addr: addr1,
                online: true,
                same_account: true,
                can_share: true,
                model_name: "Alpha".into(),
            },
        );
        devices.insert(
            addr2,
            DeviceEntry {
                id: "dev-b".into(),
                name: "Beta".into(),
                device_type: "phone".into(),
                addr: addr2,
                online: true,
                same_account: true,
                can_share: true,
                model_name: "Beta".into(),
            },
        );
        let state = RuntimeState {
            device_name: None,
            transfer_history: transfer_history::History::default(),
            data_dir: PathBuf::from("/tmp/hc-test-data"),
            download_dir: PathBuf::from("/tmp/hc-test-dl"),
            privacy_agreed: true,
            clipboard_enabled: true,
            logged_in: true,
            user_id: Some("123".into()),
            c_user_id: None,
            pass_token: None,
            nick_name: None,
            session: None,
            certs_ready: true,
            certs_error: None,
            mitalk_id: None,
            republish_sessions: false,
            discovered: HashMap::new(),
            cached_endpoints: Vec::new(),
            manual_probe_ips: Vec::new(),
            devices,
            selected_device_id: Some("dev-b".into()),
            active_transfer: None,
            force_mdns_refresh: false,
            seq: 0,
        };
        let list = state.device_list_json();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["id"], "dev-a");
        assert_eq!(list[0]["selected"], false);
        assert_eq!(list[0]["interconnectEligible"], true);
        assert_eq!(list[0]["capabilities"]["clipboard"], true);
        assert_eq!(list[1]["id"], "dev-b");
        assert_eq!(list[1]["selected"], true);
    }

    #[test]
    fn fallback_endpoints_prioritizes_adb_ip_with_cached_port() {
        let cached = vec![CachedEndpoint {
            addr: "192.168.1.2:45537".parse().unwrap(),
            device_id_hex: "501b74b8".into(),
            device_type: 1,
            model: Some("Noah的REDMI K90 Ultra".into()),
        }];
        let peer_ips = vec!["192.168.1.8".parse::<IpAddr>().unwrap()];
        let eps = fallback_endpoints_from_cache(&cached, &peer_ips);
        assert_eq!(eps.len(), 2);
        assert_eq!(
            eps[0].addr,
            "192.168.1.8:45537".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            eps[1].addr,
            "192.168.1.2:45537".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(eps[0].model.as_deref(), Some("Noah的REDMI K90 Ultra"));
    }
}
