use crate::config::AppConfig;
use crate::decrypt::{decrypt_cenc_mp4, decrypt_spade_a};
use crate::lyrics::{parse_lyrics, LyricLine};
use crate::signer::sign_pc_request;
use anyhow::{anyhow, Context, Result};
use md5::{Digest, Md5};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, SET_COOKIE};
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

const MOBILE_UA: &str = "com.luna.music/8986 (Linux; U; Android 14; zh_CN; Pixel 8; build/TQ3A; tt-ok/3.12.0.2)";
const PC_UA: &str = "LunaPC/3.9.0(30090000)";
const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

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
pub struct PlayableAudio {
    pub bytes: Vec<u8>,
    pub file_ext: String,
    pub quality_label: String,
    pub duration_secs: f64,
    #[allow(dead_code)]
    pub is_preview: bool,
    pub lyrics: Vec<LyricLine>,
}

#[derive(Debug, Clone)]
pub struct QrSession {
    pub token: String,
    pub qr_url: String,
    pub cookie_header: String,
}

#[derive(Debug, Clone)]
pub enum QrPollState {
    Waiting,
    Scanned,
    Confirmed(String),
    NeedVerify(String),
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
            .timeout(std::time::Duration::from_secs(20))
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

    /// Starts a QR login session via Douyin/SodaMusic passport endpoint.
    pub async fn start_qr_login(&self) -> Result<QrSession> {
        let url = "https://api.qishui.com/passport/web/get_qrcode/?passport_jssdk_version=2.4.13&passport_jssdk_type=normal&is_from_ttaccountsdk=1&aid=386088&next=https://api.qishui.com&need_logo=false&need_short_url=false&is_new_login=1";
        let resp = self
            .http
            .get(url)
            .header("User-Agent", WEB_UA)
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
            cookie_header,
        })
    }

    /// Polls QR login status once.
    pub async fn poll_qr_login(&self, session: &QrSession) -> Result<QrPollState> {
        let url = "https://api.qishui.com/passport/web/check_qrconnect/?passport_jssdk_version=2.4.13&passport_jssdk_type=normal&is_from_ttaccountsdk=1&aid=386088&iid=27960026095955";
        let mut req = self
            .http
            .post(url)
            .header("User-Agent", WEB_UA)
            .form(&[
                ("need_logo", "false"),
                ("need_short_url", "false"),
                ("is_frontier", "true"),
                ("token", session.token.as_str()),
                ("is_new_login", "1"),
                ("next", "https://api.qishui.com"),
            ]);

        if !session.cookie_header.is_empty() {
            req = req.header("Cookie", &session.cookie_header);
        }

        let resp = req.send().await.context("轮询扫码状态失败")?;
        let mut merged = merge_cookies(&session.cookie_header, &collect_set_cookies(resp.headers()));
        let json: Value = resp.json().await.context("解析扫码状态失败")?;
        let data = json.get("data").unwrap_or(&json);
        let err_code = data.get("error_code").and_then(|v| v.as_i64()).unwrap_or(0);
        if err_code == 2046 {
            return Ok(QrPollState::NeedVerify(
                "触发风控二次验证(2046)，请改用按 c 粘贴浏览器 Cookie".into(),
            ));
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
            "3" | "confirmed" => {
                // If ByteDance passport returns a redirect_url, follow it to harvest final session cookies
                if !redirect_url.is_empty() && !merged.contains("sessionid") {
                    if let Ok(r_resp) = self
                        .http
                        .get(&redirect_url)
                        .header("User-Agent", WEB_UA)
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
                        "手机已确认，但响应未下发 sessionid（可能需浏览器环境完成跳转），请按 c 粘贴 Cookie".into(),
                    ))
                }
            }
            "4" | "refused" | "cancelled" => Ok(QrPollState::Failed("手机端已取消登录".into())),
            "5" | "expired" => Ok(QrPollState::Expired),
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

    /// Fetches playable audio bytes + synced lyrics for a track.
    pub async fn fetch_track_audio(&self, cfg: &AppConfig, track: &Track) -> Result<PlayableAudio> {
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
            .ok_or_else(|| anyhow!("未找到音频直链 MainPlayUrl"))?;

        let bitrate_kbps = best.get("Bitrate").and_then(|v| v.as_u64()).unwrap_or(0) / 1000;
        let format = best.get("Format").and_then(|v| v.as_str()).unwrap_or("m4a");
        let stream_dur = best.get("Duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let enc_method = best
            .get("EncryptionMethod")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let play_auth = best.get("PlayAuth").and_then(|v| v.as_str()).unwrap_or("");

        let raw_bytes = self
            .http
            .get(play_url)
            .send()
            .await
            .context("下载音频流失败")?
            .bytes()
            .await?
            .to_vec();

        let (final_bytes, fmt_tag, file_ext) =
            if enc_method.eq_ignore_ascii_case("cenc-aes-ctr") && !play_auth.is_empty() {
                let key = decrypt_spade_a(play_auth)?;
                let (decrypted, dec_fmt) = decrypt_cenc_mp4(&raw_bytes, &key)?;
                match dec_fmt {
                    crate::decrypt::DecryptedFormat::Flac => (decrypted, "FLAC", "flac".to_string()),
                    crate::decrypt::DecryptedFormat::M4a => (decrypted, "M4A", "m4a".to_string()),
                }
            } else if format.eq_ignore_ascii_case("flac") {
                (raw_bytes, "FLAC", "flac".to_string())
            } else {
                (raw_bytes, "M4A", "m4a".to_string())
            };

        let full_secs = (track.duration_ms as f64) / 1000.0;
        let is_preview = full_secs > 10.0 && stream_dur > 0.0 && (stream_dur + 5.0 < full_secs);
        let quality_label = if is_preview {
            format!("试听 {}kbps {}", bitrate_kbps, fmt_tag)
        } else {
            format!("完整版 {}kbps {}", bitrate_kbps, fmt_tag)
        };

        Ok(PlayableAudio {
            bytes: final_bytes,
            file_ext,
            quality_label,
            duration_secs: if stream_dur > 0.0 { stream_dur } else { full_secs },
            is_preview,
            lyrics,
        })
    }

    async fn fetch_h5_seo_track(&self, track_id: &str) -> Result<Value> {
        let mut url = Url::parse("https://beta-luna.douyin.com/luna/h5/seo_track")?;
        url.query_pairs_mut().append_pair("track_id", track_id);

        let json: Value = self
            .http
            .get(url)
            .header("User-Agent", WEB_UA)
            .send()
            .await?
            .json()
            .await
            .context("解析 H5 seo_track 失败")?;
        Ok(json)
    }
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
