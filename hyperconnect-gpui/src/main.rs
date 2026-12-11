mod credentials;
mod icons;
mod login;
mod model;
mod name_input;
mod rpc;
mod tray;

use std::{
    fs::{File, OpenOptions},
    os::fd::AsRawFd,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    process::ExitCode,
    sync::Arc,
    time::Duration,
};

use gpui::{
    AnyElement, App, Bounds, Context, Decorations, Div, ExternalPaths, IntoElement, MouseButton,
    ParentElement, PathPromptOptions, Render, ResizeEdge, SharedString, Stateful,
    StatefulInteractiveElement, Styled, SystemNotification, Window, WindowBounds, WindowHandle,
    WindowOptions, div, prelude::*, px, rgb, size,
};
use gpui_platform::application;
use icons::icon;
use model::{AccountStatus, Device, FeatureSettings, Transfer, format_size, format_transfer_date};
use rpc::RpcClient;
use serde::Deserialize;
use serde_json::{Value, json};

const CARD_BG: u32 = 0xffffff;
const CARD_ALT: u32 = 0xeef3f8;
const BORDER: u32 = 0xdde4eb;
const TEXT: u32 = 0x172333;
const MUTED: u32 = 0x526274;
const ACCENT: u32 = 0x245de0;
const ACCENT_DIM: u32 = 0xe8f0ff;
const GREEN: u32 = 0x08764c;
const RED: u32 = 0xb4232d;
const AMBER: u32 = 0x855600;
const PORTRAIT_RATIO: (u16, u16) = (1, 2);
const PORTRAIT_DEFAULT_UNITS: f32 = 385.0;
const PORTRAIT_MIN_UNITS: f32 = 300.0;

