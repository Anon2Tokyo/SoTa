use crate::api::{Playlist, Track, UserProfile};
use crate::lyrics::{current_lyric_index, LyricLine};
use crate::player::PlaybackSnapshot;
use qrcode::{Color as QrColor, QrCode};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Gauge, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    Search,
    CookieModal,
    QrModal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftTab {
    Tracks,
    Playlists,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayMode {
    Order,
    RepeatOne,
    Shuffle,
}

impl PlayMode {
    pub fn next(self) -> Self {
        match self {
            PlayMode::Order => PlayMode::RepeatOne,
            PlayMode::RepeatOne => PlayMode::Shuffle,
            PlayMode::Shuffle => PlayMode::Order,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PlayMode::Order => "顺序",
            PlayMode::RepeatOne => "单曲循环",
            PlayMode::Shuffle => "随机",
        }
    }
}

pub struct AppView<'a> {
    pub has_cookie: bool,
    pub profile: Option<&'a UserProfile>,
    pub mode: InputMode,
    pub tab: LeftTab,
    pub play_mode: PlayMode,
    pub radio_active: bool,
    pub search_input: &'a str,
    pub cookie_input: &'a str,
    pub qr_url: Option<&'a str>,
    pub qr_verify_url: Option<&'a str>,
    pub qr_status: &'a str,
    pub tracks: &'a [Track],
    pub track_selected: usize,
    pub playlists: &'a [Playlist],
    pub playlist_selected: usize,
    pub now_playing: Option<&'a Track>,
    pub quality_label: &'a str,
    pub lyrics: &'a [LyricLine],
    pub status_msg: &'a str,
    pub ram_mb: (f64, f64), // (working_set_mb, private_mb)
    pub snap: &'a PlaybackSnapshot,
}

pub fn render(f: &mut Frame, view: &AppView<'_>) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Top header + search
            Constraint::Min(8),    // Main split (tracks + lyrics)
            Constraint::Length(4), // Bottom player bar
        ])
        .split(f.area());

    render_header(f, chunks[0], view);
    render_body(f, chunks[1], view);
    render_footer(f, chunks[2], view);

    match view.mode {
        InputMode::CookieModal => render_cookie_modal(f, view.cookie_input),
        InputMode::QrModal => render_qr_modal(f, view.qr_url, view.qr_verify_url, view.qr_status),
        _ => {}
    }
}

fn render_header(f: &mut Frame, area: Rect, view: &AppView<'_>) {
    let mode_badge = if let Some(p) = view.profile {
        let vip = if p.is_vip { " VIP" } else { "" };
        Span::styled(
            format!(" [{}{}] ", p.nickname, vip),
            Style::default()
                .fg(Color::Black)
                .bg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )
    } else if view.has_cookie {
        Span::styled(
            " [已登录] ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            " [试听模式] ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
    };

    let search_prompt = if view.mode == InputMode::Search {
        Span::styled(
            format!(" 搜索: {}_ ", view.search_input),
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        )
    } else if view.search_input.is_empty() {
        Span::styled(" /搜索  f电台  L扫码 ", Style::default().fg(Color::DarkGray))
    } else {
        Span::styled(
            format!(" 搜索: {} ", view.search_input),
            Style::default().fg(Color::Gray),
        )
    };

    let vol_text = Span::styled(
        format!(
            " [{}] Vol {}% ",
            view.play_mode.label(),
            (view.snap.volume * 100.0).round() as u32
        ),
        Style::default().fg(Color::Magenta),
    );

    let left_line = Line::from(vec![
        Span::styled(
            " SodaTUI ",
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ),
        mode_badge,
        Span::raw(" "),
        search_prompt,
        Span::raw(" "),
        vol_text,
    ]);

    let ram_label = format!(" RAM {:.1}/{:.1}M ", view.ram_mb.0, view.ram_mb.1);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(if view.mode == InputMode::Search {
            Style::default().fg(Color::Cyan)
        } else {
            Style::default().fg(Color::DarkGray)
        });

    let inner = block.inner(area);
    f.render_widget(block, area);

    let ram_w = (ram_label.len() as u16).min(inner.width);
    let header_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(10), Constraint::Length(ram_w)])
        .split(inner);

    f.render_widget(Paragraph::new(left_line), header_cols[0]);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            ram_label,
            Style::default().fg(Color::Green),
        )))
        .alignment(Alignment::Right),
        header_cols[1],
    );
}

