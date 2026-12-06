use crate::config::AppConfig;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

#[derive(Debug, Serialize)]
struct SignRequest<'a> {
    url: &'a str,
    device_id: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    bdms_path: &'a str,
    headers: &'a BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct SignResponse {
    headers: BTreeMap<String, String>,
}

/// Calls the on-demand Node.js bdms.node bridge for a single request.
/// The bridge exits immediately after returning X-Helios & X-Medusa (0 MB RAM while listening).
pub async fn sign_pc_request(
    url: &str,
    device_id: &str,
    bdms_path: &str,
    headers: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>> {
    let script = AppConfig::resolve_bridge_script();
    if !script.exists() {
        return Err(anyhow!("找不到签名桥接脚本: {}", script.display()));
    }

    let payload = serde_json::to_vec(&SignRequest {
        url,
        device_id,
        bdms_path,
        headers,
    })?;

    let mut child = Command::new("node")
        .arg(&script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("启动 node 签名桥接器失败（请确认已安装 Node.js）")?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(&payload).await?;
        stdin.shutdown().await?;
    }

    let output = child.wait_with_output().await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(anyhow!("bdms.node 签名失败: {}", stderr.trim()));
    }

    let resp: SignResponse =
        serde_json::from_slice(&output.stdout).context("解析签名桥接器输出失败")?;
    Ok(resp.headers)
}
