use chardetng::EncodingDetector;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// CUE 解析后的单条分轨信息
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueTrack {
    pub track_no: u32,
    pub title: String,
    pub performer: String,
    pub file_path: PathBuf,
    pub start_ms: u64,
    pub end_ms: Option<u64>,
}

/// 整份 CUE 分轨表
#[derive(Debug, Clone)]
pub struct CueSheet {
    pub cue_path: PathBuf,
    pub album_title: String,
    pub album_performer: String,
    pub year: Option<i32>,
    pub genre: Option<String>,
    pub tracks: Vec<CueTrack>,
    pub referenced_files: HashSet<PathBuf>,
}

#[derive(Debug, Clone)]
struct RawCueTrack {
    track_no: u32,
    title: Option<String>,
    performer: Option<String>,
    file_path: Option<PathBuf>,
    index01_ms: Option<u64>,
    index00_ms: Option<u64>,
}

/// 将任意字节流智能解码为 UTF-8 字符串（支持 UTF-8 BOM / UTF-8 / GBK / Shift-JIS）
pub fn decode_text_smart(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let mut detector = EncodingDetector::new();
    detector.feed(bytes, true);
    let enc = detector.guess(None, true);
    let (cow, _, _) = enc.decode(bytes);
    cow.into_owned()
}

/// 解析 CUE 文件并自动关联同目录母音频文件
pub fn parse_cue_file(cue_path: &Path) -> Result<CueSheet, String> {
    let raw_bytes = fs::read(cue_path).map_err(|e| format!("读取 CUE 失败: {e}"))?;
    let text = decode_text_smart(&raw_bytes);
    let base_dir = cue_path.parent().unwrap_or_else(|| Path::new("."));
    parse_cue_str(&text, cue_path, base_dir)
}

pub fn parse_cue_str(text: &str, cue_path: &Path, base_dir: &Path) -> Result<CueSheet, String> {
    let mut album_title: Option<String> = None;
    let mut album_performer: Option<String> = None;
    let mut year: Option<i32> = None;
    let mut genre: Option<String> = None;

    let mut current_file: Option<PathBuf> = None;
    let mut raw_tracks: Vec<RawCueTrack> = Vec::new();
    let mut cur_track: Option<RawCueTrack> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        let upper = line.to_ascii_uppercase();
        if upper.starts_with("REM ") {
            let rest = line[4..].trim();
            let rest_upper = rest.to_ascii_uppercase();
            if rest_upper.starts_with("DATE ") {
                let val = strip_quotes(rest[5..].trim());
                if let Some(y) = val
                    .chars()
                    .take(4)
                    .collect::<String>()
                    .parse::<i32>()
                    .ok()
                {
                    year = Some(y);
                }
            } else if rest_upper.starts_with("GENRE ") {
                let val = strip_quotes(rest[6..].trim());
                if !val.is_empty() {
                    genre = Some(val);
                }
            }
            continue;
        }

        if upper.starts_with("FILE ") {
            let file_name = parse_file_command(line);
            if let Some(name) = file_name {
                let resolved = resolve_audio_file(base_dir, cue_path, &name);
                current_file = Some(resolved);
            }
            continue;
        }

        if upper.starts_with("TRACK ") {
            if let Some(t) = cur_track.take() {
                raw_tracks.push(t);
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 && parts[2].eq_ignore_ascii_case("AUDIO") {
                let track_no = parts[1].parse::<u32>().unwrap_or((raw_tracks.len() + 1) as u32);
                cur_track = Some(RawCueTrack {
                    track_no,
                    title: None,
                    performer: None,
                    file_path: current_file.clone(),
                    index01_ms: None,
                    index00_ms: None,
                });
            }
            continue;
        }

        if upper.starts_with("TITLE ") {
            let val = strip_quotes(line[6..].trim());
            if let Some(ref mut t) = cur_track {
                t.title = Some(val);
            } else {
                album_title = Some(val);
            }
            continue;
        }

        if upper.starts_with("PERFORMER ") {
            let val = strip_quotes(line[10..].trim());
            if let Some(ref mut t) = cur_track {
                t.performer = Some(val);
            } else {
                album_performer = Some(val);
            }
            continue;
        }

        if upper.starts_with("INDEX ") {
            if let Some(ref mut t) = cur_track {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 3 {
                    if let Some(ms) = parse_cue_timestamp_ms(parts[2]) {
                        if parts[1] == "01" {
                            t.index01_ms = Some(ms);
                        } else if parts[1] == "00" {
                            t.index00_ms = Some(ms);
                        }
                    }
                }
            }
        }
    }

    if let Some(t) = cur_track.take() {
        raw_tracks.push(t);
    }

    let album_name = album_title
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            cue_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("未知专辑")
                .to_string()
        });
    let album_artist = album_performer
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "未知艺术家".to_string());

    let mut tracks = Vec::with_capacity(raw_tracks.len());
    let mut referenced_files = HashSet::new();

    for i in 0..raw_tracks.len() {
        let rt = &raw_tracks[i];
        let Some(ref fp) = rt.file_path else {
            continue;
        };
        if !fp.exists() {
            continue;
        }
        if let Ok(canon) = fs::canonicalize(fp) {
            referenced_files.insert(canon);
        } else {
            referenced_files.insert(fp.clone());
        }

        let start_ms = rt.index01_ms.or(rt.index00_ms).unwrap_or(0);
        // 仅当下一轨属于同一母文件时计算 end_ms；否则最后一轨由文件实际总时长封底
        let end_ms = if i + 1 < raw_tracks.len() {
            let next = &raw_tracks[i + 1];
            if next.file_path.as_ref() == Some(fp) {
                next.index01_ms.or(next.index00_ms)
            } else {
                None
            }
        } else {
            None
        };

        tracks.push(CueTrack {
            track_no: rt.track_no,
            title: rt
                .title
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Track {:02}", rt.track_no)),
            performer: rt
                .performer
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| album_artist.clone()),
            file_path: fp.clone(),
            start_ms,
            end_ms,
        });
    }

    if tracks.is_empty() {
        return Err("CUE 文件未包含有效且存在的音频轨道".to_string());
    }

    Ok(CueSheet {
        cue_path: cue_path.to_path_buf(),
        album_title: album_name,
        album_performer: album_artist,
        year,
        genre,
        tracks,
        referenced_files,
    })
}

