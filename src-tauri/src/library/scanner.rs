use crate::audio::dsd;
use crate::library::cue::parse_cue_file;
use crate::library::db::{LibraryDb, TrackRecord, UpsertTrack};
use image::imageops::FilterType;
use image::ImageFormat;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use walkdir::WalkDir;

const AUDIO_EXTS: &[&str] = &[
    "flac", "wav", "aiff", "aif", "m4a", "alac", "mp3", "aac", "ogg", "opus", "dsf", "dff",
    "ape", "tta", "tak", "wv",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanProgress {
    pub phase: String,
    pub scanned: usize,
    pub total: usize,
    pub current_file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanResult {
    pub tracks_indexed: usize,
    pub cue_tracks: usize,
    pub removed_missing: usize,
}

/// 扫描全部配置的音乐目录，同步写入 SQLite 与缓存封面
pub fn scan_folders<F>(
    db: &LibraryDb,
    covers_dir: &Path,
    folders: &[String],
    mut on_progress: F,
) -> Result<ScanResult, String>
where
    F: FnMut(ScanProgress),
{
    on_progress(ScanProgress {
        phase: "collecting".to_string(),
        scanned: 0,
        total: 0,
        current_file: "正在搜寻音频文件与 CUE 分轨...".to_string(),
    });

    let mut cue_files: Vec<PathBuf> = Vec::new();
    let mut audio_files: Vec<PathBuf> = Vec::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();

    for root in folders {
        let root_path = Path::new(root);
        if !root_path.exists() {
            continue;
        }
        for entry in WalkDir::new(root_path).follow_links(true).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let p = entry.path().to_path_buf();
            let canon = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
            if !seen_paths.insert(canon) {
                continue;
            }
            let ext = p
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if ext == "cue" {
                cue_files.push(p);
            } else if AUDIO_EXTS.contains(&ext.as_str()) {
                audio_files.push(p);
            }
        }
    }

    let mut folder_cover_cache: HashMap<PathBuf, Option<String>> = HashMap::new();
    let mut cue_referenced: HashSet<PathBuf> = HashSet::new();
    let mut batch: Vec<UpsertTrack> = Vec::new();
    let mut valid_keys: Vec<(String, i64)> = Vec::new();
    let mut cue_tracks_cnt = 0usize;

    let total_items = cue_files.len() + audio_files.len();
    let mut processed = 0usize;

    // 第一阶段：优先解析所有 CUE 分轨并登记母文件集合，防止整轨母文件重复入库
    for cue_path in &cue_files {
        processed += 1;
        on_progress(ScanProgress {
            phase: "scanning".to_string(),
            scanned: processed,
            total: total_items,
            current_file: cue_path.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string(),
        });

        if let Ok(sheet) = parse_cue_file(cue_path) {
            for ref_f in &sheet.referenced_files {
                cue_referenced.insert(ref_f.clone());
            }

            // 读取母文件技术规格与总时长
            let mut tech_cache: HashMap<PathBuf, AudioTechInfo> = HashMap::new();
            for ct in &sheet.tracks {
                let tech = tech_cache
                    .entry(ct.file_path.clone())
                    .or_insert_with(|| probe_audio_tech(&ct.file_path))
                    .clone();
                let cover_hash = resolve_cover_for_file(
                    &ct.file_path,
                    tech.embedded_cover.as_deref(),
                    covers_dir,
                    &mut folder_cover_cache,
                );
                let end_ms = ct.end_ms.or(Some(tech.duration_ms));
                let duration_ms = end_ms
                    .map(|e| e.saturating_sub(ct.start_ms))
                    .unwrap_or_else(|| tech.duration_ms.saturating_sub(ct.start_ms));

                let fp_str = ct.file_path.to_string_lossy().into_owned();
                let folder_dir = ct
                    .file_path
                    .parent()
                    .unwrap_or_else(|| Path::new(""))
                    .to_string_lossy()
                    .into_owned();
                let (file_size, file_mtime) = file_stat(&ct.file_path);

                valid_keys.push((fp_str.clone(), ct.track_no as i64));
                cue_tracks_cnt += 1;
                batch.push(UpsertTrack {
                    file_path: fp_str,
                    cue_path: Some(cue_path.to_string_lossy().into_owned()),
                    cue_track_no: ct.track_no as i64,
                    start_ms: ct.start_ms,
                    end_ms,
                    title: ct.title.clone(),
                    artist: ct.performer.clone(),
                    album_artist: sheet.album_performer.clone(),
                    album: sheet.album_title.clone(),
                    track_no: ct.track_no,
                    disc_no: 1,
                    year: sheet.year.or(tech.year),
                    genre: sheet.genre.clone().or(tech.genre.clone()),
                    duration_ms,
                    format: tech.format.clone(),
                    sample_rate: tech.sample_rate,
                    bit_depth: tech.bit_depth,
                    channels: tech.channels,
                    bitrate_kbps: tech.bitrate_kbps,
                    file_size,
                    file_mtime,
                    cover_hash,
                    folder_dir,
                });
            }
        }
    }

    // 第二阶段：扫描普通音频文件（跳过已被 CUE 托管的母文件）
    for audio_path in &audio_files {
        processed += 1;
        let canon = fs::canonicalize(audio_path).unwrap_or_else(|_| audio_path.clone());
        if cue_referenced.contains(&canon) {
            continue;
        }
        on_progress(ScanProgress {
            phase: "scanning".to_string(),
            scanned: processed,
            total: total_items,
            current_file: audio_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string(),
        });

        let item = build_track_from_audio_file(audio_path, covers_dir, &mut folder_cover_cache);
        valid_keys.push((item.file_path.clone(), item.cue_track_no));
        batch.push(item);
    }

    let tracks_indexed = batch.len();
    db.upsert_tracks_batch(&batch)?;
    let removed_missing = db.prune_missing_keys(&valid_keys)?;

    on_progress(ScanProgress {
        phase: "done".to_string(),
        scanned: total_items,
        total: total_items,
        current_file: String::new(),
    });

    Ok(ScanResult {
        tracks_indexed,
        cue_tracks: cue_tracks_cnt,
        removed_missing,
    })
}

/// 将拖放进窗口的本地文件或文件夹即时解析入库并返回 TrackRecord 列表
pub fn import_paths_to_tracks(
    db: &LibraryDb,
    covers_dir: &Path,
    paths: &[String],
) -> Result<Vec<TrackRecord>, String> {
    let mut cue_files: Vec<PathBuf> = Vec::new();
    let mut audio_files: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    for raw in paths {
        let p = PathBuf::from(raw);
        if p.is_dir() {
            for entry in WalkDir::new(&p).follow_links(true).into_iter().flatten() {
                if !entry.file_type().is_file() {
                    continue;
                }
                let ep = entry.path().to_path_buf();
                let canon = fs::canonicalize(&ep).unwrap_or_else(|_| ep.clone());
                if !seen.insert(canon) {
                    continue;
                }
                let ext = ep
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                if ext == "cue" {
                    cue_files.push(ep);
                } else if AUDIO_EXTS.contains(&ext.as_str()) {
                    audio_files.push(ep);
                }
            }
        } else if p.is_file() {
            let canon = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
            if !seen.insert(canon) {
                continue;
            }
            let ext = p
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if ext == "cue" {
                cue_files.push(p);
            } else if AUDIO_EXTS.contains(&ext.as_str()) {
                audio_files.push(p);
            }
        }
    }

    let mut folder_cover_cache = HashMap::new();
    let mut cue_ref = HashSet::new();
    let mut items = Vec::new();

    for cue_path in &cue_files {
        if let Ok(sheet) = parse_cue_file(cue_path) {
            for r in &sheet.referenced_files {
                cue_ref.insert(r.clone());
            }
            for ct in &sheet.tracks {
                let tech = probe_audio_tech(&ct.file_path);
                let cover_hash = resolve_cover_for_file(
                    &ct.file_path,
                    tech.embedded_cover.as_deref(),
                    covers_dir,
                    &mut folder_cover_cache,
                );
                let end_ms = ct.end_ms.or(Some(tech.duration_ms));
                let duration_ms = end_ms
                    .map(|e| e.saturating_sub(ct.start_ms))
                    .unwrap_or_else(|| tech.duration_ms.saturating_sub(ct.start_ms));
                let (file_size, file_mtime) = file_stat(&ct.file_path);
                items.push(UpsertTrack {
                    file_path: ct.file_path.to_string_lossy().into_owned(),
                    cue_path: Some(cue_path.to_string_lossy().into_owned()),
                    cue_track_no: ct.track_no as i64,
                    start_ms: ct.start_ms,
                    end_ms,
                    title: ct.title.clone(),
                    artist: ct.performer.clone(),
                    album_artist: sheet.album_performer.clone(),
                    album: sheet.album_title.clone(),
                    track_no: ct.track_no,
                    disc_no: 1,
                    year: sheet.year.or(tech.year),
                    genre: sheet.genre.clone().or(tech.genre.clone()),
                    duration_ms,
                    format: tech.format,
                    sample_rate: tech.sample_rate,
                    bit_depth: tech.bit_depth,
                    channels: tech.channels,
                    bitrate_kbps: tech.bitrate_kbps,
                    file_size,
                    file_mtime,
                    cover_hash,
                    folder_dir: ct
                        .file_path
                        .parent()
                        .unwrap_or_else(|| Path::new(""))
                        .to_string_lossy()
                        .into_owned(),
                });
            }
        }
    }

    for ap in &audio_files {
        let canon = fs::canonicalize(ap).unwrap_or_else(|_| ap.clone());
        if cue_ref.contains(&canon) {
            continue;
        }
        items.push(build_track_from_audio_file(
            ap,
            covers_dir,
            &mut folder_cover_cache,
        ));
    }

    if items.is_empty() {
        return Ok(Vec::new());
    }
    let ids = db.upsert_tracks_batch(&items)?;
    db.get_tracks_by_ids(&ids)
}

#[derive(Clone)]
struct AudioTechInfo {
    title: Option<String>,
    artist: Option<String>,
    album_artist: Option<String>,
    album: Option<String>,
    track_no: Option<u32>,
    disc_no: Option<u32>,
    year: Option<i32>,
    genre: Option<String>,
    duration_ms: u64,
    format: String,
    sample_rate: u32,
    bit_depth: u32,
    channels: u16,
    bitrate_kbps: u32,
    embedded_cover: Option<Vec<u8>>,
}

fn build_track_from_audio_file(
    path: &Path,
    covers_dir: &Path,
    folder_cover_cache: &mut HashMap<PathBuf, Option<String>>,
) -> UpsertTrack {
    let tech = probe_audio_tech(path);
    let cover_hash = resolve_cover_for_file(
        path,
        tech.embedded_cover.as_deref(),
        covers_dir,
        folder_cover_cache,
    );
    let (file_size, file_mtime) = file_stat(path);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("未知曲目")
        .to_string();
    let folder_dir = path
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .to_string_lossy()
        .into_owned();
    let folder_name = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("本地专辑")
        .to_string();

    let artist = tech
        .artist
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "未知艺术家".to_string());
    let album_artist = tech
        .album_artist
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| artist.clone());
    let album = tech
        .album
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(folder_name);

    UpsertTrack {
        file_path: path.to_string_lossy().into_owned(),
        cue_path: None,
        cue_track_no: 0,
        start_ms: 0,
        end_ms: None,
        title: tech.title.filter(|s| !s.trim().is_empty()).unwrap_or(stem),
        artist,
        album_artist,
        album,
        track_no: tech.track_no.unwrap_or(0),
        disc_no: tech.disc_no.unwrap_or(1),
        year: tech.year,
        genre: tech.genre,
        duration_ms: tech.duration_ms,
        format: tech.format,
        sample_rate: tech.sample_rate,
        bit_depth: tech.bit_depth,
        channels: tech.channels,
        bitrate_kbps: tech.bitrate_kbps,
        file_size,
        file_mtime,
        cover_hash,
        folder_dir,
    }
}