fn portrait_size(units: f32) -> gpui::Size<gpui::Pixels> {
    size(
        px(units * f32::from(PORTRAIT_RATIO.0)),
        px(units * f32::from(PORTRAIT_RATIO.1)),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Devices,
    Transfers,
    Clipboard,
    Settings,
}

#[derive(Deserialize)]
struct DevicesResponse {
    #[serde(default)]
    devices: Vec<Device>,
}

#[derive(Deserialize)]
struct SettingsResponse {
    settings: FeatureSettings,
}

struct Root {
    client: Arc<RpcClient>,
    events: async_channel::Receiver<Value>,
    page: Page,
    account: AccountStatus,
    devices: Vec<Device>,
    selected_device: Option<String>,
    transfers: Vec<Transfer>,
    transfer_revision: u64,
    settings: FeatureSettings,
    name_input: Option<gpui::Entity<name_input::NameInput>>,
    saving_name: bool,
    login_busy: bool,
    toast: Option<String>,
}

impl Root {
    fn new(
        client: Arc<RpcClient>,
        events: async_channel::Receiver<Value>,
        cx: &mut Context<Self>,
    ) -> Self {
        let account = fetch_account(&client);
        let devices = fetch_devices(&client);
        let settings = fetch_settings(&client);
        let (transfers, transfer_revision) = fetch_transfer_history(&client);
        let selected_device = devices.first().map(|device| device.id.clone());
        let root = Self {
            client,
            events,
            page: Page::Devices,
            account,
            devices,
            selected_device,
            transfers,
            transfer_revision,
            settings,
            name_input: None,
            saving_name: false,
            login_busy: false,
            toast: None,
        };
        root.start_event_loop(cx);
        root.try_saved_login(cx);
        if root.account.logged_in {
            root.refresh_status_soon(cx);
        }
        root
    }

    fn try_saved_login(&self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let sync_client = client.clone();
            let result = smol::unblock(move || login::sync_saved(&sync_client)).await;
            if !matches!(result, Ok(Some(_))) {
                return;
            }
            let fetch_client = client.clone();
            let (account, devices) =
                smol::unblock(move || (fetch_account(&fetch_client), fetch_devices(&fetch_client)))
                    .await;
            this.update(cx, |this, cx| {
                this.account = account;
                this.devices = devices;
                if this
                    .selected_device
                    .as_ref()
                    .is_none_or(|id| !this.devices.iter().any(|device| &device.id == id))
                {
                    this.selected_device = this.devices.first().map(|device| device.id.clone());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn refresh_status_soon(&self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let c = client.clone();
            let (account, devices) =
                smol::unblock(move || (fetch_account(&c), fetch_devices(&c))).await;
            this.update(cx, |this, cx| {
                this.account = account;
                this.devices = devices;
                if this
                    .selected_device
                    .as_ref()
                    .is_none_or(|id| !this.devices.iter().any(|device| &device.id == id))
                {
                    this.selected_device = this.devices.first().map(|device| device.id.clone());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn start_event_loop(&self, cx: &mut Context<Self>) {
        let events = self.events.clone();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this
                    .update(cx, |this, cx| this.handle_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn handle_event(&mut self, event: Value, cx: &mut Context<Self>) {
        let method = event
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let params = event.get("params").cloned().unwrap_or(Value::Null);
        match method {
            "interconnect.deviceListChanged" | "interconnect.fileTransferDeviceListChanged" => {
                if let Ok(response) = serde_json::from_value::<DevicesResponse>(params) {
                    self.devices = response.devices;
                    if self
                        .selected_device
                        .as_ref()
                        .is_none_or(|id| !self.devices.iter().any(|device| &device.id == id))
                    {
                        self.selected_device = self.devices.first().map(|device| device.id.clone());
                    }
                }
            }
            "interconnect.transferProgress" => {
                if let Some(update) = Transfer::from_event(&params) {
                    // Events queued before the startup snapshot are already reflected in it.
                    if let Some(revision) = params.get("revision").and_then(Value::as_u64) {
                        if revision <= self.transfer_revision {
                            return;
                        }
                        self.transfer_revision = revision;
                    }
                    let terminal = update.terminal();
                    let status = update.status.clone();
                    let file_name = update
                        .file_name
                        .clone()
                        .unwrap_or_else(|| "文件".to_owned());
                    let error = update.error.clone();
                    let operation_id = update.operation_id.clone();
                    self.transfers
                        .retain(|transfer| transfer.operation_id != operation_id);
                    self.transfers.push(update);
                    if self.transfers.len() > 80 {
                        self.transfers.drain(0..self.transfers.len() - 80);
                    }
                    if terminal {
                        let tag = format!("hyperconnect-transfer-{operation_id}");
                        match status.as_str() {
                            "completed" => self.notify(cx, "文件传输完成", file_name, &tag),
                            "failed" => self.notify(
                                cx,
                                "文件传输失败",
                                error.unwrap_or_else(|| file_name),
                                &tag,
                            ),
                            _ => {}
                        }
                    }
                }
            }
            "continuity.event.transport_restored" => {
                self.devices = fetch_devices(&self.client);
            }
            "interconnect.hello" | "system.handshake" => {}
            _ => {}
        }
        cx.notify();
    }

    fn notify(&self, cx: &mut Context<Self>, title: &str, body: String, tag: &str) {
        cx.show_system_notification(SystemNotification {
            tag: tag.to_owned().into(),
            title: title.to_owned().into(),
            body: body.into(),
            actions: Vec::new(),
        });
    }

    fn set_toast(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.toast = Some(message.into().to_string());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            this.update(cx, |this, cx| {
                this.toast = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn start_login(&mut self, cx: &mut Context<Self>) {
        if self.login_busy {
            return;
        }
        self.login_busy = true;
        self.toast = None;
        cx.notify();
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || login::login_and_sync(&client)).await;
            this.update(cx, |this, cx| {
                this.login_busy = false;
                match result {
                    Ok(credentials) => {
                        this.account = fetch_account(&this.client);
                        this.account.logged_in = true;
                        this.account.display_name = credentials
                            .nick_name
                            .clone()
                            .or(this.account.display_name.clone());
                        this.devices = fetch_devices(&this.client);
                        (this.transfers, this.transfer_revision) =
                            fetch_transfer_history(&this.client);
                        this.selected_device = this.devices.first().map(|device| device.id.clone());
                        this.page = Page::Devices;
                        this.toast = Some("登录成功，正在同步设备…".to_owned());
                        this.refresh_status_soon(cx);
                    }
                    Err(error) => {
                        this.toast = Some(format!("登录失败：{error:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn logout(&mut self, cx: &mut Context<Self>) {
        match login::logout(&self.client) {
            Ok(()) => {
                self.account = AccountStatus::default();
                self.devices.clear();
                self.selected_device = None;
                self.transfers.clear();
                self.toast = Some("已退出小米账号".to_owned());
            }
            Err(error) => {
                self.toast = Some(format!("退出登录失败：{error:#}"));
            }
        }
        cx.notify();
    }

    fn refresh_devices(&mut self, cx: &mut Context<Self>) {
        let _ = self
            .client
            .call("interconnect.refreshFileTransferDiscovery", json!({}));
        self.devices = fetch_devices(&self.client);
        if self.selected_device.is_none() {
            self.selected_device = self.devices.first().map(|device| device.id.clone());
        }
        self.set_toast("正在刷新局域网设备…", cx);
    }

    fn send_files(&mut self, device_id: String, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("选择要发送到手机的文件".into()),
        });
        cx.spawn(async move |this, cx| {
            let paths = match receiver.await {
                Ok(Ok(Some(paths))) if !paths.is_empty() => paths,
                _ => return,
            };
            let paths: Vec<String> = paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect();
            this.update(cx, |this, cx| this.send_paths(device_id, paths, cx))
                .ok();
        })
        .detach();
    }

    fn send_paths(&mut self, device_id: String, paths: Vec<String>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let client = self.client.clone();
        let count = paths.len();
        cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                client.call(
                    "interconnect.sendFileTransfer",
                    json!({ "deviceId": device_id, "filePaths": paths }),
                )
            })
            .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(_) => this.set_toast(
                        if count == 1 {
                            "已加入文件传输队列".to_owned()
                        } else {
                            format!("已加入 {count} 个文件的传输队列")
                        },
                        cx,
                    ),
                    Err(error) => this.set_toast(format!("发送失败：{error:#}"), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn cancel_transfer(&mut self, operation_id: String, cx: &mut Context<Self>) {
        let _ = self.client.call(
            "interconnect.cancelFileTransfer",
            json!({ "operationId": operation_id }),
        );
        self.set_toast("已请求取消传输", cx);
    }

    fn change_download_dir(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择接收文件保存目录".into()),
        });
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let path = match receiver.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            let Some(path) = path else {
                return;
            };
            let value = path.to_string_lossy().into_owned();
            let result = smol::unblock(move || {
                client.call(
                    "interconnect.setFeatureSetting",
                    json!({ "key": "fileTransferSaveDirectory", "value": value }),
                )
            })
            .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(_) => {
                        this.settings = fetch_settings(&this.client);
                        this.set_toast("接收目录已更新", cx);
                    }
                    Err(error) => this.set_toast(format!("更新目录失败：{error:#}"), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toggle_clipboard(&mut self, cx: &mut Context<Self>) {
        let enabled = !self.settings.clipboard_enabled;
        match self.client.call(
            "interconnect.setFeatureSetting",
            json!({ "key": "clipboardEnabled", "value": enabled }),
        ) {
            Ok(_) => {
                self.settings.clipboard_enabled = enabled;
                self.set_toast(
                    if enabled {
                        "跨设备剪贴板已开启"
                    } else {
                        "跨设备剪贴板已关闭"
                    },
                    cx,
                );
            }
            Err(error) => self.set_toast(format!("更新剪贴板设置失败：{error:#}"), cx),
        }
    }

    fn open_path(&mut self, path: &str, cx: &mut Context<Self>) {
        if path.is_empty() {
            self.set_toast("目录尚未设置", cx);
            return;
        }
        cx.open_with_system(Path::new(path));
    }

    fn render_root(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let client_decorations = matches!(window.window_decorations(), Decorations::Client { .. });
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(gpui::linear_gradient(
                155.0,
                gpui::linear_color_stop(gpui::rgba(0xf1f7ffff), 0.0),
                gpui::linear_color_stop(gpui::rgba(0xdce9f8ff), 1.0),
            ))
            .text_color(rgb(TEXT))
            .font_family("MiSans")
            .when(client_decorations, |this| this.child(self.titlebar(cx)))
            .child(
                div()
                    .id(("page-content", self.page as usize))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_x_hidden()
                    .overflow_y_scroll()
                    .child(div().flex_shrink_0().w_full().child(self.content(cx)))
                    .child(div().h(px(4.0))),
            )
            .when_some(self.toast.clone(), |this, toast| {
                this.child(
                    div()
                        .mx_4()
                        .mb_2()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(rgb(CARD_ALT))
                        .text_sm()
                        .child(toast),
                )
            })
            .child(div().px_3().pb_2().child(self.bottom_nav(cx)))
            .when(
                client_decorations && !window.is_maximized() && !window.is_fullscreen(),
                |this| this.child(self.resize_handles(cx)),
            )
    }

    fn resize_handles(&self, cx: &mut Context<Self>) -> Div {
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("resize-top-left")
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .w(px(10.0))
                    .h(px(10.0))
                    .occlude()
                    .cursor_nwse_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, window, _| {
                            window.start_window_resize(ResizeEdge::TopLeft)
                        }),
                    ),
            )
            .child(
                div()
                    .id("resize-top-right")
                    .absolute()
                    .top(px(0.0))
                    .right(px(0.0))
                    .w(px(10.0))
                    .h(px(10.0))
                    .occlude()
                    .cursor_nesw_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, window, _| {
                            window.start_window_resize(ResizeEdge::TopRight)
                        }),
                    ),
            )
            .child(
                div()
                    .id("resize-bottom-left")
                    .absolute()
                    .bottom(px(0.0))
                    .left(px(0.0))
                    .w(px(10.0))
                    .h(px(10.0))
                    .occlude()
                    .cursor_nesw_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, window, _| {
                            window.start_window_resize(ResizeEdge::BottomLeft)
                        }),
                    ),
            )
            .child(
                div()
                    .id("resize-bottom-right")
                    .absolute()
                    .bottom(px(0.0))
                    .right(px(0.0))
                    .w(px(16.0))
                    .h(px(16.0))
                    .occlude()
                    .cursor_nwse_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, window, _| {
                            window.start_window_resize(ResizeEdge::BottomRight)
                        }),
                    ),
            )
    }

    fn titlebar(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .h(px(70.0))
            .flex_shrink_0()
            .bg(gpui::rgba(0xe6f0ff55))
            .px_4()
            .pt_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(30.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_1()
                            .h_full()
                            .text_size(px(18.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(icons::logo(22.0))
                            .child("HyperConnect")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|_, _, window, _| window.start_window_move()),
                            ),
                    )
                    .child(self.account_control(cx))
                    .child(
                        window_button("window-minimize", "minus.svg").on_click(cx.listener(
                            |_, _, window, _| {
                                window.minimize_window();
                                window.refresh();
                            },
                        )),
                    )
                    .child(
                        window_button("window-close", "close.svg")
                            .on_click(cx.listener(|_, _, window, _| window.remove_window())),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .h(px(38.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .whitespace_nowrap()
                            .child("Linux Continuity"),
                    )
                    .child(
                        button("refresh-devices", "扫描设备")
                            .flex_shrink_0()
                            .py_1()
                            .px_2()
                            .rounded_full()
                            .bg(gpui::rgba(0xffffffbb))
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_devices(cx))),
                    ),
            )
    }

    fn account_control(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let account_label = self
            .account
            .display_name
            .clone()
            .or(self.account.user_id.clone())
            .unwrap_or_else(|| "未登录".to_owned());
        let logged_in = self.account.logged_in;
        div()
            .id("account-action")
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .text_xs()
            .cursor_pointer()
            .hover(|style| style.bg(rgb(CARD_ALT)))
            .max_w(px(105.0))
            .rounded_full()
            .border_1()
            .border_color(rgb(BORDER))
            .child(icon("account.svg", 14.0, ACCENT))
            .child(div().min_w_0().truncate().child(if logged_in {
                account_label
            } else {
                "登录".to_owned()
            }))
            .on_click(cx.listener(|this, _, _, cx| {
                if this.account.logged_in {
                    this.page = Page::Settings;
                    cx.notify();
                } else {
                    this.start_login(cx);
                }
            }))
    }

    fn bottom_nav(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_shrink_0()
            .px_3()
            .py_2()
            .gap_1()
            .rounded(px(17.0))
            .bg(gpui::rgba(0xf8fcffe6))
            .border_1()
            .border_color(gpui::rgba(0xffffffcc))
            .shadow(vec![
                gpui::BoxShadow::new(px(0.0), px(5.0), gpui::rgba(0x55718e20).into())
                    .blur_radius(px(16.0)),
            ])
            .child(self.nav_item(Page::Devices, "设备", "phone.svg", cx))
            .child(self.nav_item(Page::Transfers, "记录", "history.svg", cx))
            .child(self.nav_item(Page::Clipboard, "剪贴板", "clipboard.svg", cx))
            .child(self.nav_item(Page::Settings, "设置", "settings.svg", cx))
    }

    fn nav_item(
        &self,
        page: Page,
        label: &'static str,
        glyph: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active = self.page == page;
        div()
            .id(label)
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(3.0))
            .py_1()
            .rounded(px(9.0))
            .text_xs()
            .text_color(if active { rgb(ACCENT) } else { rgb(MUTED) })
            .when(active, |this| {
                this.bg(gpui::rgba(0xe6efffea))
                    .font_weight(gpui::FontWeight::MEDIUM)
            })
            .cursor_pointer()
            .hover(|style| style.bg(rgb(0xeaf1f7)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.page = page;
                cx.notify();
            }))
            .child(icon(glyph, 19.0, if active { ACCENT } else { MUTED }))
            .child(label)
    }

    fn content(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !self.account.logged_in {
            return self.login_view(cx).into_any_element();
        }
        match self.page {
            Page::Devices => self.devices_view(cx).into_any_element(),
            Page::Transfers => self.transfers_view(cx).into_any_element(),
            Page::Clipboard => self.clipboard_view(cx).into_any_element(),
            Page::Settings => self.settings_view(cx).into_any_element(),
        }
    }

    fn login_view(&mut self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .w_full()
            .items_center()
            .justify_center()
            .p_4()
            .child(
                card()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .items_center()
                    .child(div().text_2xl().font_weight(gpui::FontWeight::BOLD).child("连接小米设备"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .text_center()
                            .child(
                                "登录与手机相同的小米账号，即可在同一局域网内发现设备、互传文件并同步剪贴板。",
                            ),
                    )
                    .child(
                        button("login-button", if self.login_busy {
                            "正在打开登录窗口…"
                        } else {
                            "登录小米账号"
                        })
                        .px_5()
                        .py_3()
                        .bg(rgb(ACCENT))
                        .text_color(rgb(CARD_BG))
                        .on_click(cx.listener(|this, _, _, cx| this.start_login(cx)))
                        .when(self.login_busy, |this| this.opacity(0.6)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .text_center()
                            .child("登录窗口使用系统 WebKitGTK，关闭后立即退出，不会常驻内存。"),
                    )
                    .when_some(self.account.certs_error.clone(), |this, error| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(rgb(RED))
                                .text_center()
                                .child(format!("设备证书初始化失败：{error}")),
                        )
                    }),
            )
    }

    fn devices_view(&mut self, cx: &mut Context<Self>) -> Div {
        let devices = self.devices.clone();
        let selected_id = self
            .selected_device
            .clone()
            .filter(|id| devices.iter().any(|device| &device.id == id))
            .or_else(|| devices.first().map(|device| device.id.clone()));
        let selected = selected_id
            .as_ref()
            .and_then(|id| devices.iter().find(|device| &device.id == id))
            .cloned();

        let mut device_cards = Vec::new();
        for (index, device) in devices
            .iter()
            .enumerate()
            .filter(|(_, device)| selected_id.as_deref() != Some(device.id.as_str()))
        {
            let device_id = device.id.clone();
            let online = device.online;
            let name = device.name.clone();
            let subtitle = device.subtitle();
            let capabilities = device.capabilities.clone();
            let kind = device.kind_label().to_owned();
            let status = if online { "在线" } else { "离线" };
            device_cards.push(
                div()
                    .id(("device", index))
                    .w_full()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(CARD_BG))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(CARD_ALT)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_device = Some(device_id.clone());
                        cx.notify();
                    }))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(8.0)).h(px(8.0)).rounded_full().bg(if online {
                                rgb(GREEN)
                            } else {
                                rgb(MUTED)
                            }))
                            .child(
                                div()
                                    .text_sm()
                                    .min_w_0()
                                    .truncate()
                                    .flex_1()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(status),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("{kind} · {subtitle}")),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .when(capabilities.file_transfer, |this| this.child(badge("互传")))
                            .when(capabilities.clipboard, |this| this.child(badge("剪贴板"))),
                    )
                    .into_any_element(),
            );
        }

        let cert_error = self.account.certs_error.clone();
        div()
            .flex()
            .flex_col()
            .w_full()
            .gap_4()
            .px_4()
            .pb_4()
            .pt_2()
            .child(self.device_presence_row(cx))
            .when_some(cert_error, |this, error| {
                this.child(
                    card()
                        .text_sm()
                        .text_color(rgb(RED))
                        .child(format!("设备证书初始化失败：{error}")),
                )
            })
            .child(if let Some(device) = selected {
                self.device_detail(&device, cx)
            } else {
                card()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child("尚未发现设备"),
                    )
                    .child(div().text_sm().text_color(rgb(MUTED)).child(
                        "请确认手机与电脑在同一局域网，并已在手机端开启小米互传 / 互联互通。",
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("可用设备会显示在这里。"),
                    )
                    .into_any_element()
            })
            .child(self.quick_actions(cx))
            .when(!device_cards.is_empty(), |this| {
                this.child(div().text_sm().text_color(rgb(MUTED)).child("其他设备"))
                    .children(device_cards)
            })
    }

    fn device_presence_row(&self, _cx: &mut Context<Self>) -> Div {
        let device = self
            .devices
            .iter()
            .find(|device| Some(device.id.as_str()) == self.selected_device.as_deref())
            .or(self.devices.first());
        div().flex().items_center().gap_2().h(px(34.0)).child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .rounded_full()
                .bg(rgb(0x2868db))
                .text_sm()
                .text_color(rgb(CARD_BG))
                .child(div().size(px(6.0)).rounded_full().bg(rgb(0x73e6ae)))
                .child(device.map_or("未发现设备".to_owned(), |device| device.name.clone())),
        )
    }

    fn device_detail(&mut self, device: &Device, cx: &mut Context<Self>) -> AnyElement {
        let device_id = device.id.clone();
        let drop_device = device.id.clone();
        let choose_device = device.id.clone();
        let can_send = device.online && device.capabilities.file_transfer;
        let subtitle = if device.same_account {
            format!("{} · 同账号", device.kind_label())
        } else {
            format!("{} · {}", device.kind_label(), device.subtitle())
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                card()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(48.0))
                                    .rounded(px(12.0))
                                    .bg(gpui::rgba(0xe4efffbb))
                                    .border_1()
                                    .border_color(gpui::rgba(0xa7c2e4e0))
                                    .child(icon("phone.svg", 31.0, 0x3d6086)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(21.0))
                                            .line_height(px(27.0))
                                            .truncate()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .child(device.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .text_sm()
                                            .text_color(rgb(MUTED))
                                            .child(div().min_w_0().truncate().child(subtitle))
                                            .child(div().flex_shrink_0().child(if device.online {
                                                "· 在线"
                                            } else {
                                                "· 离线"
                                            }))
                                            .when(device.online, |this| {
                                                this.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .size(px(6.0))
                                                        .rounded_full()
                                                        .bg(rgb(0x23b779)),
                                                )
                                            }),
                                    ),
                            )
                            .when(can_send, |this| {
                                this.child(
                                    button("send-files", "发送")
                                        .flex_shrink_0()
                                        .px(px(14.0))
                                        .py(px(10.0))
                                        .rounded(px(9.0))
                                        .bg(rgb(0x2768dc))
                                        .text_color(rgb(CARD_BG))
                                        .hover(|style| style.bg(rgb(0x194abc)))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.send_files(device_id.clone(), cx)
                                        })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .pt(px(10.0))
                            .child(badge_with_icon(
                                "swap.svg",
                                if can_send {
                                    "互传可用"
                                } else {
                                    "互传不可用"
                                },
                            ))
                            .child(badge_with_icon(
                                "clipboard.svg",
                                if device.capabilities.clipboard && self.settings.clipboard_enabled
                                {
                                    "剪贴板已启用"
                                } else {
                                    "剪贴板未启用"
                                },
                            )),
                    ),
            )
            .child(
                card().flex().flex_col().gap_3().child(
                    div()
                        .id("file-drop-zone")
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_5()
                        .rounded(px(16.0))
                        .bg(gpui::rgba(0xf5faffb0))
                        .border_1()
                        .border_dashed()
                        .border_color(rgb(0xb2ccec))
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .text_center()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(40.0))
                                .rounded_lg()
                                .bg(rgb(0xeaf3ff))
                                .border_1()
                                .border_color(rgb(0xc9def9))
                                .child(icon("upload.svg", 24.0, ACCENT)),
                        )
                        .child(
                            div()
                                .text_color(rgb(TEXT))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child("将文件拖拽至此，直接发送到设备"),
                        )
                        .child(
                            outline_button("choose-files", "选择文件").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.send_files(choose_device.clone(), cx);
                                },
                            )),
                        )
                        .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                            let files: Vec<String> = paths
                                .paths()
                                .iter()
                                .filter(|path| path.is_file())
                                .map(|path| path.to_string_lossy().into_owned())
                                .collect();
                            this.send_paths(drop_device.clone(), files, cx);
                        })),
                ),
            )
            .into_any_element()
    }

    fn quick_actions(&mut self, cx: &mut Context<Self>) -> Div {
        let download_dir = self
            .settings
            .download_dir()
            .unwrap_or("~/Downloads/HyperConnect")
            .to_owned();
        card()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon("clipboard.svg", 20.0, ACCENT))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child("跨设备剪贴板"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child("支持文本、图片与文件同步"),
                            ),
                    )
                    .child(self.clipboard_switch("quick-clipboard", cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .pt_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .child("接收目录"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(MUTED))
                                            .truncate()
                                            .child(download_dir.clone()),
                                    ),
                            )
                            .child(outline_button("quick-change-dir", "更改目录").on_click(
                                cx.listener(|this, _, _, cx| this.change_download_dir(cx)),
                            ))
                            .child(
                                div()
                                    .id("quick-open-dir")
                                    .p_1()
                                    .cursor_pointer()
                                    .rounded_md()
                                    .hover(|style| style.bg(rgb(CARD_ALT)))
                                    .child(icon("folder.svg", 18.0, MUTED))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_path(&download_dir, cx)
                                    })),
                            ),
                    ),
            )
    }

    fn transfers_view(&mut self, cx: &mut Context<Self>) -> Div {
        let mut rows = Vec::new();
        for transfer in self.transfers.iter().rev() {
            let device_name = transfer
                .device_name
                .as_deref()
                .or_else(|| {
                    self.devices
                        .iter()
                        .find(|device| device.id == transfer.device_id)
                        .map(|device| device.name.as_str())
                })
                .unwrap_or("未知设备");
            rows.push(transfer_row_inner(transfer, device_name, cx).into_any_element());
        }
        div()
            .flex()
            .flex_col()
            .w_full()
            .child(page_header("传输记录", "电脑与手机之间的文件收发记录", cx))
            .child(
                div()
                    .id("transfer-list")
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .child(if rows.is_empty() {
                        card()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child("暂无传输记录")
                            .into_any_element()
                    } else {
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .children(rows)
                            .into_any_element()
                    }),
            )
    }

    fn clipboard_switch(&self, id: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        let enabled = self.settings.clipboard_enabled;
        div()
            .id(id)
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_2()
            .flex_shrink_0()
            .text_xs()
            .text_color(rgb(MUTED))
            .child(if enabled { "已开启" } else { "已关闭" })
            .child(
                div()
                    .w(px(37.0))
                    .h(px(20.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .px(px(2.0))
                    .bg(rgb(if enabled { ACCENT } else { 0xadb9c4 }))
                    .when(enabled, |this| this.justify_end())
                    .child(div().size(px(16.0)).rounded_full().bg(rgb(CARD_BG))),
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_clipboard(cx)))
    }

    fn clipboard_view(&mut self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .w_full()
            .child(page_header("剪贴板", "跨设备复制粘贴", cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_4()
                    .child(
                        card()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .child("跨设备剪贴板"),
                                    )
                                    .child(self.clipboard_switch("clipboard-toggle", cx)),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(MUTED))
                                    .child("支持文本、图片以及从文件管理器复制的文件。"),
                            ),
                    )
                    .child(
                        card()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child("使用说明"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(MUTED))
                                    .child("手机复制文字或图片后，在电脑按 Ctrl+V 即可粘贴。"),
                            )
                            .child(div().text_sm().text_color(rgb(MUTED)).child(
                                "电脑复制文本、图片或在文件管理器复制文件后，可在手机输入框粘贴。",
                            ))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(MUTED))
                                    .child("关闭此开关只会暂停同步，不影响文件互传。"),
                            ),
                    ),
            )
    }

    fn save_device_name(&mut self, cx: &mut Context<Self>) {
        if self.saving_name {
            return;
        }
        let Some(value) = self
            .name_input
            .as_ref()
            .and_then(|input| input.read(cx).value())
        else {
            self.set_toast("请先完成输入法选字", cx);
            return;
        };
        let value = value.trim().to_owned();
        self.saving_name = true;
        cx.notify();
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                client.call(
                    "interconnect.setFeatureSetting",
                    json!({"key": "deviceName", "value": value}),
                )
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.saving_name = false;
                match result {
                    Ok(reply)
                        if reply.get("accepted").and_then(Value::as_bool) == Some(true)
                            && reply.get("deviceName").is_some() =>
                    {
                        this.settings.device_name = reply["deviceName"].as_str().map(str::to_owned);
                        this.name_input = None;
                        this.set_toast("设备名称已保存，将在重新连接时生效", cx);
                    }
                    Ok(_) => this.set_toast("守护进程未保存设备名称，请确认已更新到新版", cx),
                    Err(error) => this.set_toast(format!("保存失败：{error}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn device_name_setting(&self, cx: &mut Context<Self>) -> Div {
        let mut section = card()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child("设备名称"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("显示给手机的电脑名称，最多 48 个字符。留空使用默认名称。"),
            );
        if let Some(input) = &self.name_input {
            section = section.child(input.clone()).child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(button("cancel-device-name", "取消").on_click(cx.listener(
                        |this, _, _, cx| {
                            if !this.saving_name {
                                this.name_input = None;
                                cx.notify();
                            }
                        },
                    )))
                    .child(
                        button(
                            "save-device-name",
                            if self.saving_name {
                                "保存中…"
                            } else {
                                "保存"
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.save_device_name(cx))),
                    ),
            );
        } else {
            section = section.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().truncate().text_sm().child(
                            self.settings
                                .device_name
                                .clone()
                                .unwrap_or_else(|| "默认名称".into()),
                        ),
                    )
                    .child(button("edit-device-name", "更改").flex_shrink_0().on_click(
                        cx.listener(|this, _, window, cx| {
                            let value = this.settings.device_name.clone().unwrap_or_default();
                            let input = cx.new(|cx| name_input::NameInput::new(value, cx));
                            input.read(cx).focus_handle().focus(window, cx);
                            this.name_input = Some(input);
                            cx.notify();
                        }),
                    )),
            );
        }
        section
    }

    fn settings_view(&mut self, cx: &mut Context<Self>) -> Div {
        let download_dir = self
            .settings
            .download_dir()
            .unwrap_or("~/Downloads/HyperConnect")
            .to_owned();
        div()
            .flex()
            .flex_col()
            .w_full()
            .child(page_header("设置", "接收目录与连接选项", cx))
            .child(
                div()
                    .id("settings-scroll")
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_4()
                    .child(self.device_name_setting(cx))
                    .child(
                        card()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child("文件互传"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .min_w_0()
                                            .flex_1()
                                            .gap_1()
                                            .child(div().text_sm().child("接收目录"))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(rgb(MUTED))
                                                    .truncate()
                                                    .child(download_dir.clone()),
                                            ),
                                    )
                                    .child(
                                        button("change-download-dir", "更改")
                                            .flex_shrink_0()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.change_download_dir(cx)
                                            })),
                                    )
                                    .child(
                                        button("open-download-dir", "打开")
                                            .flex_shrink_0()
                                            .on_click(cx.listener({
                                                let download_dir = download_dir.clone();
                                                move |this, _, _, cx| {
                                                    this.open_path(&download_dir, cx)
                                                }
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        card()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .child("跨设备剪贴板"),
                                    )
                                    .child(self.clipboard_switch("settings-clipboard", cx)),
                            )
                            .child(div().text_xs().text_color(rgb(MUTED)).child(
                                "同步文本、图片和从文件管理器复制的文件。关闭不影响文件互传。",
                            )),
                    )
                    .child(
                        card()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child("运行信息"),
                            )
                            .child(info_line("守护进程", rpc::socket_path()))
                            .child(info_line(
                                "数据目录",
                                std::env::var("HOME")
                                    .map(|home| {
                                        format!("{home}/.local/share/hyperconnect-continuity")
                                    })
                                    .unwrap_or_else(|_| {
                                        "~/.local/share/hyperconnect-continuity".to_owned()
                                    }),
                            ))
                            .child(info_line(
                                "小米账号",
                                self.account
                                    .display_name
                                    .clone()
                                    .or(self.account.user_id.clone())
                                    .unwrap_or_else(|| "未登录".to_owned()),
                            ))
                            .child(info_line(
                                "设备证书",
                                if self.account.token_available {
                                    "已就绪"
                                } else {
                                    "未就绪"
                                },
                            ))
                            .child(info_line("版本", "0.1.0 (GPUI)"))
                            .child(
                                div().flex().gap_2().child(
                                    button("logout", "退出登录")
                                        .on_click(cx.listener(|this, _, _, cx| this.logout(cx))),
                                ),
                            ),
                    ),
            )
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_root(window, cx)
    }
}