fn render_body(f: &mut Frame, area: Rect, view: &AppView<'_>) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(56), Constraint::Percentage(44)])
        .split(area);

    let left_title = match view.tab {
        LeftTab::Tracks => {
            if view.radio_active {
                format!(" 漫游电台 ({}) [f刷新 Tab歌单] ", view.tracks.len())
            } else {
                format!(" 歌曲列表 ({}) [f电台 Tab歌单] ", view.tracks.len())
            }
        }
        LeftTab::Playlists => format!(" 我的歌单 ({}) [r刷新 Tab歌曲] ", view.playlists.len()),
    };

    match view.tab {
        LeftTab::Tracks => {
            let items: Vec<ListItem> = if view.tracks.is_empty() {
                vec![ListItem::new(Line::from(Span::styled(
                    "  按 / 搜索歌曲，或按 f 开启私人漫游电台（L 扫码登录 / c 导入 Cookie）",
                    Style::default().fg(Color::DarkGray),
                )))]
            } else {
                view.tracks
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let playing_mark = view
                            .now_playing
                            .map(|np| np.id == t.id)
                            .unwrap_or(false);
                        let prefix = if playing_mark { "> " } else { "  " };
                        let heart = if t.is_liked { "* " } else { "" };
                        let vip = if t.is_vip { " [VIP]" } else { "" };
                        let dur = format_time(t.duration_ms / 1000);
                        let style = if playing_mark {
                            Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(Color::White)
                        };
                        ListItem::new(Line::from(vec![
                            Span::styled(format!("{}{:02}. ", prefix, i + 1), style),
                            Span::styled(heart, Style::default().fg(Color::Red)),
                            Span::styled(&t.name, style),
                            Span::styled(vip, Style::default().fg(Color::Yellow)),
                            Span::styled(
                                format!(" - {} ({})", t.artist, dur),
                                Style::default().fg(Color::DarkGray),
                            ),
                        ]))
                    })
                    .collect()
            };

            let list = List::new(items)
                .block(Block::default().title(left_title).borders(Borders::ALL))
                .highlight_style(
                    Style::default()
                        .bg(Color::Rgb(35, 55, 75))
                        .add_modifier(Modifier::BOLD),
                );

            let mut state = ListState::default();
            if !view.tracks.is_empty() {
                state.select(Some(view.track_selected.min(view.tracks.len() - 1)));
            }
            f.render_stateful_widget(list, cols[0], &mut state);
        }
        LeftTab::Playlists => {
            let items: Vec<ListItem> = if view.playlists.is_empty() {
                vec![ListItem::new(Line::from(Span::styled(
                    "  暂无歌单（按 L 扫码登录 或 c 导入 Cookie 后按 r 刷新）",
                    Style::default().fg(Color::DarkGray),
                )))]
            } else {
                view.playlists
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        ListItem::new(Line::from(vec![
                            Span::styled(
                                format!("  {:02}. {} ", i + 1, p.title),
                                Style::default().fg(Color::White),
                            ),
                            Span::styled(
                                format!("({}首)", p.count),
                                Style::default().fg(Color::DarkGray),
                            ),
                        ]))
                    })
                    .collect()
            };

            let list = List::new(items)
                .block(Block::default().title(left_title).borders(Borders::ALL))
                .highlight_style(
                    Style::default()
                        .bg(Color::Rgb(35, 55, 75))
                        .add_modifier(Modifier::BOLD),
                );

            let mut state = ListState::default();
            if !view.playlists.is_empty() {
                state.select(Some(view.playlist_selected.min(view.playlists.len() - 1)));
            }
            f.render_stateful_widget(list, cols[0], &mut state);
        }
    }

    // Right: Synced Lyrics
    let lyric_block = Block::default().title(" 实时歌词 ").borders(Borders::ALL);
    let inner_h = cols[1].height.saturating_sub(2) as usize;
    let pos_ms = (view.snap.elapsed_secs * 1000.0) as u64;
    let active_idx = current_lyric_index(view.lyrics, pos_ms);

    let lyric_lines: Vec<Line> = if view.lyrics.is_empty() {
        vec![
            Line::from(""),
            Line::from(Span::styled("暂无歌词", Style::default().fg(Color::DarkGray))),
        ]
    } else {
        let cur = active_idx.unwrap_or(0);
        let half = inner_h / 2;
        let start = cur.saturating_sub(half);
        let end = (start + inner_h).min(view.lyrics.len());
        (start..end)
            .map(|i| {
                if Some(i) == active_idx {
                    Line::from(Span::styled(
                        &view.lyrics[i].text,
                        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
                    ))
                } else {
                    Line::from(Span::styled(
                        &view.lyrics[i].text,
                        Style::default().fg(Color::DarkGray),
                    ))
                }
            })
            .collect()
    };

    let lyric_para = Paragraph::new(lyric_lines)
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true })
        .block(lyric_block);
    f.render_widget(lyric_para, cols[1]);
}