fn probe_audio_tech(path: &Path) -> AudioTechInfo {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if ext == "dsf" || ext == "dff" {
        if let Ok(dm) = dsd::probe_dsd_metadata(path) {
            return AudioTechInfo {
                title: dm.title,
                artist: dm.artist,
                album_artist: dm.album_artist,
                album: dm.album,
                track_no: dm.track_no,
                disc_no: Some(1),
                year: dm.year,
                genre: None,
                duration_ms: dm.duration_ms,
                format: dm.format_name,
                sample_rate: dm.dsd_sample_rate,
                bit_depth: 1,
                channels: dm.channels,
                bitrate_kbps: (dm.dsd_sample_rate / 1000) * dm.channels as u32,
                embedded_cover: dm.cover_data,
            };
        }
    }

    let default_fmt = match ext.as_str() {
        "flac" => "FLAC",
        "wav" => "WAV",
        "aiff" | "aif" => "AIFF",
        "m4a" | "alac" => "ALAC/AAC",
        "mp3" => "MP3",
        "ogg" => "OGG",
        "opus" => "OPUS",
        "dsf" | "dff" => "DSD",
        "ape" => "APE",
        "tta" => "TTA",
        "tak" => "TAK",
        "wv" => "WAVPACK",
        _ => "AUDIO",
    }
    .to_string();

    let native_hdr = match ext.as_str() {
        "tta" => probe_tta_header(path),
        "tak" => probe_tak_header(path),
        _ => None,
    };

    if let Ok(tagged) = Probe::open(path).and_then(|p| p.read()) {
        let props = tagged.properties();
        let mut duration_ms = props.duration().as_millis() as u64;
        let mut sample_rate = props.sample_rate().unwrap_or(44_100);
        let mut bit_depth = props.bit_depth().map(|b| b as u32).unwrap_or(16);
        let mut channels = props.channels().map(|c| c as u16).unwrap_or(2);
        let mut bitrate_kbps = props.audio_bitrate().unwrap_or(0);

        if let Some((hdr_dur, hdr_sr, hdr_bd, hdr_ch, hdr_br)) = native_hdr {
            if duration_ms == 0 && hdr_dur > 0 {
                duration_ms = hdr_dur;
            }
            if props.sample_rate().is_none() && hdr_sr > 0 {
                sample_rate = hdr_sr;
            }
            if props.bit_depth().is_none() && hdr_bd > 0 {
                bit_depth = hdr_bd;
            }
            if props.channels().is_none() && hdr_ch > 0 {
                channels = hdr_ch;
            }
            if bitrate_kbps == 0 && hdr_br > 0 {
                bitrate_kbps = hdr_br;
            }
        }

        let mut info = AudioTechInfo {
            title: None,
            artist: None,
            album_artist: None,
            album: None,
            track_no: None,
            disc_no: None,
            year: None,
            genre: None,
            duration_ms,
            format: if ext == "m4a" && props.bit_depth().is_some() {
                "ALAC".to_string()
            } else {
                default_fmt
            },
            sample_rate,
            bit_depth,
            channels,
            bitrate_kbps,
            embedded_cover: None,
        };

        for tag in tagged.tags() {
            if info.title.is_none() {
                info.title = tag.title().map(|s| s.into_owned());
            }
            if info.artist.is_none() {
                info.artist = tag.artist().map(|s| s.into_owned());
            }
            if info.album_artist.is_none() {
                info.album_artist = tag
                    .get_string(&ItemKey::AlbumArtist)
                    .map(|s| s.to_string());
            }
            if info.album.is_none() {
                info.album = tag.album().map(|s| s.into_owned());
            }
            if info.track_no.is_none() {
                info.track_no = tag.track();
            }
            if info.disc_no.is_none() {
                info.disc_no = tag.disk();
            }
            if info.year.is_none() {
                info.year = tag.year().map(|y| y as i32);
            }
            if info.genre.is_none() {
                info.genre = tag.genre().map(|s| s.into_owned());
            }
            if info.embedded_cover.is_none() {
                if let Some(pic) = tag.pictures().first() {
                    info.embedded_cover = Some(pic.data().to_vec());
                }
            }
        }
        return info;
    }

    if let Some((duration_ms, sample_rate, bit_depth, channels, bitrate_kbps)) = native_hdr {
        return AudioTechInfo {
            title: None,
            artist: None,
            album_artist: None,
            album: None,
            track_no: None,
            disc_no: None,
            year: None,
            genre: None,
            duration_ms,
            format: default_fmt,
            sample_rate,
            bit_depth,
            channels,
            bitrate_kbps,
            embedded_cover: None,
        };
    }

    AudioTechInfo {
        title: None,
        artist: None,
        album_artist: None,
        album: None,
        track_no: None,
        disc_no: None,
        year: None,
        genre: None,
        duration_ms: 0,
        format: default_fmt,
        sample_rate: 44_100,
        bit_depth: 16,
        channels: 2,
        bitrate_kbps: 0,
        embedded_cover: None,
    }
}

