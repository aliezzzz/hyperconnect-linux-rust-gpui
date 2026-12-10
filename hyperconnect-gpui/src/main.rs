mod credentials;
mod login;
mod model;
mod rpc;

use std::{
    fs::{File, OpenOptions},
    os::fd::AsRawFd,
    path::Path,
    sync::Arc,
    time::Duration,
};

use gpui::{
    AnyElement, App, Bounds, Context, Decorations, Div, ExternalPaths, IntoElement, MouseButton,
    ParentElement, PathPromptOptions, Render, SharedString, Stateful, StatefulInteractiveElement,
    Styled, SystemNotification, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb,
    size,
};
use gpui_platform::application;
use model::{AccountStatus, Device, FeatureSettings, Transfer, format_size};
use rpc::RpcClient;
use serde::Deserialize;
use serde_json::{Value, json};

const APP_BG: u32 = 0x0f1115;
const SIDEBAR_BG: u32 = 0x151a23;
const CARD_BG: u32 = 0x1a202c;
const CARD_ALT: u32 = 0x202838;
const BORDER: u32 = 0x2b3445;
const TEXT: u32 = 0xe8ebf2;
const MUTED: u32 = 0x95a0b3;
const ACCENT: u32 = 0x4c8dff;
const ACCENT_DIM: u32 = 0x1e3357;
const GREEN: u32 = 0x3fb950;
const RED: u32 = 0xf85149;
const AMBER: u32 = 0xd29922;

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
    settings: FeatureSettings,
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
        let selected_device = devices.first().map(|device| device.id.clone());
        let root = Self {
            client,
            events,
            page: Page::Devices,
            account,
            devices,
            selected_device,
            transfers: Vec::new(),
            settings,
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
                    let terminal = update.terminal();
                    let status = update.status.clone();
                    let file_name = update
                        .file_name
                        .clone()
                        .unwrap_or_else(|| "文件".to_owned());
                    let error = update.error.clone();
                    let operation_id = update.operation_id.clone();
                    if let Some(existing) = self
                        .transfers
                        .iter_mut()
                        .find(|transfer| transfer.operation_id == update.operation_id)
                    {
                        *existing = update;
                    } else {
                        self.transfers.push(update);
                    }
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
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(APP_BG))
            .text_color(rgb(TEXT))
            .when(client_decorations, |this| {
                this.child(self.titlebar(window, cx))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .overflow_hidden()
                    .child(self.sidebar(cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .h_full()
                            .overflow_hidden()
                            .child(self.content(cx))
                            .when_some(self.toast.clone(), |this, toast| {
                                this.child(
                                    div()
                                        .mx_4()
                                        .mb_4()
                                        .px_4()
                                        .py_3()
                                        .rounded_md()
                                        .bg(rgb(CARD_ALT))
                                        .border_1()
                                        .border_color(rgb(BORDER))
                                        .text_sm()
                                        .child(toast),
                                )
                            }),
                    ),
            )
    }

    fn titlebar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let maximize_label = if window.is_maximized() { "❐" } else { "□" };
        div()
            .flex()
            .items_center()
            .h(px(36.0))
            .flex_shrink_0()
            .bg(rgb(SIDEBAR_BG))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_1()
                    .h_full()
                    .pl_3()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, window, _| window.start_window_move()),
                    )
                    .child(div().w(px(9.0)).h(px(9.0)).rounded_full().bg(rgb(ACCENT)))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child("HyperConnect"),
                    ),
            )
            .child(
                window_button("window-minimize", "−")
                    .on_click(cx.listener(|_, _, window, _| window.minimize_window())),
            )
            .child(
                window_button("window-maximize", maximize_label)
                    .on_click(cx.listener(|_, _, window, _| window.zoom_window())),
            )
            .child(
                window_button("window-close", "✕")
                    .bg(rgb(0x3a1f24))
                    .hover(|style| style.bg(rgb(RED)))
                    .on_click(cx.listener(|_, _, window, _| window.remove_window())),
            )
    }

    fn sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let account_label = self
            .account
            .display_name
            .clone()
            .or(self.account.user_id.clone())
            .unwrap_or_else(|| "未登录".to_owned());
        let logged_in = self.account.logged_in;
        div()
            .w(px(208.0))
            .h_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .bg(rgb(SIDEBAR_BG))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .px_2()
                    .py_3()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child("HyperConnect"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("Linux Continuity"),
                    ),
            )
            .child(self.nav_item(Page::Devices, "设备", cx))
            .child(self.nav_item(Page::Transfers, "传输记录", cx))
            .child(self.nav_item(Page::Clipboard, "剪贴板", cx))
            .child(self.nav_item(Page::Settings, "设置", cx))
            .child(div().flex_1())
            .child(
                div()
                    .p_3()
                    .rounded_md()
                    .bg(rgb(CARD_BG))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(account_label),
                    )
                    .child(div().text_xs().text_color(rgb(MUTED)).child(if logged_in {
                        "已同步小米账号"
                    } else {
                        "登录后可发现同账号设备"
                    }))
                    .child(
                        button(
                            "account-action",
                            if logged_in { "退出登录" } else { "登录" },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.account.logged_in {
                                this.logout(cx);
                            } else {
                                this.start_login(cx);
                            }
                        })),
                    ),
            )
    }

    fn nav_item(&self, page: Page, label: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        let active = self.page == page;
        div()
            .id(label)
            .w_full()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(if active {
                rgb(ACCENT_DIM)
            } else {
                rgb(SIDEBAR_BG)
            })
            .text_color(if active { rgb(TEXT) } else { rgb(MUTED) })
            .cursor_pointer()
            .hover(|style| style.bg(rgb(CARD_BG)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.page = page;
                cx.notify();
            }))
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
            .size_full()
            .items_center()
            .justify_center()
            .p_8()
            .child(
                card()
                    .w(px(460.0))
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
            .or_else(|| devices.first().map(|device| device.id.clone()));
        let selected = selected_id
            .as_ref()
            .and_then(|id| devices.iter().find(|device| &device.id == id))
            .cloned();

        let mut device_cards = Vec::new();
        for (index, device) in devices.iter().enumerate() {
            let active = selected_id.as_deref() == Some(device.id.as_str());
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
                    .border_color(if active { rgb(ACCENT) } else { rgb(BORDER) })
                    .bg(if active { rgb(CARD_ALT) } else { rgb(CARD_BG) })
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
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(name),
                            )
                            .child(div().flex_1())
                            .child(div().text_xs().text_color(rgb(MUTED)).child(status)),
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

        let header = page_header("设备", "同一局域网内的同账号设备", cx).child(
            button("refresh-devices", "刷新")
                .on_click(cx.listener(|this, _, _, cx| this.refresh_devices(cx))),
        );

        let list =
            if device_cards.is_empty() {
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
                        button("refresh-empty", "重新扫描")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_devices(cx))),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(device_cards)
                    .into_any_element()
            };

        let cert_error = self.account.certs_error.clone();
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .when_some(cert_error, |this, error| {
                this.child(
                    div()
                        .mx_6()
                        .mt_4()
                        .p_3()
                        .rounded_md()
                        .bg(rgb(CARD_ALT))
                        .border_1()
                        .border_color(rgb(RED))
                        .text_sm()
                        .text_color(rgb(RED))
                        .child(format!("设备证书初始化失败：{error}")),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .gap_4()
                    .p_6()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("device-list")
                            .w(px(360.0))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .overflow_scroll()
                            .child(list),
                    )
                    .child(
                        div()
                            .id("device-detail")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .gap_4()
                            .overflow_scroll()
                            .child(match selected {
                                Some(device) => self.device_detail(&device, cx),
                                None => card()
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(rgb(MUTED))
                                            .child("选择左侧设备查看详情"),
                                    )
                                    .into_any_element(),
                            }),
                    ),
            )
    }

    fn device_detail(&mut self, device: &Device, cx: &mut Context<Self>) -> AnyElement {
        let device_id = device.id.clone();
        let drop_device = device.id.clone();
        let transfers: Vec<Transfer> = self
            .transfers
            .iter()
            .filter(|transfer| transfer.device_id == device.id)
            .take(6)
            .cloned()
            .collect();
        let download_dir = self
            .settings
            .download_dir()
            .unwrap_or("~/Downloads/HyperConnect")
            .to_owned();
        card()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(device.name.clone()),
                    )
                    .child(div().flex_1())
                    .child(button("send-files", "发送文件").bg(rgb(ACCENT)).on_click(
                        cx.listener(move |this, _, _, cx| this.send_files(device_id.clone(), cx)),
                    )),
            )
            .child(div().text_sm().text_color(rgb(MUTED)).child(format!(
                "{} · {} · {} · {}",
                device.kind_label(),
                device.subtitle(),
                if device.online { "在线" } else { "离线" },
                if device.same_account {
                    "同账号"
                } else {
                    "其他账号"
                }
            )))
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(info_tile(
                        "互传",
                        if device.capabilities.file_transfer {
                            "可用"
                        } else {
                            "不可用"
                        },
                    ))
                    .child(info_tile(
                        "剪贴板",
                        if device.capabilities.clipboard {
                            "可用"
                        } else {
                            "不可用"
                        },
                    ))
                    .child(info_tile("接收目录", &download_dir)),
            )
            .child(
                div()
                    .id("file-drop-zone")
                    .p_6()
                    .rounded_lg()
                    .border_2()
                    .border_dashed()
                    .border_color(rgb(BORDER))
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .text_center()
                    .child("将文件或文件夹拖拽到这里，直接发送到手机")
                    .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                        let files: Vec<String> = paths
                            .paths()
                            .iter()
                            .filter(|path| path.is_file())
                            .map(|path| path.to_string_lossy().into_owned())
                            .collect();
                        this.send_paths(drop_device.clone(), files, cx);
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child("最近传输"),
                    )
                    .child(div().flex_1())
                    .child(
                        button("open-downloads", "打开接收目录").on_click(cx.listener({
                            let download_dir = download_dir.clone();
                            move |this, _, _, cx| this.open_path(&download_dir, cx)
                        })),
                    ),
            )
            .child(if transfers.is_empty() {
                div()
                    .p_4()
                    .rounded_md()
                    .bg(rgb(CARD_ALT))
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("还没有传输记录。点击「发送文件」或从手机分享文件到电脑。")
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(
                        transfers
                            .into_iter()
                            .map(|transfer| transfer_row_with_device(&transfer, &device.name, cx)),
                    )
                    .into_any_element()
            })
            .into_any_element()
    }

    fn transfers_view(&mut self, cx: &mut Context<Self>) -> Div {
        let transfers = self.transfers.clone();
        let device_names: Vec<(String, String)> = self
            .devices
            .iter()
            .map(|device| (device.id.clone(), device.name.clone()))
            .collect();
        let mut rows = Vec::new();
        for transfer in transfers.iter().rev().take(50) {
            let device_name = device_names
                .iter()
                .find(|(id, _)| id == &transfer.device_id)
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| "未知设备".to_owned());
            rows.push(transfer_row_with_device(transfer, &device_name, cx).into_any_element());
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(page_header("传输记录", "电脑与手机之间的文件收发记录", cx))
            .child(
                div()
                    .id("transfer-list")
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_6()
                    .overflow_scroll()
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

    fn clipboard_view(&mut self, cx: &mut Context<Self>) -> Div {
        let enabled = self.settings.clipboard_enabled;
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(page_header("剪贴板", "跨设备复制粘贴", cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_6()
                    .child(
                        card()
                            .flex()
                            .items_center()
                            .gap_4()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .child("跨设备剪贴板"),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(rgb(MUTED))
                                            .child("支持文本、图片以及从文件管理器复制的文件。"),
                                    ),
                            )
                            .child(div().flex_1())
                            .child(
                                button(
                                    "clipboard-toggle",
                                    if enabled { "已开启" } else { "已关闭" },
                                )
                                .bg(if enabled { rgb(GREEN) } else { rgb(CARD_ALT) })
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_clipboard(cx))),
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

    fn settings_view(&mut self, cx: &mut Context<Self>) -> Div {
        let download_dir = self
            .settings
            .download_dir()
            .unwrap_or("~/Downloads/HyperConnect")
            .to_owned();
        let clipboard = self.settings.clipboard_enabled;
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(page_header("设置", "接收目录与连接选项", cx))
            .child(
                div()
                    .id("settings-scroll")
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_6()
                    .overflow_scroll()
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
                                            .gap_1()
                                            .child(div().text_sm().child("接收目录"))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(rgb(MUTED))
                                                    .child(download_dir.clone()),
                                            ),
                                    )
                                    .child(div().flex_1())
                                    .child(button("change-download-dir", "更改").on_click(
                                        cx.listener(|this, _, _, cx| this.change_download_dir(cx)),
                                    ))
                                    .child(button("open-download-dir", "打开").on_click(
                                        cx.listener({
                                            let download_dir = download_dir.clone();
                                            move |this, _, _, cx| this.open_path(&download_dir, cx)
                                        }),
                                    )),
                            ),
                    )
                    .child(
                        card()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child("内容同步"),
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
                                            .gap_1()
                                            .child(div().text_sm().child("跨设备剪贴板"))
                                            .child(div().text_xs().text_color(rgb(MUTED)).child(
                                                if clipboard { "已开启" } else { "已关闭" },
                                            )),
                                    )
                                    .child(div().flex_1())
                                    .child(
                                        button(
                                            "settings-clipboard",
                                            if clipboard { "关闭" } else { "开启" },
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.toggle_clipboard(cx)),
                                        ),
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
        .px_6()
        .py_4()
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
        .p_4()
        .rounded_lg()
        .bg(rgb(CARD_BG))
        .border_1()
        .border_color(rgb(BORDER))
}