fn render_footer(f: &mut Frame, area: Rect, view: &AppView<'_>) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1), Constraint::Length(2)])
        .split(area);

    let (title_text, ratio, time_label) = if let Some(t) = view.now_playing {
        let icon = if view.snap.is_paused {
            "||"
        } else if view.snap.is_playing {
            ">"
        } else {
            "-"
        };
        let heart = if t.is_liked { " [赞]" } else { "" };
        let dur = if view.snap.duration_secs > 0.0 {
            view.snap.duration_secs
        } else {
            (t.duration_ms as f64) / 1000.0
        };
        let r = if dur > 0.0 {
            (view.snap.elapsed_secs / dur).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (
            format!(
                " {} {} - {}{}  [{}]",
                icon, t.name, t.artist, heart, view.quality_label
            ),
            r,
            format!(
                "{} / {}",
                format_time(view.snap.elapsed_secs as u64),
                format_time(dur as u64)
            ),
        )
    } else {
        (" - 未播放".to_string(), 0.0, "00:00 / 00:00".to_string())
    };

    let status_line = Line::from(vec![
        Span::styled(
            title_text,
            Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
        ),
        Span::raw("   "),
        Span::styled(view.status_msg, Style::default().fg(Color::Yellow)),
    ]);
    f.render_widget(Paragraph::new(status_line), rows[0]);

    let gauge = Gauge::default()
        .gauge_style(Style::default().fg(Color::Cyan).bg(Color::DarkGray))
        .ratio(ratio)
        .label(time_label);
    f.render_widget(gauge, rows[1]);

    let help = Paragraph::new(Line::from(Span::styled(
        " [/]搜 [f]电台 [Enter]播 [Space]停 [<-/->]进退 [n/p]切歌 [m]模式 [s]收藏 [d]下载 [L]扫码 [c]Cookie [q]退",
        Style::default().fg(Color::DarkGray),
    )));
    f.render_widget(help, rows[2]);
}

fn render_cookie_modal(f: &mut Frame, cookie_input: &str) {
    let area = centered_rect(76, 36, f.area());
    f.render_widget(Clear, area);

    let preview = if cookie_input.is_empty() {
        "（请直接粘贴 Cookie 字符串，回车保存，Esc 取消）".to_string()
    } else if cookie_input.len() > 120 {
        format!("{}... ({} chars)", &cookie_input[..120], cookie_input.len())
    } else {
        cookie_input.to_string()
    };

    let text = vec![
        Line::from(Span::styled(
            "粘贴汽水音乐 Cookie（将保存到本地 soda-tui.json，启用 bdms.node 完整版签名）",
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(preview, Style::default().fg(Color::White))),
        Line::from(""),
        Line::from(Span::styled(
            "[Enter] 保存并生效   [Esc] 取消   [Backspace] 删除",
            Style::default().fg(Color::DarkGray),
        )),
    ];

    let modal = Paragraph::new(text)
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(" 导入 Cookie ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow)),
        );
    f.render_widget(modal, area);
}

fn render_qr_modal(f: &mut Frame, qr_url: Option<&str>, verify_url: Option<&str>, qr_status: &str) {
    let area = centered_rect(76, 84, f.area());
    f.render_widget(Clear, area);

    let mut lines: Vec<Line> = vec![
        Line::from(Span::styled(
            "请使用 抖音 App / 汽水音乐 App 扫描下方二维码登录",
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(qr_status, Style::default().fg(Color::Yellow))),
        Line::from(""),
    ];

    if let Some(vurl) = verify_url {
        lines.push(Line::from(Span::styled(
            "验证链接（已尝试用默认浏览器打开，如未弹出请复制下面链接）：",
            Style::default().fg(Color::Green),
        )));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(vurl, Style::default().fg(Color::White))));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "在浏览器完成验证后，回到这里按 [Enter] 完成登录！",
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        )));
    } else if let Some(url) = qr_url {
        if let Ok(code) = QrCode::new(url.as_bytes()) {
            let w = code.width();
            let colors = code.to_colors();
            // Render using Unicode half-blocks (2 rows per terminal line) with quiet zone
            let get = |x: isize, y: isize| -> bool {
                if x < 0 || y < 0 || x >= w as isize || y >= w as isize {
                    false // white quiet zone
                } else {
                    colors[(y as usize) * w + (x as usize)] == QrColor::Dark
                }
            };
            let mut y = -1isize;
            while y <= w as isize {
                let mut row = String::with_capacity(w + 2);
                for x in -1..=(w as isize) {
                    let top = get(x, y);
                    let bot = get(x, y + 1);
                    // White background, black modules (inverted for dark terminals: light=█, dark=space)
                    let ch = match (top, bot) {
                        (true, true) => ' ',
                        (true, false) => '▄',
                        (false, true) => '▀',
                        (false, false) => '█',
                    };
                    row.push(ch);
                }
                lines.push(Line::from(Span::styled(
                    row,
                    Style::default().fg(Color::White).bg(Color::Black),
                )));
                y += 2;
            }
        }
    } else {
        lines.push(Line::from(Span::styled(
            "正在生成二维码...",
            Style::default().fg(Color::Gray),
        )));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "[Esc] 关闭弹窗   [r] 刷新二维码",
        Style::default().fg(Color::DarkGray),
    )));

    let modal = Paragraph::new(lines)
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(" 扫码登录 ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan)),
        );
    f.render_widget(modal, area);
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(v[1])[1]
}

fn format_time(total_secs: u64) -> String {
    format!("{:02}:{:02}", total_secs / 60, total_secs % 60)
}