/// 解析 True Audio (TTA1) 二进制文件头（自动跳过前导 ID3v2 标签），返回 (duration_ms, sample_rate, bit_depth, channels, bitrate_kbps)
fn probe_tta_header(path: &Path) -> Option<(u64, u32, u32, u16, u32)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = fs::File::open(path).ok()?;
    let file_size = f.metadata().ok()?.len();
    let mut prefix = [0u8; 10];
    f.read_exact(&mut prefix).ok()?;
    let mut offset = 0u64;
    if &prefix[0..3] == b"ID3" {
        let tag_size = (((prefix[6] & 0x7F) as u64) << 21)
            | (((prefix[7] & 0x7F) as u64) << 14)
            | (((prefix[8] & 0x7F) as u64) << 7)
            | ((prefix[9] & 0x7F) as u64);
        let footer = if (prefix[5] & 0x10) != 0 { 10 } else { 0 };
        offset = 10 + tag_size + footer;
    }
    f.seek(SeekFrom::Start(offset)).ok()?;
    let mut hdr = [0u8; 22];
    f.read_exact(&mut hdr).ok()?;
    if &hdr[0..4] != b"TTA1" {
        return None;
    }
    let channels = u16::from_le_bytes([hdr[6], hdr[7]]);
    let bit_depth = u16::from_le_bytes([hdr[8], hdr[9]]) as u32;
    let sample_rate = u32::from_le_bytes([hdr[10], hdr[11], hdr[12], hdr[13]]);
    let total_samples = u32::from_le_bytes([hdr[14], hdr[15], hdr[16], hdr[17]]) as u64;
    if sample_rate == 0 || channels == 0 {
        return None;
    }
    let duration_ms = total_samples.saturating_mul(1000) / sample_rate as u64;
    let bitrate_kbps = if duration_ms > 0 {
        ((file_size as u128 * 8) / duration_ms as u128) as u32
    } else {
        0
    };
    Some((duration_ms, sample_rate, bit_depth, channels, bitrate_kbps))
}

