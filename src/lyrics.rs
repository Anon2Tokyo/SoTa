#[derive(Debug, Clone)]
pub struct LyricLine {
    pub time_ms: u64,
    pub text: String,
}

/// Parses SodaMusic lyric format:
/// `[20840,1980]<0,210,210>这<210,200,200>是...` or standard `[01:23.45]text`.
pub fn parse_lyrics(raw: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('[') {
            if let Some(close) = rest.find(']') {
                let tag = &rest[..close];
                let body = &rest[close + 1..];

                // Format 1: [start_ms,duration_ms]<...>word...
                if let Some((start_str, _)) = tag.split_once(',') {
                    if let Ok(time_ms) = start_str.trim().parse::<u64>() {
                        let clean = strip_angle_tags(body);
                        if !clean.is_empty() {
                            lines.push(LyricLine {
                                time_ms,
                                text: clean,
                            });
                        }
                        continue;
                    }
                }

                // Format 2: standard LRC [mm:ss.xx]text
                if let Some((min_s, sec_s)) = tag.split_once(':') {
                    if let (Ok(min), Ok(sec)) = (min_s.trim().parse::<u64>(), sec_s.trim().parse::<f64>()) {
                        let time_ms = min * 60_000 + (sec * 1000.0) as u64;
                        let clean = strip_angle_tags(body);
                        if !clean.is_empty() {
                            lines.push(LyricLine {
                                time_ms,
                                text: clean,
                            });
                        }
                    }
                }
            }
        }
    }
    lines.sort_by_key(|l| l.time_ms);
    lines
}

fn strip_angle_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_string()
}

pub fn current_lyric_index(lines: &[LyricLine], pos_ms: u64) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    match lines.binary_search_by_key(&pos_ms, |l| l.time_ms) {
        Ok(i) => Some(i),
        Err(0) => Some(0),
        Err(i) => Some(i - 1),
    }
}
