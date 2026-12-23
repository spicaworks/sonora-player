use crate::library::cue::decode_text_smart;
use lofty::file::TaggedFileExt;
use lofty::probe::Probe;
use lofty::tag::ItemKey;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// 单行歌词（可附带同时间戳双语翻译）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LyricLine {
    pub time_ms: Option<u64>,
    pub text: String,
    pub translation: Option<String>,
}

/// 返回给前端的歌词载荷
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricsPayload {
    pub synced: bool,
    pub source: String,
    pub lines: Vec<LyricLine>,
}

/// 加载歌词：先找外置 `.lrc` 文件，再找内嵌音频标签
pub fn load_lyrics_for_track(
    file_path: &Path,
    cue_path: Option<&Path>,
    track_title: &str,
) -> Option<LyricsPayload> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    candidates.push(file_path.with_extension("lrc"));

    if let Some(dir) = file_path.parent() {
        let sanitized_title: String = track_title
            .chars()
            .map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
            .collect();
        if !sanitized_title.is_empty() {
            candidates.push(dir.join(format!("{sanitized_title}.lrc")));
        }
        if let Some(cp) = cue_path {
            candidates.push(cp.with_extension("lrc"));
        }
    }

    for cand in candidates {
        if cand.is_file() {
            if let Ok(bytes) = fs::read(&cand) {
                let text = decode_text_smart(&bytes);
                let parsed = parse_lrc_text(&text, "local_lrc");
                if !parsed.lines.is_empty() {
                    return Some(parsed);
                }
            }
        }
    }

    // 读取内嵌歌词标签
    if let Ok(tagged) = Probe::open(file_path).and_then(|p| p.read()) {
        for tag in tagged.tags() {
            if let Some(lyrics) = tag.get_string(&ItemKey::Lyrics) {
                let parsed = parse_lrc_text(lyrics, "embedded_tag");
                if !parsed.lines.is_empty() {
                    return Some(parsed);
                }
            }
        }
    }

    None
}

/// 解析 LRC 文本（支持单行多时间标签与同时间戳双语翻译合并）
pub fn parse_lrc_text(raw: &str, source: &str) -> LyricsPayload {
    let mut offset_ms: i64 = 0;
    let mut timed_map: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    let mut plain_lines: Vec<String> = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // 检查元数据标签 [offset:xxx] / [ti:...] / [ar:...] 等
        if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let lower = inner.to_ascii_lowercase();
            if let Some(val) = lower.strip_prefix("offset:") {
                if let Ok(v) = val.trim().parse::<i64>() {
                    offset_ms = v;
                }
                continue;
            }
            if lower.starts_with("ti:")
                || lower.starts_with("ar:")
                || lower.starts_with("al:")
                || lower.starts_with("by:")
                || lower.starts_with("re:")
                || lower.starts_with("ve:")
            {
                continue;
            }
        }

        let (timestamps, content) = extract_line_timestamps(trimmed);
        if timestamps.is_empty() {
            plain_lines.push(trimmed.to_string());
        } else {
            let lyric_body = content.trim().to_string();
            for ts in timestamps {
                let shifted = (ts as i64 + offset_ms).max(0) as u64;
                timed_map.entry(shifted).or_default().push(lyric_body.clone());
            }
        }
    }

    if !timed_map.is_empty() {
        let mut lines = Vec::with_capacity(timed_map.len());
        for (ts, mut texts) in timed_map {
            // 去除全空重复占位，保留首个主行与第二个翻译行
            texts.retain(|s| !s.is_empty());
            if texts.is_empty() {
                lines.push(LyricLine {
                    time_ms: Some(ts),
                    text: String::new(),
                    translation: None,
                });
            } else {
                let main = texts.remove(0);
                let trans = texts.into_iter().find(|t| t != &main);
                lines.push(LyricLine {
                    time_ms: Some(ts),
                    text: main,
                    translation: trans,
                });
            }
        }
        return LyricsPayload {
            synced: true,
            source: source.to_string(),
            lines,
        };
    }

    let lines = plain_lines
        .into_iter()
        .map(|text| LyricLine {
            time_ms: None,
            text,
            translation: None,
        })
        .collect();

    LyricsPayload {
        synced: false,
        source: source.to_string(),
        lines,
    }
}

fn extract_line_timestamps(mut line: &str) -> (Vec<u64>, &str) {
    let mut timestamps = Vec::new();
    while line.starts_with('[') {
        let Some(end) = line.find(']') else {
            break;
        };
        let token = &line[1..end];
        let Some(ms) = parse_lrc_time(token) else {
            break;
        };
        timestamps.push(ms);
        line = &line[end + 1..];
    }
    (timestamps, line)
}

fn parse_lrc_time(token: &str) -> Option<u64> {
    let (mins_s, rest) = token.split_once(':')?;
    let mins: u64 = mins_s.trim().parse().ok()?;
    let (secs_s, frac_s) = if let Some((s, f)) = rest.split_once('.') {
        (s, Some(f))
    } else if let Some((s, f)) = rest.split_once(':') {
        (s, Some(f))
    } else {
        (rest, None)
    };
    let secs: u64 = secs_s.trim().parse().ok()?;
    let ms = match frac_s {
        None => 0,
        Some(f) => {
            let f = f.trim();
            if f.is_empty() {
                0
            } else if f.len() == 1 {
                f.parse::<u64>().ok()? * 100
            } else if f.len() == 2 {
                f.parse::<u64>().ok()? * 10
            } else {
                f[..3].parse::<u64>().ok()?
            }
        }
    };
    Some((mins * 60 + secs) * 1000 + ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_lrc_bilingual_and_multi_tags() {
        let raw = r#"
[ti:Test Song]
[00:01.50][00:10.000]Hello World
[00:01.50]你好世界
[00:05.2]Second Line
"#;
        let payload = parse_lrc_text(raw, "test");
        assert!(payload.synced);
        assert_eq!(payload.lines.len(), 3);
        assert_eq!(payload.lines[0].time_ms, Some(1500));
        assert_eq!(payload.lines[0].text, "Hello World");
        assert_eq!(payload.lines[0].translation.as_deref(), Some("你好世界"));
        assert_eq!(payload.lines[1].time_ms, Some(5200));
        assert_eq!(payload.lines[2].time_ms, Some(10000));
    }
}