/// 解析 Tom's lossless Audio Kompressor (TAK) 二进制文件头 StreamInfo 块，返回 (duration_ms, sample_rate, bit_depth, channels, bitrate_kbps)
fn probe_tak_header(path: &Path) -> Option<(u64, u32, u32, u16, u32)> {
    use std::io::Read;
    let mut f = fs::File::open(path).ok()?;
    let file_size = f.metadata().ok()?.len();
    let mut buf = [0u8; 128];
    let n = f.read(&mut buf).ok()?;
    if n < 18 || &buf[0..4] != b"tBaK" {
        return None;
    }
    let mut pos = 4usize;
    while pos + 4 <= n {
        let block_id = buf[pos] & 0x7F;
        let block_size =
            (buf[pos + 1] as usize) | ((buf[pos + 2] as usize) << 8) | ((buf[pos + 3] as usize) << 16);
        let payload_start = pos + 4;
        if block_id == 1 && block_size >= 10 && payload_start + 10 <= n {
            let mut le16 = [0u8; 16];
            le16[..10].copy_from_slice(&buf[payload_start..payload_start + 10]);
            let v = u128::from_le_bytes(le16);
            let total_samples = ((v >> 14) & ((1u128 << 35) - 1)) as u64;
            let sample_rate = (((v >> 52) & ((1u128 << 18) - 1)) as u32) + 6000;
            let bit_depth = (((v >> 70) & 0x1F) as u32) + 8;
            let channels = (((v >> 75) & 0x0F) as u16) + 1;
            if sample_rate == 0 || channels == 0 {
                return None;
            }
            let duration_ms = total_samples.saturating_mul(1000) / sample_rate as u64;
            let bitrate_kbps = if duration_ms > 0 {
                ((file_size as u128 * 8) / duration_ms as u128) as u32
            } else {
                0
            };
            return Some((duration_ms, sample_rate, bit_depth, channels, bitrate_kbps));
        }
        if block_id == 0 {
            break;
        }
        pos = payload_start.saturating_add(block_size);
    }
    None
}