fn window_button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(44.0))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(rgb(MUTED))
        .cursor_pointer()
        .child(label)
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

fn info_tile(label: &'static str, value: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded_md()
        .bg(rgb(CARD_ALT))
        .child(div().text_xs().text_color(rgb(MUTED)).child(label))
        .child(div().text_sm().child(value.to_owned()))
}

fn info_line(label: &'static str, value: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .gap_3()
        .text_sm()
        .child(div().w(px(100.0)).text_color(rgb(MUTED)).child(label))
        .child(div().flex_1().child(value.into()))
}

fn transfer_row_with_device(
    transfer: &Transfer,
    device_name: &str,
    cx: &mut Context<Root>,
) -> AnyElement {
    transfer_row_inner(transfer, device_name, cx).into_any_element()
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
    let save_path = transfer.save_path.clone();
    div()
        .p_3()
        .rounded_md()
        .bg(rgb(CARD_ALT))
        .border_1()
        .border_color(rgb(BORDER))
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
                        .text_sm()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(file_name),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(status_color))
                        .child(transfer.status_label().to_owned()),
                ),
        )
        .child(div().text_xs().text_color(rgb(MUTED)).child(format!(
            "{direction} · {device_name} · {} / {}",
            format_size(transfer.current_size),
            format_size(transfer.total_size)
        )))
        .child(
            div()
                .h(px(6.0))
                .w_full()
                .rounded_full()
                .bg(rgb(BORDER))
                .child(
                    div()
                        .h_full()
                        .w(px((percent / 100.0 * 520.0).max(0.0)))
                        .rounded_full()
                        .bg(rgb(if transfer.status == "failed" {
                            RED
                        } else {
                            ACCENT
                        })),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!("{}%", transfer.progress)),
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
                            let parent = Path::new(&path)
                                .parent()
                                .map(|parent| parent.to_string_lossy().into_owned())
                                .unwrap_or(path.clone());
                            this.open_path(&parent, cx);
                        })),
                    )
                })
                .when_some(transfer.error.clone(), |this, error| {
                    this.child(div().text_xs().text_color(rgb(RED)).child(error))
                }),
        )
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

fn acquire_instance_lock() -> Option<File> {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let path = base.join(format!("hyperconnect-gpui-{}.lock", unsafe {
        libc::getuid()
    }));
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)
        .ok()?;
    let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    (result == 0).then_some(file)
}

fn main() {
    let Some(_instance_lock) = acquire_instance_lock() else {
        eprintln!("hyperconnect-gpui: 已经有一个实例在运行");
        std::process::exit(0);
    };
    let (client, events) = match RpcClient::connect() {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!("hyperconnect-gpui: {error:#}");
            std::process::exit(1);
        }
    };

    application().run(move |cx: &mut App| {
        cx.set_app_identity("hyperconnect-gpui", "HyperConnect");
        let bounds = Bounds::centered(None, size(px(1120.0), px(760.0)), cx);
        let view = cx.new(|cx| Root::new(client.clone(), events.clone(), cx));
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("HyperConnect".into()),
                    ..Default::default()
                }),
                window_decorations: Some(gpui::WindowDecorations::Client),
                ..Default::default()
            },
            move |_, _| view,
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