fn page_header(title: &'static str, subtitle: &'static str, _cx: &mut Context<Root>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(rgb(BORDER))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xl()
                        .font_weight(gpui::FontWeight::BOLD)
                        .child(title),
                )
                .child(div().text_xs().text_color(rgb(MUTED)).child(subtitle)),
        )
        .child(div().flex_1())
}

fn card() -> Div {
    div()
        .p(px(18.0))
        .rounded(px(18.0))
        .bg(gpui::linear_gradient(
            135.0,
            gpui::linear_color_stop(gpui::rgba(0xffffffff), 0.0),
            gpui::linear_color_stop(gpui::rgba(0xf3f9fdec), 1.0),
        ))
        .border_1()
        .border_color(gpui::rgba(0xf6fcffee))
        .shadow(vec![
            gpui::BoxShadow::new(px(0.0), px(4.0), gpui::rgba(0x43597418).into())
                .blur_radius(px(12.0)),
            gpui::BoxShadow::new(px(0.0), px(1.0), gpui::rgba(0xffffff80).into())
                .blur_radius(px(2.0)),
        ])
}

fn window_button(id: &'static str, glyph: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(23.0))
        .rounded_full()
        .hover(|style| style.bg(rgb(BORDER)))
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(rgb(MUTED))
        .cursor_pointer()
        .child(icon(glyph, 13.0, TEXT))
}