fn resolve_cover_for_file(
    audio_path: &Path,
    embedded: Option<&[u8]>,
    covers_dir: &Path,
    folder_cache: &mut HashMap<PathBuf, Option<String>>,
) -> Option<String> {
    if let Some(bytes) = embedded {
        if let Some(hash) = save_cover_variants(bytes, covers_dir) {
            return Some(hash);
        }
    }

    let dir = audio_path.parent()?.to_path_buf();
    if let Some(cached) = folder_cache.get(&dir) {
        return cached.clone();
    }

    let candidate_names = [
        "cover.jpg",
        "cover.jpeg",
        "cover.png",
        "cover.webp",
        "folder.jpg",
        "folder.jpeg",
        "folder.png",
        "front.jpg",
        "front.png",
        "album.jpg",
        "album.png",
    ];
    let mut found_hash = None;
    for name in candidate_names {
        let p = dir.join(name);
        if p.is_file() {
            if let Ok(bytes) = fs::read(&p) {
                found_hash = save_cover_variants(&bytes, covers_dir);
                if found_hash.is_some() {
                    break;
                }
            }
        }
    }
    folder_cache.insert(dir, found_hash.clone());
    found_hash
}

fn save_cover_variants(raw_bytes: &[u8], covers_dir: &Path) -> Option<String> {
    let mut hasher = Sha256::new();
    hasher.update(raw_bytes);
    let hash = format!("{:x}", hasher.finalize())[..24].to_string();

    let full_path = covers_dir.join(format!("{hash}_full.jpg"));
    let thumb_path = covers_dir.join(format!("{hash}_thumb.jpg"));
    if full_path.is_file() && thumb_path.is_file() {
        return Some(hash);
    }

    let img = image::load_from_memory(raw_bytes).ok()?;
    let (w, h) = (img.width(), img.height());

    if !full_path.is_file() {
        let full_img = if w > 1000 || h > 1000 {
            img.resize(1000, 1000, FilterType::Lanczos3)
        } else {
            img.clone()
        };
        let mut out = Cursor::new(Vec::new());
        if full_img
            .to_rgb8()
            .write_to(&mut out, ImageFormat::Jpeg)
            .is_ok()
        {
            let _ = fs::write(&full_path, out.into_inner());
        }
    }

    if !thumb_path.is_file() {
        let thumb_img = if w > 360 || h > 360 {
            img.resize(360, 360, FilterType::Lanczos3)
        } else {
            img
        };
        let mut out = Cursor::new(Vec::new());
        if thumb_img
            .to_rgb8()
            .write_to(&mut out, ImageFormat::Jpeg)
            .is_ok()
        {
            let _ = fs::write(&thumb_path, out.into_inner());
        }
    }

    Some(hash)
}

