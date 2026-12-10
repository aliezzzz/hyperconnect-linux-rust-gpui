use crate::{
    credentials::{self, Credentials},
    rpc::RpcClient,
};
use anyhow::{Context, Result};
use serde_json::json;
use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

pub fn helper_binary() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let candidate = parent.join("xiaomi-login-webkit");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join("xiaomi-login-webkit"))
            .find(|candidate| candidate.is_file())
    })
}

fn run_helper() -> Result<Credentials> {
    let helper = helper_binary().context(
        "未找到 xiaomi-login-webkit，请先构建 workspace（cargo build -p xiaomi-login-webkit）",
    )?;
    let output = Command::new(helper)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .context("无法启动小米账号登录窗口")?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = detail.trim();
        if detail.is_empty() {
            anyhow::bail!("小米账号登录已取消或失败");
        }
        anyhow::bail!("小米账号登录已取消或失败：{detail}");
    }
    let stdout = String::from_utf8(output.stdout).context("登录窗口返回了无效文本")?;
    let line = stdout
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with("{\"user_id\""))
        .context("登录窗口没有返回凭据")?;
    serde_json::from_str(line).context("无法解析登录窗口返回的凭据")
}

pub fn login_and_sync(client: &RpcClient) -> Result<Credentials> {
    let credentials = run_helper()?;
    credentials::save(&credentials)?;
    client.call("interconnect.acceptPrivacyConsent", json!({}))?;
    client.call(
        "interconnect.syncAccount",
        json!({
            "loggedIn": true,
            "userId": credentials.user_id,
            "cUserId": credentials.c_user_id,
            "passToken": credentials.pass_token,
            "nickName": credentials.nick_name,
        }),
    )?;
    Ok(credentials)
}

pub fn logout(client: &RpcClient) -> Result<()> {
    credentials::clear();
    client.call("interconnect.syncAccount", json!({ "loggedIn": false }))?;
    Ok(())
}

pub fn sync_saved(client: &RpcClient) -> Result<Option<Credentials>> {
    let Some(credentials) = credentials::load() else {
        return Ok(None);
    };
    client.call("interconnect.acceptPrivacyConsent", json!({}))?;
    client.call(
        "interconnect.syncAccount",
        json!({
            "loggedIn": true,
            "userId": credentials.user_id,
            "cUserId": credentials.c_user_id,
            "passToken": credentials.pass_token,
            "nickName": credentials.nick_name,
        }),
    )?;
    Ok(Some(credentials))
}
