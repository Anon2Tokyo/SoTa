mod api;
mod config;
mod decrypt;
mod lyrics;
mod mem;
mod player;
mod signer;
mod stream;
mod ui;

use anyhow::Result;
use api::{Playlist, QrPollState, QrSession, SodaClient, StreamSpec, Track, UserProfile};
use config::AppConfig;
use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen,
};
use lyrics::LyricLine;
use player::AudioPlayer;
use rand::Rng;
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use ui::{AppView, InputMode, LeftTab, PlayMode};

const DEFAULT_RADIO_SEED_ID: &str = "6934588485374314497";

enum BgMsg {
    ProfileResult(Result<UserProfile, String>),
    SearchResult(Result<Vec<Track>, String>),
    RadioResult(bool, Result<Vec<Track>, String>), // (append, tracks)
    PlaylistsResult(Result<Vec<Playlist>, String>),
    PlaylistTracksResult(String, Result<Vec<Track>, String>),
    AudioReady(Track, Result<StreamSpec, String>),
    DownloadDone(Result<PathBuf, String>),
    FavoriteResult(String, bool, Result<(), String>),
    QrStarted(Result<QrSession, String>),
    QrPolled(Result<QrPollState, String>),
    VerifyHostDone(Result<(bool, String, String), String>),
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut cfg = AppConfig::load_or_init()?;
    let client = SodaClient::new()?;

    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|s| s.as_str()) == Some("--smoke-test") {
        let query = args.get(2).map(|s| s.as_str()).unwrap_or("One Last Kiss");
        println!("[smoke-test] Searching: {}", query);
        let tracks = client.search_tracks(&cfg, query).await?;
        println!("[smoke-test] Found {} tracks:", tracks.len());
        for (i, t) in tracks.iter().take(5).enumerate() {
            println!("  {}. {} - {} (id={}, vip={})", i + 1, t.name, t.artist, t.id, t.is_vip);
        }
        if let Some(first) = tracks.first() {
            println!("[smoke-test] Fetching radio feed seeded by: {}", first.name);
            let radio = client.fetch_radio_tracks(&cfg, &first.id).await?;
            println!("[smoke-test] Radio returned {} recommended tracks", radio.len());
            println!("[smoke-test] Streaming first chunk for: {}", first.name);
            let t0 = Instant::now();
            let spec = client.fetch_track_stream(&cfg, first).await?;
            let rt_handle = tokio::runtime::Handle::current();
            let (ch, sr, samples) = tokio::task::spawn_blocking({
                let s = spec.clone();
                move || player::verify_stream(rt_handle, &s)
            })
            .await??;
            let (ws_mb, priv_mb) = mem::current_memory_mb();
            println!(
                "[smoke-test] STREAM OK in {:.2}s! {} (.{}) | {:.1}s | {} lyric lines | {}ch @ {}Hz ({} samples) | RAM {:.1}/{:.1} MB",
                t0.elapsed().as_secs_f64(),
                spec.quality_label,
                spec.file_ext,
                spec.duration_secs,
                spec.lyrics.len(),
                ch,
                sr,
                samples,
                ws_mb,
                priv_mb
            );
        }
        println!("[smoke-test] Testing QR login endpoint...");
        let qr = client.start_qr_login(&cfg).await?;
        let poll = client.poll_qr_login(&qr, false, None).await?;
        println!("[smoke-test] QR OK! token_len={} poll={:?}", qr.token.len(), poll);
        return Ok(());
    }

    let player = AudioPlayer::spawn(tokio::runtime::Handle::current(), cfg.volume);

    // Ensure terminal is always restored even on unexpected panic
    let orig_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let mut out = io::stdout();
        let _ = execute!(out, LeaveAlternateScreen, Show);
        orig_hook(info);
    }));

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, Clear(ClearType::All), Hide)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let res = run_app(&mut terminal, &mut cfg, client, player).await;

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), Clear(ClearType::All), LeaveAlternateScreen, Show)?;
    terminal.show_cursor()?;

    res
}