fn file_stat(path: &Path) -> (u64, i64) {
    match fs::metadata(path) {
        Ok(m) => {
            let size = m.len();
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            (size, mtime)
        }
        Err(_) => (0, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn test_scanner_cue_deduplication_and_queries() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("sonora_scan_{nanos}"));
        let album_dir = root.join("JazzAlbum");
        let covers_dir = root.join("_covers");
        fs::create_dir_all(&album_dir).unwrap();
        fs::create_dir_all(&covers_dir).unwrap();

        let wav_path = album_dir.join("disc.wav");
        {
            let mut f = File::create(&wav_path).unwrap();
            let samples = 44_100 * 4 * 2; // 4 秒立体声 16bit
            let data_bytes = (samples * 2) as u32;
            f.write_all(b"RIFF").unwrap();
            f.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
            f.write_all(b"WAVEfmt ").unwrap();
            f.write_all(&16u32.to_le_bytes()).unwrap();
            f.write_all(&1u16.to_le_bytes()).unwrap();
            f.write_all(&2u16.to_le_bytes()).unwrap();
            f.write_all(&44_100u32.to_le_bytes()).unwrap();
            f.write_all(&(44_100u32 * 4).to_le_bytes()).unwrap();
            f.write_all(&4u16.to_le_bytes()).unwrap();
            f.write_all(&16u16.to_le_bytes()).unwrap();
            f.write_all(b"data").unwrap();
            f.write_all(&data_bytes.to_le_bytes()).unwrap();
            f.write_all(&vec![0u8; data_bytes as usize]).unwrap();
        }

        let cue_path = album_dir.join("disc.cue");
        fs::write(
            &cue_path,
            "PERFORMER \"Bill Evans\"\nTITLE \"Waltz for Debby\"\nFILE \"disc.wav\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"My Foolish Heart\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Waltz for Debby\"\n    INDEX 01 00:02:00\n",
        )
        .unwrap();

        let db = LibraryDb::open(&root.join("lib.db")).unwrap();
        let res = scan_folders(
            &db,
            &covers_dir,
            &[root.to_string_lossy().into_owned()],
            |_| {},
        )
        .unwrap();

        // 母文件 disc.wav 必须被去重，只索引 2 条 CUE 分轨
        assert_eq!(res.tracks_indexed, 2);
        assert_eq!(res.cue_tracks, 2);

        let albums = db.get_albums(None).unwrap();
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].album, "Waltz for Debby");

        let tree = db
            .get_folder_tree(&[root.to_string_lossy().into_owned()])
            .unwrap();
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].track_count, 2);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_native_tta_and_tak_header_probe_if_present() {
        let stage = std::env::var_os("SONORA_TEST_AUDIO_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("sonora_orig_test"));
        let tta = stage.join("sample.tta");
        if tta.is_file() {
            let info = probe_audio_tech(&tta);
            assert_eq!(info.format, "TTA");
            assert!(info.sample_rate > 0);
            assert!(info.bit_depth > 0);
            assert!(info.channels > 0);
            assert!(info.duration_ms > 0);
        }
        let tak = stage.join("sample.tak");
        if tak.is_file() {
            let info = probe_audio_tech(&tak);
            assert_eq!(info.format, "TAK");
            assert!(info.sample_rate > 0);
            assert!(info.bit_depth > 0);
            assert!(info.channels > 0);
            assert!(info.duration_ms > 0);
        }
    }
}
