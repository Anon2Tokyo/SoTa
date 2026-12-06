use crate::config::AppConfig;
use crate::decrypt::{decrypt_cenc_mp4, decrypt_spade_a};
use crate::lyrics::{parse_lyrics, LyricLine};
use crate::signer::sign_pc_request;
use anyhow::{anyhow, Context, Result};
use md5::{Digest, Md5};
use rand::Rng;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, SET_COOKIE};
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

const MOBILE_UA: &str = "com.luna.music/8986 (Linux; U; Android 14; zh_CN; Pixel 8; build/TQ3A; tt-ok/3.12.0.2)";
const PC_UA: &str = "LunaPC/3.9.0(30090000)";
const PASSPORT_UA: &str = "LunaPC/3.0.0(290101097)";

#[derive(Debug, Clone)]
pub struct Track {
    pub id: String,
    pub name: String,
    pub artist: String,
    #[allow(dead_code)]
    pub album: String,
    pub duration_ms: u64,
    pub is_vip: bool,
    pub is_liked: bool,
}

#[derive(Debug, Clone)]
pub struct Playlist {
    pub id: String,
    pub title: String,
    pub count: u64,
}

#[derive(Debug, Clone)]
pub struct UserProfile {
    pub nickname: String,
    pub is_vip: bool,
}

#[derive(Debug, Clone)]
pub struct StreamSpec {
    pub primary_url: String,
    pub backup_url: Option<String>,
    pub aes_key: Option<[u8; 16]>,
    pub file_ext: String,
    pub quality_label: String,
    pub duration_secs: f64,
    pub lyrics: Vec<LyricLine>,
}

#[derive(Debug, Clone)]
pub struct QrSession {
    pub token: String,
    pub qr_url: String,
    pub is_frontier: bool,
    pub device_id: String,
    pub install_id: String,
    pub ms_token: String,
    pub portrait_id: String,
    pub cookie_header: String,
}

#[derive(Debug, Clone)]
pub enum QrPollState {
    Waiting,
    Scanned,
    Confirmed(String),
    NeedVerify {
        url: String,
        decision: Value,
        sms_code_key: Option<String>,
        desc: String,
    },
    Expired,
    Failed(String),
}

#[derive(Clone)]
pub struct SodaClient {
    http: reqwest::Client,
}