fn outline_button(id: &'static str, label: &'static str) -> Stateful<Div> {
    button(id, label)
        .flex_shrink_0()
        .px_2()
        .py_1()
        .bg(rgb(CARD_BG))
        .border_1()
        .border_color(rgb(BORDER))
        .hover(|style| style.bg(rgb(CARD_ALT)))
}

fn badge_with_icon(glyph: &'static str, label: &'static str) -> Div {
    badge(label)
        .flex()
        .items_center()
        .gap_1()
        .bg(rgb(0xddebf9))
        .child(icon(glyph, 14.0, 0x386a9b))
        .flex_row_reverse()
}

fn button(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .px_3()
        .py_2()
        .rounded_md()
        .bg(rgb(CARD_ALT))
        .text_sm()
        .text_color(rgb(TEXT))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(BORDER)))
        .child(label.into())
}

fn badge(label: &'static str) -> Div {
    div()
        .px_2()
        .py_1()
        .rounded_full()
        .bg(rgb(ACCENT_DIM))
        .text_xs()
        .text_color(rgb(ACCENT))
        .child(label)
}

fn info_line(label: &'static str, value: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .gap_3()
        .text_sm()
        .child(
            div()
                .w(px(60.0))
                .flex_shrink_0()
                .text_color(rgb(MUTED))
                .child(label),
        )
        .child(div().min_w_0().flex_1().child(value.into()))
}