fn strip_quotes(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

fn parse_file_command(line: &str) -> Option<String> {
    let rest = line[5..].trim();
    if let Some(stripped) = rest.strip_prefix('"') {
        if let Some(end_idx) = stripped.find('"') {
            return Some(stripped[..end_idx].to_string());
        }
    }
    let parts: Vec<&str> = rest.split_whitespace().collect();
    if parts.len() >= 2 {
        Some(parts[..parts.len() - 1].join(" "))
    } else {
        parts.first().map(|s| (*s).to_string())
    }
}

/// 智能匹配音频文件（若 CUE 写成 .wav 但实际文件为同名 .flac/.dsf/.m4a，自动回退）
fn resolve_audio_file(base_dir: &Path, cue_path: &Path, declared: &str) -> PathBuf {
    let direct = base_dir.join(declared);
    if direct.exists() {
        return direct;
    }

    let declared_path = Path::new(declared);
    if let Some(file_name) = declared_path.file_name() {
        let local = base_dir.join(file_name);
        if local.exists() {
            return local;
        }
    }

    let candidate_exts = [
        "flac", "wav", "aiff", "aif", "m4a", "alac", "dsf", "dff", "ape", "tta", "tak", "wv",
        "mp3", "ogg", "opus",
    ];
    if let Some(stem) = declared_path.file_stem().and_then(|s| s.to_str()) {
        for ext in candidate_exts {
            let p = base_dir.join(format!("{stem}.{ext}"));
            if p.exists() {
                return p;
            }
        }
    }

    if let Some(cue_stem) = cue_path.file_stem().and_then(|s| s.to_str()) {
        for ext in candidate_exts {
            let p = base_dir.join(format!("{cue_stem}.{ext}"));
            if p.exists() {
                return p;
            }
        }
    }

    direct
}

/// 解析 MM:SS:FF 格式时间戳（1 秒 = 75 帧）
pub fn parse_cue_timestamp_ms(s: &str) -> Option<u64> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let mins: u64 = parts[0].parse().ok()?;
    let secs: u64 = parts[1].parse().ok()?;
    let frames: u64 = parts[2].parse().ok()?;
    let frame_ms = (frames * 1000 + 37) / 75;
    Some((mins * 60 + secs) * 1000 + frame_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::GBK;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("sonora_cue_test_{name}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_cue_utf8_and_wav_to_flac_fallback() {
        let dir = temp_dir("utf8");
        let flac_path = dir.join("album.flac");
        fs::write(&flac_path, b"fake_flac").unwrap();
        let cue_content = r#"REM GENRE Jazz
REM DATE 2024
PERFORMER "Miles Davis"
TITLE "Kind of Blue"
FILE "album.wav" WAVE
  TRACK 01 AUDIO
    TITLE "So What"
    PERFORMER "Miles Davis"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "Freddie Freeloader"
    INDEX 01 09:22:37
"#;
        let cue_path = dir.join("album.cue");
        fs::write(&cue_path, cue_content).unwrap();

        let sheet = parse_cue_file(&cue_path).unwrap();
        assert_eq!(sheet.album_title, "Kind of Blue");
        assert_eq!(sheet.year, Some(2024));
        assert_eq!(sheet.tracks.len(), 2);
        assert_eq!(sheet.tracks[0].file_path, flac_path);
        assert_eq!(sheet.tracks[0].start_ms, 0);
        // 9*60 + 22 = 562s = 562000ms + (37*1000+37)/75 = 562493ms
        assert_eq!(sheet.tracks[0].end_ms, Some(562_493));
        assert_eq!(sheet.tracks[1].start_ms, 562_493);
        assert_eq!(sheet.tracks[1].end_ms, None);
        assert_eq!(sheet.tracks[1].performer, "Miles Davis");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cue_gbk_encoding() {
        let dir = temp_dir("gbk");
        let flac_path = dir.join("测试专辑.flac");
        fs::write(&flac_path, b"fake").unwrap();
        let cue_utf8 = "PERFORMER \"陈奕迅\"\nTITLE \"测试专辑\"\nFILE \"测试专辑.flac\" FLAC\n  TRACK 01 AUDIO\n    TITLE \"富士山下\"\n    INDEX 01 00:02:00\n";
        let (encoded, _, _) = GBK.encode(cue_utf8);
        let cue_path = dir.join("测试专辑.cue");
        fs::write(&cue_path, encoded).unwrap();

        let sheet = parse_cue_file(&cue_path).unwrap();
        assert_eq!(sheet.album_title, "测试专辑");
        assert_eq!(sheet.album_performer, "陈奕迅");
        assert_eq!(sheet.tracks[0].title, "富士山下");
        assert_eq!(sheet.tracks[0].start_ms, 2000);

        let _ = fs::remove_dir_all(&dir);
    }
}