impl SodaClient {
    pub fn new() -> Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(15))
            .read_timeout(std::time::Duration::from_secs(30))
            .build()?;
        Ok(Self { http })
    }

    fn mobile_params(cfg: &AppConfig) -> Vec<(&'static str, String)> {
        let iid = cfg
            .device_id
            .parse::<u64>()
            .map(|n| (n.saturating_add(3)).to_string())
            .unwrap_or_else(|_| cfg.device_id.clone());
        vec![
            ("aid", "386088".into()),
            ("app_name", "luna".into()),
            ("device_id", cfg.device_id.clone()),
            ("iid", iid),
            ("version_code", "8986".into()),
            ("channel", "google_play".into()),
            ("device_platform", "android".into()),
            ("device_type", "Pixel 8".into()),
            ("os_version", "14".into()),
            ("ac", "wifi".into()),
            ("tz_name", "Asia/Shanghai".into()),
        ]
    }

    fn pc_params(cfg: &AppConfig) -> Vec<(&'static str, String)> {
        vec![
            ("aid", "386088".into()),
            ("app_name", "luna_pc".into()),
            ("region", "cn".into()),
            ("geo_region", "cn".into()),
            ("os_region", "cn".into()),
            ("device_id", cfg.device_id.clone()),
            ("iid", cfg.device_id.clone()),
            ("fp", cfg.device_id.clone()),
            ("version_name", "3.9.0".into()),
            ("version_code", "30090000".into()),
            ("channel", "official".into()),
            ("build_mode", "master".into()),
            ("ac", "wifi".into()),
            ("tz_name", "Asia/Shanghai".into()),
            ("device_platform", "windows".into()),
            ("device_type", "Windows".into()),
            ("os_version", "10.0.26200".into()),
        ]
    }

    async fn signed_pc_get(
        &self,
        cfg: &AppConfig,
        path: &str,
        extra_params: &[(&str, &str)],
    ) -> Result<Value> {
        let mut url = Url::parse(&format!("https://api.qishui.com{}", path))?;
        {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in Self::pc_params(cfg) {
                pairs.append_pair(k, &v);
            }
            for (k, v) in extra_params {
                pairs.append_pair(k, v);
            }
        }
        let url_str = url.to_string();

        let mut sign_headers = BTreeMap::new();
        sign_headers.insert("accept".into(), "application/json,text/plain,*/*".into());
        sign_headers.insert("user-agent".into(), PC_UA.into());
        sign_headers.insert("referer".into(), "https://www.qishui.com/".into());
        if cfg.has_cookie() {
            sign_headers.insert("cookie".into(), cfg.cookie.trim().to_string());
        }

        let sig = sign_pc_request(&url_str, &cfg.device_id, &cfg.bdms_path, &sign_headers).await?;
        let req_headers = build_header_map(&sign_headers, &sig);

        let text = self
            .http
            .get(&url_str)
            .headers(req_headers)
            .send()
            .await?
            .text()
            .await?;

        if text.trim().is_empty() {
            return Err(anyhow!("{} 返回空 body", path));
        }
        Ok(serde_json::from_str(&text)?)
    }

    async fn signed_pc_post(&self, cfg: &AppConfig, path: &str, body_val: &Value) -> Result<Value> {
        let mut url = Url::parse(&format!("https://api.qishui.com{}", path))?;
        {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in Self::pc_params(cfg) {
                pairs.append_pair(k, &v);
            }
        }
        let url_str = url.to_string();
        let body = body_val.to_string();

        let mut hasher = Md5::new();
        hasher.update(body.as_bytes());
        let stub = hex::encode_upper(hasher.finalize());

        let mut sign_headers = BTreeMap::new();
        sign_headers.insert("accept".into(), "application/json,text/plain,*/*".into());
        sign_headers.insert("user-agent".into(), PC_UA.into());
        sign_headers.insert("content-type".into(), "application/json; charset=utf-8".into());
        sign_headers.insert("referer".into(), "https://www.qishui.com/".into());
        sign_headers.insert("x-ss-stub".into(), stub);
        if cfg.has_cookie() {
            sign_headers.insert("cookie".into(), cfg.cookie.trim().to_string());
        }
        sign_headers.insert("x-luna-background-type".into(), "foreground".into());
        sign_headers.insert("x-luna-is-background-req".into(), "0".into());
        sign_headers.insert("x-luna-is-local-user".into(), "1".into());

        let sig = sign_pc_request(&url_str, &cfg.device_id, &cfg.bdms_path, &sign_headers).await?;
        let req_headers = build_header_map(&sign_headers, &sig);

        let text = self
            .http
            .post(&url_str)
            .headers(req_headers)
            .body(body)
            .send()
            .await?
            .text()
            .await?;

        if text.trim().is_empty() {
            return Err(anyhow!("{} 返回空 body", path));
        }
        Ok(serde_json::from_str(&text)?)
    }

    /// Checks logged-in user profile & VIP status.
    pub async fn fetch_me(&self, cfg: &AppConfig) -> Result<UserProfile> {
        if !cfg.has_cookie() {
            return Err(anyhow!("未配置 Cookie"));
        }
        let json = self.signed_pc_get(cfg, "/luna/pc/me", &[]).await?;
        let code = json.get("status_code").and_then(|v| v.as_i64()).unwrap_or(0);
        if code == 1000016 {
            return Err(anyhow!("Cookie 已失效，请按 L 扫码或 c 重新导入"));
        }
        let nickname = json
            .pointer("/my_info/nickname")
            .and_then(|v| v.as_str())
            .unwrap_or("汽水用户")
            .to_string();
        let is_vip = json
            .pointer("/my_info/is_vip")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        Ok(UserProfile { nickname, is_vip })
    }

    /// Searches tracks via bdms-signed PC `/luna/pc/search/track` (works with or without Cookie).
    pub async fn search_tracks(&self, cfg: &AppConfig, keyword: &str) -> Result<Vec<Track>> {
        let json = self
            .signed_pc_get(
                cfg,
                "/luna/pc/search/track",
                &[("q", keyword), ("cursor", "0"), ("count", "25")],
            )
            .await
            .context("搜索请求失败")?;

        let mut tracks = Vec::new();
        if let Some(groups) = json.get("result_groups").and_then(|v| v.as_array()) {
            for group in groups {
                if let Some(items) = group.get("data").and_then(|v| v.as_array()) {
                    for item in items {
                        if let Some(t) = extract_track(item) {
                            tracks.push(t);
                        }
                    }
                }
            }
        }
        Ok(tracks)
    }

    /// Fetches personalized radio / related roaming feed tracks (works with or without Cookie).
    pub async fn fetch_radio_tracks(&self, cfg: &AppConfig, seed_track_id: &str) -> Result<Vec<Track>> {
        let body = serde_json::json!({
            "track_id": seed_track_id,
            "media_type": "track"
        });
        let json = self
            .signed_pc_post(cfg, "/luna/pc/media/related", &body)
            .await
            .context("拉取漫游电台推荐流失败")?;

        let mut tracks = Vec::new();
        if let Some(items) = json.get("items").and_then(|v| v.as_array()) {
            for item in items {
                if let Some(t) = extract_track(item) {
                    if t.id != seed_track_id {
                        tracks.push(t);
                    }
                }
            }
        }
        Ok(tracks)
    }

    /// Likes or unlikes a track (red heart collection). Requires Cookie.
    pub async fn set_track_favorite(&self, cfg: &AppConfig, track_id: &str, like: bool) -> Result<()> {
        if !cfg.has_cookie() {
            return Err(anyhow!("收藏需要登录，请按 L 扫码或 c 导入 Cookie"));
        }
        let path = if like {
            "/luna/pc/me/collection/media"
        } else {
            "/luna/pc/me/collection/media/delete"
        };
        let body = if like {
            serde_json::json!({
                "scene": "",
                "media": [{ "id": track_id, "type": "track" }]
            })
        } else {
            serde_json::json!({
                "media": [{ "id": track_id, "type": "track" }]
            })
        };
        let json = self.signed_pc_post(cfg, path, &body).await?;
        let code = json.get("status_code").and_then(|v| v.as_i64()).unwrap_or(0);
        if code != 0 {
            let msg = json
                .pointer("/status_info/status_msg")
                .and_then(|v| v.as_str())
                .unwrap_or("操作失败");
            return Err(anyhow!("收藏操作失败 ({}): {}", code, msg));
        }
        Ok(())
    }

    /// Fetches user's own playlists (requires Cookie).
    pub async fn fetch_my_playlists(&self, cfg: &AppConfig) -> Result<Vec<Playlist>> {
        if !cfg.has_cookie() {
            return Err(anyhow!("未配置 Cookie，按 L 扫码或 c 导入后读取个人歌单"));
        }
        let json = self
            .signed_pc_get(cfg, "/luna/pc/me/playlist", &[("cursor", ""), ("count", "50")])
            .await
            .context("拉取个人歌单失败")?;

        let mut out = Vec::new();
        if let Some(list) = json.get("playlists").and_then(|v| v.as_array()) {
            for pl in list {
                let id = pl
                    .get("id")
                    .and_then(|v| v.as_str().map(String::from).or_else(|| v.as_u64().map(|n| n.to_string())))
                    .unwrap_or_default();
                if id.is_empty() {
                    continue;
                }
                let title = pl
                    .get("title")
                    .or_else(|| pl.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("未命名歌单")
                    .to_string();
                let count = pl
                    .get("count_tracks")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                out.push(Playlist { id, title, count });
            }
        }
        Ok(out)
    }

    /// Fetches tracks inside a playlist.
    pub async fn fetch_playlist_tracks(&self, cfg: &AppConfig, playlist_id: &str) -> Result<Vec<Track>> {
        let json = if cfg.has_cookie() {
            self.signed_pc_get(
                cfg,
                "/luna/pc/playlist/detail",
                &[("playlist_id", playlist_id), ("cursor", ""), ("count", "100")],
            )
            .await?
        } else {
            let mut url = Url::parse("https://api.qishui.com/luna/playlist/detail")?;
            {
                let mut pairs = url.query_pairs_mut();
                for (k, v) in Self::mobile_params(cfg) {
                    pairs.append_pair(k, &v);
                }
                pairs.append_pair("playlist_id", playlist_id);
            }
            self.http
                .get(url)
                .header("Accept", "application/json")
                .header("User-Agent", MOBILE_UA)
                .send()
                .await?
                .json()
                .await?
        };

        let mut tracks = Vec::new();
        if let Some(items) = json.get("media_resources").and_then(|v| v.as_array()) {
            for item in items {
                if let Some(t) = extract_track(item) {
                    tracks.push(t);
                }
            }
        }
        Ok(tracks)
    }

    fn passport_query(
        device_id: &str,
        install_id: &str,
        ms_token: &str,
        trace_id: &str,
        extra: &[(&str, &str)],
    ) -> Vec<(&'static str, String)> {
        let mut params: Vec<(&'static str, String)> = vec![
            ("account_sdk_source", "web".into()),
            ("account_sdk_source_info", "00".into()),
            ("aid", "386088".into()),
            ("biz_trace_id", trace_id.into()),
            ("device_id", device_id.into()),
            ("device_platform", "PC".into()),
            ("did", device_id.into()),
            ("iid", install_id.into()),
            ("install_id", install_id.into()),
            ("is_from_iesaccountsaas", "1".into()),
            ("is_from_ttaccountsdk", "1".into()),
            ("is_new_login", "1".into()),
            ("language", "zh".into()),
            ("msToken", ms_token.into()),
            ("p_bd", "1.0.0.41".into()),
            ("p_js_t", "pro".into()),
            ("p_js_v", "2.4.13".into()),
            ("p_ver", "1.0.29".into()),
            ("p_zt", "3.3.5".into()),
            ("passport_jssdk_type", "normal".into()),
            ("passport_jssdk_version", "2.4.13".into()),
            ("request_host", "app%3A%2F%2Fresources".into()),
            ("version_code", "3.5.2".into()),
        ];
        for (k, v) in extra {
            // Avoid duplicate keys
            if let Some(existing) = params.iter_mut().find(|(ek, _)| ek == k) {
                existing.1 = (*v).to_string();
            } else {
                // Only known static keys are passed in extra
                match *k {
                    "next" => params.push(("next", (*v).to_string())),
                    "need_logo" => params.push(("need_logo", (*v).to_string())),
                    "need_short_url" => params.push(("need_short_url", (*v).to_string())),
                    _ => {}
                }
            }
        }
        params.sort_by(|a, b| a.0.cmp(b.0));
        params
    }

    /// Starts a QR login session matching SodaMusic PC passport protocol (avoids err=1049).
    pub async fn start_qr_login(&self, cfg: &AppConfig) -> Result<QrSession> {
        let device_id = cfg.device_id.clone();
        let install_id = device_id
            .parse::<u64>()
            .map(|n| (n.saturating_add(7)).to_string())
            .unwrap_or_else(|_| device_id.clone());
        let ms_token = random_ms_token();
        let portrait_id = format!("{}.login", random_hex(16));
        let trace_id = random_hex(4);

        let mut url = Url::parse("https://api.qishui.com/passport/web/get_qrcode/")?;
        {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in Self::passport_query(
                &device_id,
                &install_id,
                &ms_token,
                &trace_id,
                &[
                    ("next", "https://api.qishui.com"),
                    ("need_logo", "false"),
                    ("need_short_url", "false"),
                ],
            ) {
                pairs.append_pair(k, &v);
            }
        }

        let resp = self
            .http
            .get(url)
            .header("User-Agent", PASSPORT_UA)
            .header("Accept", "application/json, text/javascript")
            .header("x-tt-passport-verify-portrait", &portrait_id)
            .header("x-tt-passport-trace-id", &trace_id)
            .send()
            .await
            .context("请求登录二维码失败")?;

        let cookie_header = collect_set_cookies(resp.headers());
        let json: Value = resp.json().await.context("解析二维码响应失败")?;
        let data = json.get("data").unwrap_or(&json);
        let err_code = data.get("error_code").and_then(|v| v.as_i64()).unwrap_or(0);
        if err_code != 0 {
            let desc = data
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("获取二维码失败");
            return Err(anyhow!("二维码接口报错 ({}): {}", err_code, desc));
        }

        let token = data
            .get("token")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("响应缺少 token"))?
            .to_string();

        let is_frontier = data
            .get("is_frontier")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let qr_url = data
            .get("qrcode_index_url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| {
                format!(
                    "https://bff-pc.qishui.com/light/invoke/scan_login?token={}&os=Windows&computer_name=SodaTUI",
                    token
                )
            });

        Ok(QrSession {
            token,
            qr_url,
            is_frontier,
            device_id,
            install_id,
            ms_token,
            portrait_id,
            cookie_header,
        })
    }

    /// Polls QR login status once with full PC passport headers + x-ss-stub.
    pub async fn poll_qr_login(
        &self,
        session: &QrSession,
        resend: bool,
        sms_code_key: Option<&str>,
    ) -> Result<QrPollState> {
        let trace_id = random_hex(4);
        let mut url = Url::parse("https://api.qishui.com/passport/web/check_qrconnect/")?;
        {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in Self::passport_query(
                &session.device_id,
                &session.install_id,
                &session.ms_token,
                &trace_id,
                &[],
            ) {
                pairs.append_pair(k, &v);
            }
        }

        let is_frontier_str = if session.is_frontier { "true" } else { "false" };
        let body = {
            let mut form_ser = url::form_urlencoded::Serializer::new(String::new());
            form_ser.append_pair("is_frontier", is_frontier_str);
            form_ser.append_pair("is_new_login", "1");
            if resend {
                form_ser.append_pair("is_resend", "true");
            }
            form_ser.append_pair("need_logo", "false");
            form_ser.append_pair("need_short_url", "false");
            form_ser.append_pair("next", "https://api.qishui.com");
            if let Some(key) = sms_code_key {
                if !key.is_empty() {
                    form_ser.append_pair("sms_code_key", key);
                }
            }
            form_ser.append_pair("token", &session.token);
            form_ser.finish()
        };

        let mut hasher = Md5::new();
        hasher.update(body.as_bytes());
        let stub = hex::encode_upper(hasher.finalize());

        let mut req = self
            .http
            .post(url)
            .header("User-Agent", PASSPORT_UA)
            .header("Accept", "application/json, text/javascript")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("x-ss-stub", &stub)
            .header("x-tt-passport-verify-portrait", &session.portrait_id)
            .header("x-tt-passport-trace-id", &trace_id)
            .body(body);

        if !session.cookie_header.is_empty() {
            req = req.header("Cookie", &session.cookie_header);
        }

        let resp = req.send().await.context("轮询扫码状态失败")?;
        let mut merged = merge_cookies(&session.cookie_header, &collect_set_cookies(resp.headers()));
        let json: Value = resp.json().await.context("解析扫码状态失败")?;
        let data = json.get("data").unwrap_or(&json);
        let err_code = data.get("error_code").and_then(|v| v.as_i64()).unwrap_or(0);
        if err_code == 2046 {
            let verify_url = data
                .get("verify_url")
                .or_else(|| data.get("url"))
                .or_else(|| data.get("desc_url"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let sms_key = data
                .pointer("/biz_params/sms_code_key")
                .and_then(|v| v.as_str())
                .map(String::from);
            let desc = data
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("需要二次安全验证")
                .to_string();
            return Ok(QrPollState::NeedVerify {
                url: verify_url,
                decision: data.clone(),
                sms_code_key: sms_key,
                desc,
            });
        }

        let status = data
            .get("status")
            .and_then(|v| {
                v.as_str()
                    .map(String::from)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .unwrap_or_default();

        let redirect_url = data
            .get("redirect_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();

        match status.as_str() {
            "1" | "new" => Ok(QrPollState::Waiting),
            "2" | "scanned" => Ok(QrPollState::Scanned),
            "3" | "confirmed" | "success" => {
                if !redirect_url.is_empty() && !merged.contains("sessionid") {
                    if let Ok(r_resp) = self
                        .http
                        .get(&redirect_url)
                        .header("User-Agent", PASSPORT_UA)
                        .header("Cookie", &merged)
                        .send()
                        .await
                    {
                        merged = merge_cookies(&merged, &collect_set_cookies(r_resp.headers()));
                    }
                }
                if merged.contains("sessionid") || merged.contains("sid_tt") || merged.contains("sid_guard") {
                    Ok(QrPollState::Confirmed(merged))
                } else {
                    Ok(QrPollState::Failed(
                        "手机已确认，但未收到 sessionid Cookie".into(),
                    ))
                }
            }
            "4" | "refused" | "cancelled" | "canceled" | "rejected" => {
                Ok(QrPollState::Failed("手机端已取消登录".into()))
            }
            "5" | "expired" | "expire" | "timeout" => Ok(QrPollState::Expired),
            other => {
                let desc = data
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                Ok(QrPollState::Failed(format!(
                    "扫码状态异常: status='{}' err={} {}",
                    other, err_code, desc
                )))
            }
        }
    }

    /// Launches local temporary verification host page in the user's browser for 2046 verification.
    pub async fn run_browser_verification(
        session: &QrSession,
        decision: &Value,
    ) -> Result<(bool, String, String)> {
        use std::process::Stdio;
        use tokio::io::AsyncWriteExt;
        use tokio::process::Command;

        let script = AppConfig::resolve_verify_host_script();
        if !script.exists() {
            return Err(anyhow!("找不到验证托管脚本: {}", script.display()));
        }

        let payload = serde_json::json!({
            "decision": decision,
            "device_id": session.device_id,
            "install_id": session.install_id,
            "portrait_id": session.portrait_id,
            "cookie_header": session.cookie_header,
        })
        .to_string();

        let mut child = Command::new("node")
            .arg(&script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("启动本地验证页面失败")?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(payload.as_bytes()).await?;
            stdin.shutdown().await?;
        }

        let output = child.wait_with_output().await?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(anyhow!("本地验证服务异常: {}", err.trim()));
        }

        let v: Value = serde_json::from_slice(&output.stdout).context("解析验证结果失败")?;
        let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
        let cookie = v
            .get("cookie")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let reason = v
            .get("reason")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        Ok((ok, cookie, reason))
    }

    /// Resolves a track's stream URL, AES key, and synced lyrics WITHOUT downloading the full audio file.
    /// Playback streams on demand via HTTP Range chunks (~0.3-0.5s to first sound, ~2 MB RAM).
    pub async fn fetch_track_stream(&self, cfg: &AppConfig, track: &Track) -> Result<StreamSpec> {
        let track_json = if cfg.has_cookie() {
            let body = serde_json::json!({
                "track_id": track.id,
                "media_type": "track",
                "queue_type": "favorite_track_playlist",
                "scene_name": "library"
            });
            match self.signed_pc_post(cfg, "/luna/pc/track_v2", &body).await {
                Ok(v) if v.get("track_player").is_some() => v,
                _ => self.fetch_h5_seo_track(&track.id).await?,
            }
        } else {
            self.fetch_h5_seo_track(&track.id).await?
        };

        let lyrics = track_json
            .pointer("/lyric/content")
            .and_then(|v| v.as_str())
            .map(parse_lyrics)
            .unwrap_or_default();

        let url_player_info = track_json
            .pointer("/track_player/url_player_info")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("接口未返回 url_player_info（可能 Cookie 失效或版权受限）"))?;

        let vod_json: Value = self
            .http
            .get(url_player_info)
            .send()
            .await
            .context("请求 VOD PlayInfo 失败")?
            .json()
            .await
            .context("解析 VOD PlayInfo 失败")?;

        let play_list = vod_json
            .pointer("/Result/Data/PlayInfoList")
            .and_then(|v| v.as_array())
            .filter(|a| !a.is_empty())
            .ok_or_else(|| anyhow!("VOD PlayInfoList 为空"))?;

        let best = play_list
            .iter()
            .max_by_key(|item| item.get("Bitrate").and_then(|v| v.as_u64()).unwrap_or(0))
            .unwrap();

        let play_url = best
            .get("MainPlayUrl")
            .and_then(|v| v.as_str())
            .or_else(|| best.get("BackupPlayUrl").and_then(|v| v.as_str()))
            .ok_or_else(|| anyhow!("未找到音频直链 MainPlayUrl"))?
            .to_string();
        let backup_url = best
            .get("BackupPlayUrl")
            .and_then(|v| v.as_str())
            .map(String::from);

        let bitrate_kbps = best.get("Bitrate").and_then(|v| v.as_u64()).unwrap_or(0) / 1000;
        let format = best.get("Format").and_then(|v| v.as_str()).unwrap_or("m4a");
        let stream_dur = best.get("Duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let enc_method = best
            .get("EncryptionMethod")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let play_auth = best.get("PlayAuth").and_then(|v| v.as_str()).unwrap_or("");

        let aes_key = if enc_method.eq_ignore_ascii_case("cenc-aes-ctr") && !play_auth.is_empty() {
            Some(decrypt_spade_a(play_auth)?)
        } else {
            None
        };

        let is_flac = format.eq_ignore_ascii_case("flac") || bitrate_kbps >= 600;
        let (fmt_tag, file_ext) = if is_flac {
            ("FLAC", "flac".to_string())
        } else {
            ("M4A", "m4a".to_string())
        };

        let full_secs = (track.duration_ms as f64) / 1000.0;
        let is_preview = full_secs > 10.0 && stream_dur > 0.0 && (stream_dur + 5.0 < full_secs);
        let quality_label = if is_preview {
            format!("试听 {}kbps {}", bitrate_kbps, fmt_tag)
        } else {
            format!("完整版 {}kbps {}", bitrate_kbps, fmt_tag)
        };

        Ok(StreamSpec {
            primary_url: play_url,
            backup_url,
            aes_key,
            file_ext,
            quality_label,
            duration_secs: if stream_dur > 0.0 { stream_dur } else { full_secs },
            lyrics,
        })
    }

    /// Downloads and decrypts the full audio file on demand (only called when user presses `d`).
    pub async fn download_full_audio(&self, spec: &StreamSpec) -> Result<(Vec<u8>, String)> {
        let raw_bytes = match self.download_bytes(&spec.primary_url).await {
            Ok(b) => b,
            Err(first_err) => {
                if let Some(bk) = spec.backup_url.as_deref().filter(|u| *u != spec.primary_url) {
                    self.download_bytes(bk)
                        .await
                        .with_context(|| format!("主链({})与备链均下载失败", first_err))?
                } else {
                    return Err(first_err).context("下载音频流失败");
                }
            }
        };

        if let Some(ref key) = spec.aes_key {
            let (decrypted, dec_fmt) = decrypt_cenc_mp4(&raw_bytes, key)?;
            let ext = match dec_fmt {
                crate::decrypt::DecryptedFormat::Flac => "flac".to_string(),
                crate::decrypt::DecryptedFormat::M4a => "m4a".to_string(),
            };
            Ok((decrypted, ext))
        } else {
            Ok((raw_bytes, spec.file_ext.clone()))
        }
    }

    async fn download_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let resp = self.http.get(url).send().await?.error_for_status()?;
        Ok(resp.bytes().await?.to_vec())
    }

    async fn fetch_h5_seo_track(&self, track_id: &str) -> Result<Value> {
        let mut url = Url::parse("https://beta-luna.douyin.com/luna/h5/seo_track")?;
        url.query_pairs_mut().append_pair("track_id", track_id);

        let json: Value = self
            .http
            .get(url)
            .header("User-Agent", PASSPORT_UA)
            .send()
            .await?
            .json()
            .await
            .context("解析 H5 seo_track 失败")?;
        Ok(json)
    }
}

fn random_hex(bytes: usize) -> String {
    let mut rng = rand::thread_rng();
    let mut buf = vec![0u8; bytes];
    rng.fill(&mut buf[..]);
    hex::encode(buf)
}

fn random_ms_token() -> String {
    use base64::Engine;
    let mut rng = rand::thread_rng();
    let mut buf = [0u8; 87];
    rng.fill(&mut buf[..]);
    base64::engine::general_purpose::URL_SAFE.encode(buf)
}

fn build_header_map(base: &BTreeMap<String, String>, extra: &BTreeMap<String, String>) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (k, v) in base.iter().chain(extra.iter()) {
        if let (Ok(hn), Ok(hv)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            map.insert(hn, hv);
        }
    }
    map
}

fn collect_set_cookies(headers: &HeaderMap) -> String {
    let mut pairs = Vec::new();
    for val in headers.get_all(SET_COOKIE) {
        if let Ok(s) = val.to_str() {
            if let Some(first) = s.split(';').next() {
                let trimmed = first.trim();
                if !trimmed.is_empty() && trimmed.contains('=') {
                    pairs.push(trimmed.to_string());
                }
            }
        }
    }
    pairs.join("; ")
}

fn merge_cookies(a: &str, b: &str) -> String {
    let mut map = BTreeMap::new();
    for src in [a, b] {
        for part in src.split(';') {
            if let Some((k, v)) = part.trim().split_once('=') {
                if !k.trim().is_empty() {
                    map.insert(k.trim().to_string(), v.trim().to_string());
                }
            }
        }
    }
    map.into_iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join("; ")
}

fn extract_track(item: &Value) -> Option<Track> {
    let t = item
        .pointer("/entity/track_wrapper/track")
        .or_else(|| item.pointer("/entity/track"))
        .or_else(|| item.pointer("/track"))
        .or_else(|| if item.get("name").is_some() { Some(item) } else { None })?;

    let id = t
        .get("id")
        .and_then(|v| v.as_str().map(String::from).or_else(|| v.as_u64().map(|n| n.to_string())))?;
    let name = t.get("name").and_then(|v| v.as_str())?.to_string();
    let artist = t
        .get("artists")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
                .collect::<Vec<_>>()
                .join(" / ")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "未知歌手".to_string());
    let album = t
        .pointer("/album/name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let duration_ms = t.get("duration").and_then(|v| v.as_u64()).unwrap_or(0);
    let is_vip = t
        .pointer("/label_info/only_vip_playable")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let is_liked = t
        .pointer("/state/is_collected")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    Some(Track {
        id,
        name,
        artist,
        album,
        duration_ms,
        is_vip,
        is_liked,
    })
}
