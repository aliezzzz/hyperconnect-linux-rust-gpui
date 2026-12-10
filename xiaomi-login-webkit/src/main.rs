//! One-shot WebKitGTK login window for Xiaomi SSO.
//!
//! The process prints a single JSON object containing the cookies needed by the
//! continuity daemon and exits immediately. It intentionally uses an ephemeral
//! WebKit context so no login page data or cookies are written to disk.

use anyhow::{Context, Result};
use gtk::prelude::*;
use serde::Serialize;
use std::{cell::Cell, io::Write, rc::Rc};
use webkit2gtk::{CookieManagerExt, WebContextExt, WebViewExt};

const LOGIN_URL: &str =
    "https://account.xiaomi.com/pass/serviceLogin?sid=miconnect&_locale=zh_CN&_snsNone=true";

#[derive(Serialize)]
struct Credentials {
    user_id: String,
    c_user_id: Option<String>,
    pass_token: String,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("xiaomi-login-webkit: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    gtk::init().context("failed to initialise GTK")?;

    let context = webkit2gtk::WebContext::new_ephemeral();
    let view = webkit2gtk::WebView::builder().web_context(&context).build();
    let settings = webkit2gtk::Settings::builder()
        .user_agent(
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 \
             (KHTML, like Gecko) Chrome/144.0.0.0 Safari/537.36",
        )
        .build();
    view.set_settings(&settings);
    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title("登录小米账号");
    window.set_default_size(520, 760);
    window.set_position(gtk::WindowPosition::Center);
    window.add(&view);

    let finished = Rc::new(Cell::new(false));
    let success = Rc::new(Cell::new(false));
    {
        let finished = finished.clone();
        window.connect_delete_event(move |_, _| {
            finished.set(true);
            gtk::main_quit();
            glib::Propagation::Proceed
        });
    }

    let cookie_manager = context
        .cookie_manager()
        .context("WebKit did not provide a cookie manager")?;
    let login_url = std::env::var("XIAOMI_LOGIN_URL").unwrap_or_else(|_| LOGIN_URL.to_owned());
    let cookie_uri = std::env::var("XIAOMI_LOGIN_COOKIE_URI")
        .unwrap_or_else(|_| "https://account.xiaomi.com".to_owned());

    {
        let finished = finished.clone();
        let cookie_uri = cookie_uri.clone();
        let success = success.clone();
        let window = window.clone();
        glib::timeout_add_seconds_local(2, move || {
            if finished.get() {
                return glib::ControlFlow::Break;
            }
            let finished = finished.clone();
            let success = success.clone();
            let window = window.clone();
            let cookie_uri = cookie_uri.clone();
            cookie_manager.cookies(&cookie_uri, None::<&gio::Cancellable>, move |result| {
                if finished.get() {
                    return;
                }
                let Ok(cookies) = result else {
                    return;
                };
                let mut user_id: Option<String> = None;
                let mut c_user_id: Option<String> = None;
                let mut pass_token: Option<String> = None;
                for mut cookie in cookies {
                    let Some(name) = cookie.name() else {
                        continue;
                    };
                    let value = cookie.value().map(|value| value.to_string());
                    match name.as_str() {
                        "userId" => user_id = value,
                        "cUserId" => c_user_id = value,
                        "passToken" => pass_token = value,
                        _ => {}
                    }
                }
                let (Some(user_id), Some(pass_token)) = (user_id, pass_token) else {
                    return;
                };
                if finished.replace(true) {
                    return;
                }
                success.set(true);
                let credentials = Credentials {
                    user_id,
                    c_user_id,
                    pass_token,
                };
                match serde_json::to_string(&credentials) {
                    Ok(json) => {
                        println!("{json}");
                        let _ = std::io::stdout().flush();
                        window.close();
                        gtk::main_quit();
                    }
                    Err(error) => {
                        eprintln!("xiaomi-login-webkit: failed to encode credentials: {error}");
                        window.close();
                        gtk::main_quit();
                    }
                }
            });
            glib::ControlFlow::Continue
        });
    }

    view.load_uri(&login_url);
    window.show_all();
    gtk::main();

    if !success.get() {
        anyhow::bail!("登录已取消或未完成");
    }
    Ok(())
}