async fn run_app(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    cfg: &mut AppConfig,
    client: SodaClient,
    player: AudioPlayer,
) -> Result<()> {
    let (bg_tx, mut bg_rx) = mpsc::unbounded_channel::<BgMsg>();

    let mut mode = InputMode::Normal;
    let mut tab = LeftTab::Tracks;
    let mut play_mode = PlayMode::Order;
    let mut radio_active = false;
    let mut profile: Option<UserProfile> = None;

    let mut search_input = String::new();
    let mut cookie_input = String::new();
    let mut qr_session: Option<QrSession> = None;
    let mut qr_verify_url: Option<String> = None;
    let mut qr_sms_key: Option<String> = None;
    let mut qr_status = String::new();
    let mut last_qr_poll = Instant::now();

    let mut tracks: Vec<Track> = Vec::new();
    let mut track_selected: usize = 0;
    let mut playlists: Vec<Playlist> = Vec::new();
    let mut playlist_selected: usize = 0;

    let mut now_playing: Option<Track> = None;
    let mut now_playing_index: Option<usize> = None;
    let mut current_stream: Option<StreamSpec> = None;
    let mut quality_label = String::new();
    let mut lyrics: Vec<LyricLine> = Vec::new();

    let mut status_msg = if cfg.has_cookie() {
        "就绪：按 / 搜索，f 漫游电台，Tab 个人歌单".to_string()
    } else {
        "就绪（试听模式）：按 / 搜索，f 漫游电台，L 扫码登录".to_string()
    };

    if cfg.has_cookie() {
        spawn_load_account(&client, cfg, &bg_tx);
    }

    let mut auto_advanced = false;
    let mut ram_mb = mem::current_memory_mb();
    let mut last_ram_sample = Instant::now();

    loop {
        if last_ram_sample.elapsed() >= Duration::from_millis(1500) {
            ram_mb = mem::current_memory_mb();
            last_ram_sample = Instant::now();
        }
        while let Ok(msg) = bg_rx.try_recv() {
            match msg {
                BgMsg::ProfileResult(Ok(p)) => {
                    profile = Some(p);
                }
                BgMsg::ProfileResult(Err(e)) => {
                    status_msg = e;
                }
                BgMsg::SearchResult(Ok(list)) => {
                    status_msg = format!("找到 {} 首歌曲", list.len());
                    tracks = list;
                    track_selected = 0;
                    radio_active = false;
                    tab = LeftTab::Tracks;
                }
                BgMsg::SearchResult(Err(e)) => {
                    status_msg = format!("搜索失败: {}", e);
                }
                BgMsg::RadioResult(append, Ok(list)) => {
                    if append {
                        let before = tracks.len();
                        for t in list {
                            if !tracks.iter().any(|x| x.id == t.id) {
                                tracks.push(t);
                            }
                        }
                        status_msg = format!("漫游电台已续杯 +{} 首", tracks.len() - before);
                    } else {
                        status_msg = format!("漫游电台已加载 {} 首推荐曲目", list.len());
                        tracks = list;
                        track_selected = 0;
                        radio_active = true;
                        tab = LeftTab::Tracks;
                        if let Some(first) = tracks.first().cloned() {
                            now_playing_index = Some(0);
                            spawn_play(&client, cfg, &bg_tx, first, &mut status_msg);
                        }
                    }
                }
                BgMsg::RadioResult(_, Err(e)) => {
                    status_msg = format!("漫游电台加载失败: {}", e);
                }
                BgMsg::PlaylistsResult(Ok(list)) => {
                    status_msg = format!("已加载 {} 个个人歌单", list.len());
                    playlists = list;
                    playlist_selected = 0;
                }
                BgMsg::PlaylistsResult(Err(e)) => {
                    status_msg = format!("加载歌单失败: {}", e);
                }
                BgMsg::PlaylistTracksResult(title, Ok(list)) => {
                    status_msg = format!("歌单「{}」共 {} 首", title, list.len());
                    tracks = list;
                    track_selected = 0;
                    radio_active = false;
                    tab = LeftTab::Tracks;
                }
                BgMsg::PlaylistTracksResult(_, Err(e)) => {
                    status_msg = format!("加载歌单曲目失败: {}", e);
                }
                BgMsg::AudioReady(track, Ok(spec)) => {
                    quality_label = spec.quality_label.clone();
                    lyrics = spec.lyrics.clone();
                    now_playing = Some(track.clone());
                    auto_advanced = false;
                    current_stream = Some(spec.clone());
                    match player.play_stream(spec) {
                        Ok(()) => {
                            status_msg = format!("流式播放: {} [{}]", track.name, quality_label);
                        }
                        Err(e) => {
                            status_msg = format!("播放失败: {}", e);
                        }
                    }
                }
                BgMsg::AudioReady(track, Err(e)) => {
                    status_msg = format!("「{}」取流失败: {}", track.name, e);
                }
                BgMsg::DownloadDone(Ok(path)) => {
                    status_msg = format!("已下载保存: {}", path.display());
                }
                BgMsg::DownloadDone(Err(e)) => {
                    status_msg = format!("下载失败: {}", e);
                }
                BgMsg::FavoriteResult(track_id, liked, Ok(())) => {
                    for t in &mut tracks {
                        if t.id == track_id {
                            t.is_liked = liked;
                        }
                    }
                    if let Some(ref mut np) = now_playing {
                        if np.id == track_id {
                            np.is_liked = liked;
                        }
                    }
                    status_msg = if liked {
                        "♥ 已添加到红心收藏".to_string()
                    } else {
                        "♡ 已取消红心收藏".to_string()
                    };
                }
                BgMsg::FavoriteResult(_, _, Err(e)) => {
                    status_msg = e;
                }
                BgMsg::QrStarted(Ok(sess)) => {
                    qr_session = Some(sess);
                    qr_verify_url = None;
                    qr_sms_key = None;
                    qr_status = "等待扫码中...".to_string();
                    last_qr_poll = Instant::now();
                }
                BgMsg::QrStarted(Err(e)) => {
                    qr_status = format!("获取二维码失败: {}", e);
                }
                BgMsg::QrPolled(Ok(QrPollState::Waiting)) => {
                    qr_status = "等待扫码中...".to_string();
                }
                BgMsg::QrPolled(Ok(QrPollState::Scanned)) => {
                    qr_status = "已扫码，请在手机上点击确认登录！".to_string();
                }
                BgMsg::QrPolled(Ok(QrPollState::Confirmed(cookie))) => {
                    cfg.cookie = cookie;
                    let _ = cfg.save();
                    qr_session = None;
                    qr_verify_url = None;
                    qr_sms_key = None;
                    mode = InputMode::Normal;
                    status_msg = "扫码登录成功！正在加载账号信息与歌单...".to_string();
                    spawn_load_account(&client, cfg, &bg_tx);
                }
                BgMsg::QrPolled(Ok(QrPollState::NeedVerify {
                    url,
                    decision,
                    sms_code_key,
                    desc,
                })) => {
                    qr_sms_key = sms_code_key;
                    if !url.is_empty() {
                        qr_verify_url = Some("已在浏览器打开本地安全验证页（完成后将自动登录）".into());
                        qr_status = format!("需要二次验证(2046): {} — 请在浏览器弹窗完成验证", desc);
                        if let Some(sess) = qr_session.clone() {
                            let tx = bg_tx.clone();
                            tokio::spawn(async move {
                                let r = SodaClient::run_browser_verification(&sess, &decision)
                                    .await
                                    .map_err(|e| e.to_string());
                                let _ = tx.send(BgMsg::VerifyHostDone(r));
                            });
                        }
                    } else {
                        qr_verify_url = None;
                        qr_session = None;
                        qr_status = format!("触发2046但接口未返回验证链接({})，请按 c 粘贴 Cookie", desc);
                    }
                }
                BgMsg::VerifyHostDone(Ok((true, updated_cookie, _))) => {
                    qr_status = "浏览器验证通过！正在自动获取登录 Cookie...".to_string();
                    if let Some(ref mut sess) = qr_session {
                        if !updated_cookie.is_empty() {
                            sess.cookie_header = updated_cookie;
                        }
                        let c = client.clone();
                        let s = sess.clone();
                        let key = qr_sms_key.clone();
                        let tx = bg_tx.clone();
                        tokio::spawn(async move {
                            let r = c
                                .poll_qr_login(&s, true, key.as_deref())
                                .await
                                .map_err(|e| e.to_string());
                            let _ = tx.send(BgMsg::QrPolled(r));
                        });
                    }
                }
                BgMsg::VerifyHostDone(Ok((false, _, reason))) => {
                    qr_verify_url = None;
                    qr_session = None;
                    qr_status = format!("安全验证未完成({})，按 r 刷新二维码重试", reason);
                }
                BgMsg::VerifyHostDone(Err(e)) => {
                    qr_verify_url = None;
                    qr_session = None;
                    qr_status = format!("验证页启动失败: {}", e);
                }
                BgMsg::QrPolled(Ok(QrPollState::Expired)) => {
                    qr_session = None;
                    qr_status = "二维码已过期，按 r 刷新".to_string();
                }
                BgMsg::QrPolled(Ok(QrPollState::Failed(msg))) => {
                    qr_session = None;
                    qr_status = msg;
                }
                BgMsg::QrPolled(Err(e)) => {
                    qr_status = format!("轮询异常: {}", e);
                }
            }
        }

        // Poll QR login every 2 seconds while QR modal is open (pause polling during 2046 verification)
        if mode == InputMode::QrModal && qr_verify_url.is_none() {
            if let Some(ref sess) = qr_session {
                if last_qr_poll.elapsed() >= Duration::from_secs(2) {
                    last_qr_poll = Instant::now();
                    let c = client.clone();
                    let s = sess.clone();
                    let tx = bg_tx.clone();
                    tokio::spawn(async move {
                        let r = c.poll_qr_login(&s, false, None).await.map_err(|e| e.to_string());
                        let _ = tx.send(BgMsg::QrPolled(r));
                    });
                }
            }
        }

        let snap = player.snapshot();
        if let Some(ref err) = snap.last_error {
            status_msg = err.clone();
        }

        // Handle end-of-track auto-advance according to PlayMode & Radio auto-refill
        if snap.finished && !auto_advanced && !tracks.is_empty() {
            auto_advanced = true;
            if let Some(idx) = now_playing_index {
                let next_idx = match play_mode {
                    PlayMode::RepeatOne => idx,
                    PlayMode::Shuffle => {
                        if tracks.len() > 1 {
                            let mut rng = rand::thread_rng();
                            let mut pick = rng.gen_range(0..tracks.len());
                            if pick == idx {
                                pick = (idx + 1) % tracks.len();
                            }
                            pick
                        } else {
                            idx
                        }
                    }
                    PlayMode::Order => (idx + 1) % tracks.len(),
                };
                now_playing_index = Some(next_idx);
                track_selected = next_idx;
                let next_track = tracks[next_idx].clone();
                spawn_play(&client, cfg, &bg_tx, next_track.clone(), &mut status_msg);

                // In radio mode, auto-refill when within 2 tracks of the end
                if radio_active && next_idx + 2 >= tracks.len() {
                    let c = client.clone();
                    let cfg_clone = cfg.clone();
                    let tx = bg_tx.clone();
                    let seed = next_track.id;
                    tokio::spawn(async move {
                        let r = c.fetch_radio_tracks(&cfg_clone, &seed).await.map_err(|e| e.to_string());
                        let _ = tx.send(BgMsg::RadioResult(true, r));
                    });
                }
            }
        }

        // Render UI
        terminal.draw(|f| {
            let view = AppView {
                has_cookie: cfg.has_cookie(),
                profile: profile.as_ref(),
                mode,
                tab,
                play_mode,
                radio_active,
                search_input: &search_input,
                cookie_input: &cookie_input,
                qr_url: qr_session.as_ref().map(|s| s.qr_url.as_str()),
                qr_verify_url: qr_verify_url.as_deref(),
                qr_status: &qr_status,
                tracks: &tracks,
                track_selected,
                playlists: &playlists,
                playlist_selected,
                now_playing: now_playing.as_ref(),
                quality_label: &quality_label,
                lyrics: &lyrics,
                status_msg: &status_msg,
                ram_mb,
                snap: &snap,
            };
            ui::render(f, &view);
        })?;

        if event::poll(Duration::from_millis(80))? {
            match event::read()? {
                Event::Resize(_, _) => {
                    terminal.clear()?;
                }
                Event::Key(key) => {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                    player.stop();
                    break;
                }

                let prev_mode = mode;
                match mode {
                    InputMode::Search => match key.code {
                        KeyCode::Esc => mode = InputMode::Normal,
                        KeyCode::Enter => {
                            mode = InputMode::Normal;
                            let q = search_input.trim().to_string();
                            if !q.is_empty() {
                                status_msg = format!("正在搜索「{}」...", q);
                                let c = client.clone();
                                let cfg_clone = cfg.clone();
                                let tx = bg_tx.clone();
                                tokio::spawn(async move {
                                    let r = c.search_tracks(&cfg_clone, &q).await.map_err(|e| e.to_string());
                                    let _ = tx.send(BgMsg::SearchResult(r));
                                });
                            }
                        }
                        KeyCode::Backspace => {
                            search_input.pop();
                        }
                        KeyCode::Char(ch) => {
                            search_input.push(ch);
                        }
                        _ => {}
                    },
                    InputMode::CookieModal => match key.code {
                        KeyCode::Esc => {
                            mode = InputMode::Normal;
                            cookie_input.clear();
                        }
                        KeyCode::Enter => {
                            cfg.cookie = cookie_input.trim().to_string();
                            let _ = cfg.save();
                            cookie_input.clear();
                            mode = InputMode::Normal;
                            if cfg.has_cookie() {
                                status_msg = "Cookie 已保存，正在加载账号与歌单...".to_string();
                                spawn_load_account(&client, cfg, &bg_tx);
                            } else {
                                profile = None;
                                status_msg = "已清空 Cookie（切换回试听模式）".to_string();
                            }
                        }
                        KeyCode::Backspace => {
                            cookie_input.pop();
                        }
                        KeyCode::Char(ch) => {
                            cookie_input.push(ch);
                        }
                        _ => {}
                    },
                    InputMode::QrModal => match key.code {
                        KeyCode::Esc => {
                            mode = InputMode::Normal;
                            qr_session = None;
                            qr_verify_url = None;
                            qr_sms_key = None;
                        }
                        KeyCode::Enter => {
                            if qr_verify_url.is_some() {
                                if let Some(ref sess) = qr_session {
                                    qr_status = "正在提交验证结果并获取 Cookie...".to_string();
                                    let c = client.clone();
                                    let s = sess.clone();
                                    let key = qr_sms_key.clone();
                                    let tx = bg_tx.clone();
                                    tokio::spawn(async move {
                                        let r = c
                                            .poll_qr_login(&s, true, key.as_deref())
                                            .await
                                            .map_err(|e| e.to_string());
                                        let _ = tx.send(BgMsg::QrPolled(r));
                                    });
                                }
                            }
                        }
                        KeyCode::Char('r') => {
                            qr_session = None;
                            qr_verify_url = None;
                            qr_sms_key = None;
                            qr_status = "正在刷新二维码...".to_string();
                            let c = client.clone();
                            let cfg_clone = cfg.clone();
                            let tx = bg_tx.clone();
                            tokio::spawn(async move {
                                let r = c.start_qr_login(&cfg_clone).await.map_err(|e| e.to_string());
                                let _ = tx.send(BgMsg::QrStarted(r));
                            });
                        }
                        _ => {}
                    },
                    InputMode::Normal => match key.code {
                        KeyCode::Char('q') => {
                            player.stop();
                            break;
                        }
                        KeyCode::Char('/') => {
                            mode = InputMode::Search;
                            search_input.clear();
                        }
                        KeyCode::Char('c') => {
                            mode = InputMode::CookieModal;
                            cookie_input.clear();
                        }
                        KeyCode::Char('L') => {
                            mode = InputMode::QrModal;
                            qr_session = None;
                            qr_status = "正在获取登录二维码...".to_string();
                            let c = client.clone();
                            let cfg_clone = cfg.clone();
                            let tx = bg_tx.clone();
                            tokio::spawn(async move {
                                let r = c.start_qr_login(&cfg_clone).await.map_err(|e| e.to_string());
                                let _ = tx.send(BgMsg::QrStarted(r));
                            });
                        }
                        KeyCode::Char('f') => {
                            let seed = now_playing
                                .as_ref()
                                .or_else(|| tracks.get(track_selected))
                                .map(|t| t.id.clone())
                                .unwrap_or_else(|| DEFAULT_RADIO_SEED_ID.to_string());
                            status_msg = "正在启动私人漫游电台...".to_string();
                            let c = client.clone();
                            let cfg_clone = cfg.clone();
                            let tx = bg_tx.clone();
                            tokio::spawn(async move {
                                let r = c.fetch_radio_tracks(&cfg_clone, &seed).await.map_err(|e| e.to_string());
                                let _ = tx.send(BgMsg::RadioResult(false, r));
                            });
                        }
                        KeyCode::Char('m') => {
                            play_mode = play_mode.next();
                            status_msg = format!("播放模式切换为: {}", play_mode.label());
                        }
                        KeyCode::Left => {
                            player.seek_delta(-5.0);
                        }
                        KeyCode::Right => {
                            player.seek_delta(5.0);
                        }
                        KeyCode::Char('s') => {
                            let target = now_playing
                                .as_ref()
                                .or_else(|| tracks.get(track_selected))
                                .cloned();
                            if let Some(t) = target {
                                let want_like = !t.is_liked;
                                status_msg = if want_like {
                                    format!("正在收藏「{}」...", t.name)
                                } else {
                                    format!("正在取消收藏「{}」...", t.name)
                                };
                                let c = client.clone();
                                let cfg_clone = cfg.clone();
                                let tx = bg_tx.clone();
                                tokio::spawn(async move {
                                    let r = c
                                        .set_track_favorite(&cfg_clone, &t.id, want_like)
                                        .await
                                        .map_err(|e| e.to_string());
                                    let _ = tx.send(BgMsg::FavoriteResult(t.id, want_like, r));
                                });
                            }
                        }
                        KeyCode::Char('d') => {
                            if let (Some(track), Some(spec)) = (now_playing.clone(), current_stream.clone()) {
                                status_msg = format!("后台下载「{}」中...", track.name);
                                let c = client.clone();
                                let tx = bg_tx.clone();
                                tokio::spawn(async move {
                                    let res = async {
                                        let (bytes, ext) = c.download_full_audio(&spec).await?;
                                        save_bytes_to_disk(&track, &bytes, &ext)
                                    }
                                    .await
                                    .map_err(|e| e.to_string());
                                    let _ = tx.send(BgMsg::DownloadDone(res));
                                });
                            } else {
                                status_msg = "当前没有正在播放的歌曲可下载".to_string();
                            }
                        }
                        KeyCode::Tab => {
                            tab = match tab {
                                LeftTab::Tracks => LeftTab::Playlists,
                                LeftTab::Playlists => LeftTab::Tracks,
                            };
                        }
                        KeyCode::Char('r') => {
                            if cfg.has_cookie() {
                                status_msg = "正在刷新账号与歌单...".to_string();
                                spawn_load_account(&client, cfg, &bg_tx);
                            }
                        }
                        KeyCode::Char(' ') => player.toggle_pause(),
                        KeyCode::Char('+') | KeyCode::Char('=') => {
                            cfg.volume = (snap.volume + 0.05).clamp(0.0, 1.5);
                            player.set_volume(cfg.volume);
                            let _ = cfg.save();
                        }
                        KeyCode::Char('-') => {
                            cfg.volume = (snap.volume - 0.05).clamp(0.0, 1.5);
                            player.set_volume(cfg.volume);
                            let _ = cfg.save();
                        }
                        KeyCode::Down | KeyCode::Char('j') => match tab {
                            LeftTab::Tracks if !tracks.is_empty() => {
                                track_selected = (track_selected + 1) % tracks.len();
                            }
                            LeftTab::Playlists if !playlists.is_empty() => {
                                playlist_selected = (playlist_selected + 1) % playlists.len();
                            }
                            _ => {}
                        },
                        KeyCode::Up | KeyCode::Char('k') => match tab {
                            LeftTab::Tracks if !tracks.is_empty() => {
                                track_selected = if track_selected == 0 {
                                    tracks.len() - 1
                                } else {
                                    track_selected - 1
                                };
                            }
                            LeftTab::Playlists if !playlists.is_empty() => {
                                playlist_selected = if playlist_selected == 0 {
                                    playlists.len() - 1
                                } else {
                                    playlist_selected - 1
                                };
                            }
                            _ => {}
                        },
                        KeyCode::Char('n') if !tracks.is_empty() => {
                            let next = match play_mode {
                                PlayMode::Shuffle if tracks.len() > 1 => {
                                    rand::thread_rng().gen_range(0..tracks.len())
                                }
                                _ => match now_playing_index {
                                    Some(i) => (i + 1) % tracks.len(),
                                    None => 0,
                                },
                            };
                            now_playing_index = Some(next);
                            track_selected = next;
                            spawn_play(&client, cfg, &bg_tx, tracks[next].clone(), &mut status_msg);
                        }
                        KeyCode::Char('p') if !tracks.is_empty() => {
                            let prev = match now_playing_index {
                                Some(0) | None => tracks.len() - 1,
                                Some(i) => i - 1,
                            };
                            now_playing_index = Some(prev);
                            track_selected = prev;
                            spawn_play(&client, cfg, &bg_tx, tracks[prev].clone(), &mut status_msg);
                        }
                        KeyCode::Enter => match tab {
                            LeftTab::Tracks if !tracks.is_empty() => {
                                let idx = track_selected.min(tracks.len() - 1);
                                now_playing_index = Some(idx);
                                spawn_play(&client, cfg, &bg_tx, tracks[idx].clone(), &mut status_msg);
                            }
                            LeftTab::Playlists if !playlists.is_empty() => {
                                let idx = playlist_selected.min(playlists.len() - 1);
                                let pl = playlists[idx].clone();
                                status_msg = format!("正在加载歌单「{}」...", pl.title);
                                let c = client.clone();
                                let cfg_clone = cfg.clone();
                                let tx = bg_tx.clone();
                                tokio::spawn(async move {
                                    let r = c
                                        .fetch_playlist_tracks(&cfg_clone, &pl.id)
                                        .await
                                        .map_err(|e| e.to_string());
                                    let _ = tx.send(BgMsg::PlaylistTracksResult(pl.title, r));
                                });
                            }
                            _ => {}
                        },
                        _ => {}
                    },
                }
                if prev_mode != mode && matches!(prev_mode, InputMode::CookieModal | InputMode::QrModal) {
                    terminal.clear()?;
                }
                }
                _ => {}
            }
        }
    }

    Ok(())
}

