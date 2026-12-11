//! Linux StatusNotifierItem and same-user activation of the running UI.

use ksni::blocking::TrayMethods;
use smol::{Timer, future, io::AsyncReadExt, net::unix::UnixListener};
use std::{
    io::{self, Write},
    os::fd::{AsRawFd, RawFd},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::PathBuf,
    time::Duration,
};

const MAX_TOKEN_BYTES: usize = 4096;

pub enum Command {
    Open(Option<String>),
    Quit,
    Unavailable,
}

struct HyperConnectTray {
    commands: async_channel::Sender<Command>,
    icons: Vec<ksni::Icon>,
}

impl HyperConnectTray {
    fn open(&self) {
        let token = ksni::current_xdg_activation_token().or_else(|| {
            // Some hosts send their activation token just after the click event.
            std::thread::sleep(Duration::from_millis(1));
            ksni::current_xdg_activation_token()
        });
        let _ = self.commands.try_send(Command::Open(token));
    }
}

impl ksni::Tray for HyperConnectTray {
    const MENU_ON_ACTIVATE: bool = false;

    fn id(&self) -> String {
        "hyperconnect-gpui".into()
    }

    fn title(&self) -> String {
        "HyperConnect".into()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.open();
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icons.clone()
    }

    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        let _ = self.commands.try_send(Command::Unavailable);
        false
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "HyperConnect".into(),
            description: "点击打开主界面".into(),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: "打开 HyperConnect".into(),
                activate: Box::new(|this: &mut Self| this.open()),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: "退出界面".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.commands.try_send(Command::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub fn register(commands: async_channel::Sender<Command>) -> anyhow::Result<TrayService> {
    let svg = resvg::usvg::Tree::from_str(
        include_str!("tray-icon.svg"),
        &resvg::usvg::Options::default(),
    )?;
    let icons = [16, 22, 24, 32, 48, 64]
        .into_iter()
        .map(|size| {
            use resvg::tiny_skia::{Pixmap, Transform};
            let mut pixmap = Pixmap::new(size, size).expect("nonzero tray icon size");
            let scale = Transform::from_scale(
                size as f32 / svg.size().width(),
                size as f32 / svg.size().height(),
            );
            resvg::render(&svg, scale, &mut pixmap.as_mut());
            ksni::Icon {
                width: size as i32,
                height: size as i32,
                // SNI expects unpremultiplied ARGB in network byte order.
                data: pixmap
                    .pixels()
                    .iter()
                    .flat_map(|pixel| {
                        let color = pixel.demultiply();
                        [color.alpha(), color.red(), color.green(), color.blue()]
                    })
                    .collect(),
            }
        })
        .collect();
    Ok(TrayService(HyperConnectTray { commands, icons }.spawn()?))
}

pub struct TrayService(ksni::blocking::Handle<HyperConnectTray>);

impl Drop for TrayService {
    fn drop(&mut self) {
        self.0.shutdown().wait();
    }
}

pub fn runtime_path(suffix: &str) -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join(format!("hyperconnect-gpui-{}{suffix}", unsafe {
        libc::getuid()
    }))
}

/// One connection is one request. Its body is the optional Wayland token.
pub fn activate_existing() -> bool {
    let token = std::env::var("XDG_ACTIVATION_TOKEN").unwrap_or_default();
    let path = runtime_path(".sock");
    for _ in 0..10 {
        match UnixStream::connect(&path) {
            Ok(mut stream) if same_user(stream.as_raw_fd()) => {
                let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
                return stream.write_all(token.as_bytes()).is_ok();
            }
            Ok(_) => return false,
            // The owner may have just acquired the lock and not bound the socket yet.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return false,
        }
    }
    false
}

pub struct ActivationSocket {
    path: PathBuf,
    pub listener: UnixListener,
}

impl ActivationSocket {
    /// The caller must hold the instance lock for the lifetime of this socket.
    pub fn bind() -> io::Result<Self> {
        let path = runtime_path(".sock");
        match std::fs::remove_file(&path) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let listener = UnixListener::bind(&path)?;
        let socket = Self { path, listener };
        std::fs::set_permissions(&socket.path, std::fs::Permissions::from_mode(0o600))?;
        Ok(socket)
    }
}

impl Drop for ActivationSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub async fn listen(listener: UnixListener, commands: async_channel::Sender<Command>) {
    while let Ok((stream, _)) = listener.accept().await {
        if !same_user(stream.as_raw_fd()) {
            continue;
        }
        let mut stream = stream.take(MAX_TOKEN_BYTES as u64 + 1);
        let mut bytes = Vec::new();
        let received = future::race(
            async { stream.read_to_end(&mut bytes).await.is_ok() },
            async {
                Timer::after(Duration::from_millis(250)).await;
                false
            },
        )
        .await;
        if received
            && bytes.len() <= MAX_TOKEN_BYTES
            && let Ok(token) = String::from_utf8(bytes)
        {
            let token = (!token.is_empty() && !token.contains('\0')).then_some(token);
            if commands.try_send(Command::Open(token)).is_err() {
                break;
            }
        }
    }
}

fn same_user(fd: RawFd) -> bool {
    let mut credentials = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            credentials.as_mut_ptr().cast(),
            &mut len,
        )
    };
    result == 0 && unsafe { credentials.assume_init().uid == libc::getuid() }
}