fn transfer_row_inner(transfer: &Transfer, device_name: &str, cx: &mut Context<Root>) -> Div {
    let percent = transfer.progress.min(100) as f32;
    let file_name = transfer
        .file_name
        .clone()
        .unwrap_or_else(|| "文件".to_owned());
    let direction = if transfer.direction == "receive" {
        "手机 → 电脑"
    } else {
        "电脑 → 手机"
    };
    let status_color = match transfer.status.as_str() {
        "completed" => GREEN,
        "failed" | "rejected" => RED,
        "running" | "pending" | "waitingPeerConfirm" => AMBER,
        _ => MUTED,
    };
    let operation_id = transfer.operation_id.clone();
    let save_path = transfer
        .save_path
        .clone()
        .filter(|_| transfer.direction == "receive" && transfer.status == "completed");
    let date = transfer.updated_at_ms.and_then(format_transfer_date);
    let details = format!(
        "{direction} · {device_name} · {} / {}",
        format_size(transfer.current_size),
        format_size(transfer.total_size)
    );
    card()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .min_w_0()
                        .truncate()
                        .flex_1()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(file_name),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(rgb(status_color))
                        .child(transfer.status_label().to_owned()),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .truncate()
                .child(details),
        )
        .when(!transfer.terminal(), |this| {
            this.child(
                div()
                    .h(px(3.0))
                    .w_full()
                    .rounded_full()
                    .bg(rgb(0xdde6ef))
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(percent / 100.0))
                            .rounded_full()
                            .bg(rgb(ACCENT)),
                    ),
            )
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(date.unwrap_or_else(|| format!("{}%", transfer.progress))),
                )
                .child(div().flex_1())
                .when(
                    transfer.status == "running" || transfer.status == "waitingPeerConfirm",
                    |this| {
                        this.child(button(format!("cancel-{}", operation_id), "取消").on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.cancel_transfer(operation_id.clone(), cx)
                            }),
                        ))
                    },
                )
                .when_some(save_path, |this, path| {
                    this.child(
                        button(
                            format!("open-received-{}", transfer.operation_id),
                            "打开位置",
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if Path::new(&path).is_dir() {
                                this.open_path(&path, cx);
                            } else {
                                this.set_toast("接收目录已不存在", cx);
                            }
                        })),
                    )
                }),
        )
        .when_some(transfer.error.clone(), |this, error| {
            this.child(div().text_xs().text_color(rgb(RED)).child(error))
        })
}

