use crate::library::cue::decode_text_smart;
use crate::library::db::{SpotifyTasteEntry, TrackRecord};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpotifyExternalTrack {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchedTrackPair {
    pub source_title: String,
    pub source_artist: String,
    pub matched_track: TrackRecord,
    pub confidence: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpotifyMatchReport {
    pub playlist_name: String,
    pub created_playlist_id: Option<i64>,
    pub total: usize,
    pub matched_count: usize,
    pub matched_tracks: Vec<MatchedTrackPair>,
    pub unmatched: Vec<SpotifyExternalTrack>,
    pub taste_artists_updated: usize,
}

/// 解析 Exportify / Spotify 导出的 CSV（RFC 4180 引号处理 + UTF-8/GBK 自动识别）
pub fn parse_spotify_csv(bytes: &[u8]) -> Result<Vec<SpotifyExternalTrack>, String> {
    let text = decode_text_smart(bytes);
    let rows = parse_csv_rows(&text);
    if rows.len() < 2 {
        return Err("CSV 文件为空或缺少表头与曲目数据".to_string());
    }

    let header: Vec<String> = rows[0]
        .iter()
        .map(|h| h.trim().trim_start_matches('\u{feff}').to_lowercase())
        .collect();

    let title_idx = find_col(&header, &["track name", "title", "name", "track", "歌曲名", "曲名"])
        .ok_or_else(|| "CSV 表头缺少曲名列（如 Track Name / title）".to_string())?;
    let artist_idx = find_col(&header, &["artist name(s)", "artist", "artists", "artist name", "歌手", "艺术家"]);
    let album_idx = find_col(&header, &["album name", "album", "专辑"]);
    let dur_idx = find_col(&header, &["duration (ms)", "duration_ms", "duration"]);

    let mut out = Vec::new();
    for row in rows.iter().skip(1) {
        let Some(title) = row.get(title_idx).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            continue;
        };
        let artist = artist_idx
            .and_then(|i| row.get(i))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let album = album_idx
            .and_then(|i| row.get(i))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let duration_ms = dur_idx
            .and_then(|i| row.get(i))
            .and_then(|s| s.trim().parse::<u64>().ok());

        out.push(SpotifyExternalTrack {
            title: title.to_string(),
            artist,
            album,
            duration_ms,
        });
    }

    Ok(out)
}

/// 解析 Spotify JSON 导出文件（兼容数组或 { tracks / items: [...] } 结构）
pub fn parse_spotify_json(bytes: &[u8]) -> Result<Vec<SpotifyExternalTrack>, String> {
    let text = decode_text_smart(bytes);
    let v: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("解析 JSON 歌单失败: {e}"))?;

    let arr = if let Some(a) = v.as_array() {
        a.as_slice()
    } else if let Some(a) = v["tracks"].as_array() {
        a.as_slice()
    } else if let Some(a) = v["items"].as_array() {
        a.as_slice()
    } else {
        return Err("不支持的 Spotify JSON 结构".to_string());
    };

    let mut out = Vec::new();
    for item in arr {
        let obj = if item["track"].is_object() { &item["track"] } else { item };
        let Some(title) = obj["name"]
            .as_str()
            .or_else(|| obj["title"].as_str())
            .or_else(|| obj["trackName"].as_str())
        else {
            continue;
        };

        let artist = obj["artist"]
            .as_str()
            .or_else(|| obj["artistName"].as_str())
            .map(|s| s.to_string())
            .or_else(|| {
                obj["artists"].as_array().map(|xs| {
                    xs.iter()
                        .filter_map(|x| x["name"].as_str().or_else(|| x.as_str()))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
            })
            .unwrap_or_default();

        let album = obj["album"]["name"]
            .as_str()
            .or_else(|| obj["album"].as_str())
            .or_else(|| obj["albumName"].as_str())
            .unwrap_or("")
            .to_string();

        let duration_ms = obj["duration_ms"].as_u64();

        out.push(SpotifyExternalTrack {
            title: title.to_string(),
            artist,
            album,
            duration_ms,
        });
    }
    Ok(out)
}

/// 将外部 Spotify 曲目列表匹配为本地最高音质无损曲目（DSD > 24-bit Hi-Res > 16-bit 无损 > 有损）
pub fn match_tracks_to_local(
    playlist_name: &str,
    external: &[SpotifyExternalTrack],
    local_tracks: &[TrackRecord],
) -> (SpotifyMatchReport, Vec<SpotifyTasteEntry>) {
    let mut matched_tracks = Vec::new();
    let mut unmatched = Vec::new();
    let mut taste_counts: HashMap<String, (String, f32)> = HashMap::new();

    for ext in external {
        // 不管本地是否命中该曲目，都把 Spotify 艺人品味收集起来用于智能推荐与私人 DJ
        for art in split_artists(&ext.artist) {
            let norm = art.to_lowercase();
            let entry = taste_counts
                .entry(norm)
                .or_insert_with(|| (art.clone(), 0.0));
            entry.1 = (entry.1 + 0.35).min(2.5);
        }

        let ext_title = normalize_music_text(&ext.title);
        let ext_artists: Vec<String> = split_artists(&ext.artist)
            .into_iter()
            .map(|a| normalize_music_text(&a))
            .filter(|a| !a.is_empty())
            .collect();

        let mut best: Option<(&TrackRecord, f32, i32)> = None;
        for cand in local_tracks {
            let loc_title = normalize_music_text(&cand.title);
            if loc_title.is_empty() || ext_title.is_empty() {
                continue;
            }
            let title_sim = string_similarity(&ext_title, &loc_title);
            if title_sim < 0.72 {
                continue;
            }

            let loc_artist = normalize_music_text(&cand.artist);
            let artist_sim = if ext_artists.is_empty() || loc_artist.is_empty() {
                0.5
            } else {
                ext_artists
                    .iter()
                    .map(|ea| string_similarity(ea, &loc_artist))
                    .fold(0.0f32, f32::max)
            };
            if artist_sim < 0.55 {
                continue;
            }

            let dur_bonus = match ext.duration_ms {
                Some(ed) if cand.duration_ms > 0 => {
                    let diff = ed.abs_diff(cand.duration_ms);
                    if diff <= 3000 {
                        0.08
                    } else if diff > 25_000 {
                        -0.18
                    } else {
                        0.0
                    }
                }
                _ => 0.0,
            };

            let conf = (0.62 * title_sim + 0.38 * artist_sim + dur_bonus).clamp(0.0, 1.0);
            if conf < 0.72 {
                continue;
            }

            let q_score = quality_rank_score(cand);
            let is_better = match best {
                None => true,
                Some((_, b_conf, b_q)) => {
                    // 置信度接近（均高于 0.85 或差距在 0.05 内）时，严格选择最高无损版本！
                    if (conf - b_conf).abs() <= 0.05 || (conf >= 0.88 && b_conf >= 0.88) {
                        q_score > b_q || (q_score == b_q && conf > b_conf)
                    } else {
                        conf > b_conf
                    }
                }
            };
            if is_better {
                best = Some((cand, conf, q_score));
            }
        }

        if let Some((trk, conf, _)) = best {
            matched_tracks.push(MatchedTrackPair {
                source_title: ext.title.clone(),
                source_artist: ext.artist.clone(),
                matched_track: trk.clone(),
                confidence: conf,
            });
        } else {
            unmatched.push(ext.clone());
        }
    }

    let taste_entries: Vec<SpotifyTasteEntry> = taste_counts
        .into_iter()
        .map(|(k, (disp, w))| SpotifyTasteEntry {
            artist_norm: k,
            artist_display: disp,
            weight: w,
        })
        .collect();

    let report = SpotifyMatchReport {
        playlist_name: playlist_name.to_string(),
        created_playlist_id: None,
        total: external.len(),
        matched_count: matched_tracks.len(),
        matched_tracks,
        unmatched,
        taste_artists_updated: taste_entries.len(),
    };

    (report, taste_entries)
}

/// 无损画质优先级评分：DSD > 24-bit Hi-Res > 16-bit 无损 > 有损
pub fn quality_rank_score(t: &TrackRecord) -> i32 {
    if t.bit_depth == 1 {
        10_000 + (t.sample_rate / 10_000) as i32
    } else if t.bit_depth >= 24 {
        5_000 + (t.sample_rate / 1000) as i32
    } else if matches!(
        t.format.to_ascii_uppercase().as_str(),
        "FLAC" | "WAV" | "ALAC" | "AIFF"
    ) {
        3_000 + (t.sample_rate / 1000) as i32
    } else {
        500 + t.bitrate_kbps as i32
    }
}

/// 去除 Remastered / Deluxe / feat. 等版本后缀进行归一化匹配
pub fn normalize_music_text(input: &str) -> String {
    let mut s = input.trim().to_lowercase();
    // 剥离括号内的版本注释（例如 "(2019 Remaster)", "[Hi-Res]", "（Live）"）
    for (open, close) in [('(', ')'), ('[', ']'), ('（', '）')] {
        while let Some(start) = s.find(open) {
            if let Some(rel_end) = s[start..].find(close) {
                s.replace_range(start..=start + rel_end, " ");
            } else {
                break;
            }
        }
    }
    if let Some(idx) = s.find(" - remaster") {
        s.truncate(idx);
    }
    if let Some(idx) = s.find(" feat.") {
        s.truncate(idx);
    }
    if let Some(idx) = s.find(" ft.") {
        s.truncate(idx);
    }

    s.chars()
        .map(|c| {
            if c.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(&c) {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn split_artists(raw: &str) -> Vec<String> {
    raw.split([',', ';', '/', '&', '、'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn string_similarity(a: &str, b: &str) -> f32 {
    if a == b {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a.contains(b) || b.contains(a) {
        let min_len = a.chars().count().min(b.chars().count()) as f32;
        let max_len = a.chars().count().max(b.chars().count()) as f32;
        return (0.78 + 0.22 * (min_len / max_len)).min(0.98);
    }

    let ca: Vec<char> = a.chars().collect();
    let cb: Vec<char> = b.chars().collect();
    let dist = levenshtein(&ca, &cb) as f32;
    let max_len = ca.len().max(cb.len()) as f32;
    (1.0 - dist / max_len).max(0.0)
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (curr[j] + 1).min(prev[j + 1] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

fn find_col(header: &[String], candidates: &[&str]) -> Option<usize> {
    for c in candidates {
        if let Some(i) = header.iter().position(|h| h == c) {
            return Some(i);
        }
    }
    None
}

fn parse_csv_rows(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut current_row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else {
            match c {
                '"' => in_quotes = true,
                ',' => {
                    current_row.push(std::mem::take(&mut field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    current_row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut current_row));
                }
                '\n' => {
                    current_row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut current_row));
                }
                _ => field.push(c),
            }
        }
    }
    if !field.is_empty() || !current_row.is_empty() {
        current_row.push(field);
        rows.push(current_row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_local(id: i64, title: &str, artist: &str, fmt: &str, sr: u32, bd: u32) -> TrackRecord {
        TrackRecord {
            id,
            file_path: format!("C:\\music\\{id}.{fmt}"),
            cue_path: None,
            cue_track_no: 0,
            start_ms: 0,
            end_ms: None,
            title: title.into(),
            artist: artist.into(),
            album_artist: artist.into(),
            album: "Test".into(),
            track_no: 1,
            disc_no: 1,
            year: Some(2024),
            genre: None,
            duration_ms: 240_000,
            format: fmt.into(),
            sample_rate: sr,
            bit_depth: bd,
            channels: 2,
            bitrate_kbps: 320,
            file_size: 1000,
            file_mtime: 0,
            cover_hash: None,
            folder_dir: "C:\\music".into(),
        }
    }

    #[test]
    fn test_exportify_csv_and_hires_flac_priority_match() {
        let csv = "\u{feff}Track Name,Artist Name(s),Album Name,Duration (ms)\n\"Bohemian Rhapsody (2011 Remaster)\",\"Queen\",A Night At The Opera,354000\n\"Missing Track\",\"Unknown Artist\",Ghost,180000\n";
        let ext = parse_spotify_csv(csv.as_bytes()).unwrap();
        assert_eq!(ext.len(), 2);
        assert_eq!(ext[0].title, "Bohemian Rhapsody (2011 Remaster)");

        let local = vec![
            mk_local(10, "Bohemian Rhapsody", "Queen", "MP3", 44_100, 16),
            mk_local(11, "Bohemian Rhapsody", "Queen", "FLAC", 96_000, 24),
        ];

        let (report, taste) = match_tracks_to_local("My Rock", &ext, &local);
        assert_eq!(report.total, 2);
        assert_eq!(report.matched_count, 1);
        assert_eq!(report.unmatched.len(), 1);
        assert_eq!(
            report.matched_tracks[0].matched_track.id, 11,
            "同曲应优先匹配 24-bit/96kHz FLAC 而非 MP3"
        );
        assert!(taste.iter().any(|t| t.artist_norm == "queen"));
    }
}