fn spawn_load_account(client: &SodaClient, cfg: &AppConfig, bg_tx: &mpsc::UnboundedSender<BgMsg>) {
    let c1 = client.clone();
    let cfg1 = cfg.clone();
    let tx1 = bg_tx.clone();
    tokio::spawn(async move {
        let r = c1.fetch_me(&cfg1).await.map_err(|e| e.to_string());
        let _ = tx1.send(BgMsg::ProfileResult(r));
    });

    let c2 = client.clone();
    let cfg2 = cfg.clone();
    let tx2 = bg_tx.clone();
    tokio::spawn(async move {
        let r = c2.fetch_my_playlists(&cfg2).await.map_err(|e| e.to_string());
        let _ = tx2.send(BgMsg::PlaylistsResult(r));
    });
}

fn spawn_play(
    client: &SodaClient,
    cfg: &AppConfig,
    bg_tx: &mpsc::UnboundedSender<BgMsg>,
    track: Track,
    status_msg: &mut String,
) {
    *status_msg = format!("正在取流/解密「{}」...", track.name);
    let c = client.clone();
    let cfg_clone = cfg.clone();
    let tx = bg_tx.clone();
    tokio::spawn(async move {
        let r = c.fetch_track_stream(&cfg_clone, &track).await.map_err(|e| e.to_string());
        let _ = tx.send(BgMsg::AudioReady(track, r));
    });
}

fn save_bytes_to_disk(track: &Track, bytes: &[u8], file_ext: &str) -> Result<PathBuf> {
    let dir = PathBuf::from("downloads");
    fs::create_dir_all(&dir)?;
    let artist = sanitize_filename(&track.artist);
    let name = sanitize_filename(&track.name);
    let path = dir.join(format!("{} - {}.{}", artist, name, file_ext));
    fs::write(&path, bytes)?;
    Ok(path)
}

fn sanitize_filename(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "unknown".to_string()
    } else {
        trimmed.to_string()
    }
}