fn fetch_transfer_history(client: &RpcClient) -> (Vec<Transfer>, u64) {
    let Ok(reply) = client.call("interconnect.getTransferHistory", json!({})) else {
        return (Vec::new(), 0);
    };
    let transfers = reply["transfers"]
        .as_array()
        .map(|records| records.iter().filter_map(Transfer::from_event).collect())
        .unwrap_or_default();
    (transfers, reply["revision"].as_u64().unwrap_or_default())
}

fn fetch_account(client: &RpcClient) -> AccountStatus {
    client
        .call("interconnect.getAccountStatus", json!({}))
        .ok()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

fn fetch_devices(client: &RpcClient) -> Vec<Device> {
    client
        .call("interconnect.listDevices", json!({}))
        .ok()
        .and_then(|value| serde_json::from_value::<DevicesResponse>(value).ok())
        .map(|response| response.devices)
        .unwrap_or_default()
}

fn fetch_settings(client: &RpcClient) -> FeatureSettings {
    client
        .call("interconnect.getFeatureSettings", json!({}))
        .ok()
        .and_then(|value| serde_json::from_value::<SettingsResponse>(value).ok())
        .map(|response| response.settings)
        .unwrap_or_default()
}

fn acquire_instance_lock() -> std::io::Result<Option<File>> {
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(tray::runtime_path(".lock"))?;
    let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if result == 0 {
        return Ok(Some(file));
    }
    let error = std::io::Error::last_os_error();
    if error.kind() == std::io::ErrorKind::WouldBlock {
        Ok(None)
    } else {
        Err(error)
    }
}

fn main_window_options(cx: &App) -> WindowOptions {
    static LOGO: std::sync::OnceLock<Arc<image::RgbaImage>> = std::sync::OnceLock::new();
    let icon = LOGO.get_or_init(|| {
        Arc::new(
            image::load_from_memory_with_format(icons::LOGO_PNG, image::ImageFormat::Png)
                .expect("embedded application PNG must decode")
                .into_rgba8(),
        )
    });
    let display = cx.primary_display();
    let units = display.as_ref().map_or(PORTRAIT_DEFAULT_UNITS, |display| {
        let screen = display.bounds().size;
        ((f32::from(screen.height) - 96.0) / f32::from(PORTRAIT_RATIO.1))
            .min((f32::from(screen.width) - 32.0) / f32::from(PORTRAIT_RATIO.0))
            .floor()
            .clamp(1.0, PORTRAIT_DEFAULT_UNITS)
    });
    let display_id = display.map(|display| display.id());
    let bounds = Bounds::centered(display_id, portrait_size(units), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id,
        window_min_size: Some(portrait_size(units.min(PORTRAIT_MIN_UNITS))),
        window_aspect_ratio: Some(PORTRAIT_RATIO),
        window_background: gpui::WindowBackgroundAppearance::Blurred,
        titlebar: Some(gpui::TitlebarOptions {
            title: Some("HyperConnect".into()),
            ..Default::default()
        }),
        window_decorations: Some(gpui::WindowDecorations::Client),
        app_id: Some("hyperconnect-gpui".into()),
        icon: Some(icon.clone()),
        ..Default::default()
    }
}

fn present_window(
    handle: WindowHandle<Root>,
    token: Option<String>,
    cx: &mut gpui::AsyncApp,
) -> anyhow::Result<()> {
    handle.update(cx, |_, window, _| match token {
        Some(token) => window.activate_window_with_token(token),
        None => window.activate_window(),
    })
}

fn main() -> ExitCode {
    let restart = std::env::args_os().any(|arg| arg == "--restart-daemon");
    let _instance_lock = match acquire_instance_lock() {
        Ok(Some(lock)) => lock,
        Ok(None) if !restart && tray::activate_existing() => return ExitCode::SUCCESS,
        Ok(None) => {
            if restart {
                eprintln!("hyperconnect-gpui: 请先从托盘选择「退出界面」，再重启后台");
            } else {
                eprintln!("hyperconnect-gpui: 已经有一个实例在运行，但无法激活它");
            }
            return ExitCode::FAILURE;
        }
        Err(error) => {
            eprintln!("hyperconnect-gpui: 无法获取界面实例锁：{error}");
            return ExitCode::FAILURE;
        }
    };

    let gui = application().with_assets(icons::Icons);
    let (sender, commands) = async_channel::unbounded();
    let activation_socket = match tray::ActivationSocket::bind() {
        Ok(socket) => Some(socket),
        Err(error) => {
            eprintln!("[tray] Cannot bind activation socket: {error}");
            None
        }
    };
    let _activation_task = activation_socket
        .as_ref()
        .map(|socket| smol::spawn(tray::listen(socket.listener.clone(), sender.clone())));

    if restart && let Err(error) = rpc::stop_daemon() {
        eprintln!("hyperconnect-gpui: {error:#}");
        return ExitCode::FAILURE;
    }
    let (client, events) = match RpcClient::connect() {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!("hyperconnect-gpui: {error:#}");
            return ExitCode::FAILURE;
        }
    };

    let tray_service = match tray::register(sender) {
        Ok(service) => Some(service),
        Err(error) => {
            eprintln!("[tray] StatusNotifierItem is unavailable: {error}");
            None
        }
    };
    let has_tray = tray_service.is_some();

    gui.run(move |cx: &mut App| {
        cx.set_app_identity("hyperconnect-gpui", "HyperConnect");
        if has_tray {
            cx.set_quit_mode(gpui::QuitMode::Explicit);
        }
        // Keep one Root and one RPC event consumer while the UI is in the tray.
        let view = cx.new(|cx| Root::new(client, events, cx));
        let initial_view = view.clone();
        let initial_window = cx.open_window(main_window_options(cx), move |_, _| initial_view);
        cx.spawn(async move |cx| {
            let mut handle = match initial_window.await {
                Ok(handle) => handle,
                Err(error) => {
                    eprintln!("hyperconnect-gpui: 无法打开主界面：{error:#}");
                    cx.update(|cx| cx.quit());
                    return;
                }
            };
            while let Ok(command) = commands.recv().await {
                match command {
                    tray::Command::Open(token) => {
                        if present_window(handle, token.clone(), cx).is_ok() {
                            continue;
                        }
                        let options = cx.update(|cx| main_window_options(cx));
                        let view = view.clone();
                        match cx.open_window(options, move |_, _| view).await {
                            Ok(window) => {
                                handle = window;
                                let _ = present_window(handle, token, cx);
                            }
                            Err(error) => {
                                eprintln!("hyperconnect-gpui: 无法打开主界面：{error:#}");
                            }
                        }
                    }
                    tray::Command::Quit => {
                        cx.update(|cx| cx.quit());
                        break;
                    }
                    tray::Command::Unavailable => {
                        cx.update(|cx| {
                            cx.set_quit_mode(gpui::QuitMode::LastWindowClosed);
                            if cx.windows().is_empty() {
                                cx.quit();
                            }
                        });
                    }
                }
            }
        })
        .detach();
    });
    ExitCode::SUCCESS
}
