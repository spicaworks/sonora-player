use crate::intelligence::smart_shuffle::norm_artist;
use crate::library::db::{TrackAcousticFeatures, TrackPlayStats, TrackRecord};
use chrono::Timelike;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DjVibe {
    Auto,
    LateNight,
    GalleryAfternoon,
    HighEnergy,
    HiddenGems,
    TasteBlend,
}

impl DjVibe {
    pub fn from_str_or_auto(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "late_night" => Self::LateNight,
            "gallery_afternoon" => Self::GalleryAfternoon,
            "high_energy" => Self::HighEnergy,
            "hidden_gems" => Self::HiddenGems,
            "taste_blend" => Self::TasteBlend,
            _ => Self::Auto,
        }
    }

    pub fn resolve_auto(self, hour: u32) -> Self {
        if self != Self::Auto {
            return self;
        }
        match hour {
            22..=23 | 0..=5 => Self::LateNight,
            6..=11 => Self::HighEnergy,
            12..=18 => Self::GalleryAfternoon,
            _ => Self::HiddenGems,
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::LateNight => "late_night",
            Self::GalleryAfternoon => "gallery_afternoon",
            Self::HighEnergy => "high_energy",
            Self::HiddenGems => "hidden_gems",
            Self::TasteBlend => "taste_blend",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "智能时段适配",
            Self::LateNight => "深夜暗房",
            Self::GalleryAfternoon => "午后画廊",
            Self::HighEnergy => "高能脉冲",
            Self::HiddenGems => "高解析遗珠",
            Self::TasteBlend => "Spotify 品味融合",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DjCuratedTrack {
    pub track: TrackRecord,
    pub reason_tag: String,
    pub bpm: Option<f32>,
    pub energy: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DjSet {
    pub vibe_resolved: String,
    pub vibe_label: String,
    pub headline: String,
    pub intro_script: String,
    pub used_llm: bool,
    pub tracks: Vec<DjCuratedTrack>,
}

/// 从本地曲库策划一组 4~5 首情绪连贯、无损直通的私人 DJ Set
pub fn curate_dj_set(
    all_tracks: &[TrackRecord],
    features: &HashMap<i64, TrackAcousticFeatures>,
    history: &HashMap<i64, TrackPlayStats>,
    spotify_taste: &HashMap<String, f32>,
    requested_vibe: DjVibe,
    exclude_ids: &HashSet<i64>,
    seed: u64,
) -> Result<DjSet, String> {
    if all_tracks.is_empty() {
        return Err("本地曲库暂无曲目，请先添加音乐目录或拖入无损音频".to_string());
    }

    let hour = chrono::Local::now().hour();
    let vibe = requested_vibe.resolve_auto(hour);
    let desired_count = all_tracks.len().min(5);

    // 1. 按所选氛围给所有候选曲目评分
    let mut scored: Vec<(&TrackRecord, f32, String)> = all_tracks
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let feat = features.get(&t.id);
            let stats = history.get(&t.id);
            let (mut s, tag) = score_for_vibe(t, feat, stats, spotify_taste, vibe);
            if exclude_ids.contains(&t.id) {
                s -= 0.75; // 切换“换个氛围”时尽量避开上一组曲目
            }
            // 微量随机扰动保证每次重新策划都有新鲜变化
            let j = (((seed.wrapping_add(i as u64).wrapping_mul(6364136223846793005)) >> 42)
                as f32
                / 4194304.0)
                * 0.14;
            (t, s + j, tag)
        })
        .collect();

    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    // 2. 贪心选取并保证同艺人不连续、声学能量平滑过渡
    let mut selected: Vec<(&TrackRecord, String)> = Vec::with_capacity(desired_count);
    let mut used_artists: HashSet<String> = HashSet::new();

    for (cand, _score, tag) in &scored {
        if selected.len() >= desired_count {
            break;
        }
        let art = norm_artist(&cand.artist);
        if used_artists.contains(&art) && scored.len() > desired_count * 2 {
            continue;
        }
        used_artists.insert(art);
        selected.push((*cand, tag.clone()));
    }

    // 曲库艺人较少时兜底补齐
    if selected.len() < desired_count {
        let picked_ids: HashSet<i64> = selected.iter().map(|(t, _)| t.id).collect();
        for (cand, _, tag) in &scored {
            if selected.len() >= desired_count {
                break;
            }
            if !picked_ids.contains(&cand.id) {
                selected.push((*cand, tag.clone()));
            }
        }
    }

    // 按 BPM/能量轻微排序使整组 Set 过渡自然（先缓后扬或平稳流淌）
    selected.sort_by(|(a, _), (b, _)| {
        let ea = features.get(&a.id).map(|f| f.energy).unwrap_or(0.5);
        let eb = features.get(&b.id).map(|f| f.energy).unwrap_or(0.5);
        ea.partial_cmp(&eb).unwrap_or(std::cmp::Ordering::Equal)
    });

    let curated_tracks: Vec<DjCuratedTrack> = selected
        .into_iter()
        .map(|(t, reason_tag)| {
            let feat = features.get(&t.id);
            DjCuratedTrack {
                track: t.clone(),
                reason_tag,
                bpm: feat.map(|f| f.bpm),
                energy: feat.map(|f| f.energy),
            }
        })
        .collect();

    let (headline, intro_script) = build_local_dj_script(vibe, &curated_tracks);

    Ok(DjSet {
        vibe_resolved: vibe.as_key().to_string(),
        vibe_label: vibe.label().to_string(),
        headline,
        intro_script,
        used_llm: false,
        tracks: curated_tracks,
    })
}

fn score_for_vibe(
    t: &TrackRecord,
    feat: Option<&TrackAcousticFeatures>,
    stats: Option<&TrackPlayStats>,
    spotify_taste: &HashMap<String, f32>,
    vibe: DjVibe,
) -> (f32, String) {
    let energy = feat.map(|f| f.energy).unwrap_or(0.48);
    let warmth = feat.map(|f| f.warmth).unwrap_or(0.45);
    let bpm = feat.map(|f| f.bpm).unwrap_or(100.0);
    let dr = feat.map(|f| f.dynamic_range).unwrap_or(0.55);
    let is_hires = t.bit_depth >= 24 || t.bit_depth == 1;
    let skip_pen = stats.map(|s| (s.skip_count as f32 * 0.25).min(0.9)).unwrap_or(0.0);
    let play_cnt = stats.map(|s| s.play_count).unwrap_or(0);
    let taste_w = spotify_taste
        .get(&norm_artist(&t.artist))
        .or_else(|| spotify_taste.get(&norm_artist(&t.album_artist)))
        .copied()
        .unwrap_or(0.0);

    let (base, tag) = match vibe {
        DjVibe::LateNight | DjVibe::Auto => {
            let s = (1.0 - energy) * 0.45 + warmth * 0.35 + dr * 0.20 + if bpm <= 105.0 { 0.15 } else { 0.0 };
            let label = if warmth > 0.55 { "温润暗调 · 适合夜深静听" } else { "低噪宽动态 · 深夜直通" };
            (s, label.to_string())
        }
        DjVibe::GalleryAfternoon => {
            let mid_energy = 1.0 - (energy - 0.50).abs() * 2.0;
            let s = mid_energy * 0.45 + dr * 0.30 + (if is_hires { 0.25 } else { 0.05 });
            let label = if is_hires { "高解析画廊精选" } else { "平衡从容的午后律动" };
            (s, label.to_string())
        }
        DjVibe::HighEnergy => {
            let bpm_boost = ((bpm - 95.0) / 50.0).clamp(0.0, 0.4);
            let s = energy * 0.60 + bpm_boost + taste_w * 0.20;
            let label = if bpm >= 115.0 {
                format!("高能节拍 {:.0} BPM", bpm)
            } else {
                "饱满声压 · 瞬间提神".to_string()
            };
            (s, label)
        }
        DjVibe::HiddenGems => {
            let unplayed_boost = if play_cnt == 0 { 0.55 } else { (0.3 / (play_cnt as f32 + 1.0)).min(0.3) };
            let hires_boost = if t.bit_depth == 1 {
                0.45
            } else if t.bit_depth >= 24 {
                0.35
            } else {
                0.05
            };
            let label = if play_cnt == 0 && is_hires {
                "尚未常听的高解析遗珠"
            } else if is_hires {
                "原生 Hi-Res 藏品重温"
            } else {
                "曲库尘封好歌"
            };
            (unplayed_boost + hires_boost + dr * 0.2, label.to_string())
        }
        DjVibe::TasteBlend => {
            let s = taste_w * 0.65 + (if is_hires { 0.25 } else { 0.05 }) + energy * 0.15;
            let label = if taste_w > 0.1 {
                "匹配你的 Spotify 艺人品味"
            } else {
                "延展至同脉络本地无损"
            };
            (s, label.to_string())
        }
    };

    (base - skip_pen, tag)
}

fn build_local_dj_script(vibe: DjVibe, tracks: &[DjCuratedTrack]) -> (String, String) {
    let first = &tracks[0].track;
    let spec = if first.bit_depth == 1 {
        first.format.clone()
    } else {
        format!("{}-bit/{:.1}kHz {}", first.bit_depth, first.sample_rate as f64 / 1000.0, first.format)
    };
    let artist_list: Vec<String> = tracks
        .iter()
        .take(3)
        .map(|c| c.track.artist.clone())
        .collect();
    let artists_joined = artist_list.join("、");

    match vibe {
        DjVibe::LateNight | DjVibe::Auto => (
            "深夜暗房 · 保留宽广动态与柔和低频的私藏时刻".to_string(),
            format!(
                "夜色沉静，为你串联了这组 {n} 首作品，由 {artists_joined} 带来温润细腻的声场。首曲先从 {artist} 的《{title}》（{spec}）缓缓铺开，全程通过 WASAPI 独占无损直通送往你的解码器。",
                n = tracks.len(),
                artist = first.artist,
                title = first.title
            ),
        ),
        DjVibe::GalleryAfternoon => (
            "午后画廊 · 均衡质感与高解析母带精选".to_string(),
            format!(
                "为你挑选了一组适合沉浸工作或小憩的画廊曲目，集结 {artists_joined} 等作品。我们从《{title}》（{spec}）开始，让每件乐器的结像在干净的背景里自然展开。",
                title = first.title
            ),
        ),
        DjVibe::HighEnergy => (
            "高能脉冲 · 鲜明律动与充沛瞬态响应".to_string(),
            format!(
                "需要唤醒感官的时刻，这组由 {artists_joined} 领衔的高能选曲已经就绪。第一声由《{title}》（{spec}）拉开序幕，节奏逐步推进，随时可以调高耳放旋钮。",
                title = first.title
            ),
        ),
        DjVibe::HiddenGems => (
            "高解析遗珠 · 发掘本地硬盘里被忽略的好声音".to_string(),
            format!(
                "翻阅你的本地唱片架，这 {n} 首极少被点播的高规格曲目值得重新被听见。先听 {artist} 的《{title}》（{spec}），感受母带原始细节。",
                n = tracks.len(),
                artist = first.artist,
                title = first.title
            ),
        ),
        DjVibe::TasteBlend => (
            "Spotify 品味融合 · 用无损本地母带重现你的热爱".to_string(),
            format!(
                "结合你在 Spotify 收藏的艺人品味，从本地曲库中抽选了 {artists_joined} 的无损版本组成这组 Set。首曲《{title}》将以 {spec} Bit-Perfect 原生直通呈现。",
                title = first.title
            ),
        ),
    }
}

/// 可选：若用户在配置中填入 OpenAI 兼容 LLM 端点，异步请求 1 句个性化串场导赏，超时或失败自动回退本地文案
pub async fn polish_dj_script_with_llm(
    endpoint: &str,
    model: &str,
    api_key: Option<&str>,
    set: &mut DjSet,
) {
    let ep = endpoint.trim().trim_end_matches('/');
    let mdl = model.trim();
    if ep.is_empty() || mdl.is_empty() {
        return;
    }

    let url = if ep.ends_with("/chat/completions") {
        ep.to_string()
    } else {
        format!("{ep}/chat/completions")
    };

    let track_summary: String = set
        .tracks
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{}. {} - 《{}》({})", i + 1, c.track.artist, c.track.title, c.track.format))
        .collect::<Vec<_>>()
        .join("; ");

    let prompt = format!(
        "你是高保真音乐电台 Sonora 的私人 AI DJ。当前主题是「{}」。本轮连播曲目：{}。请用优雅克制、有发烧唱片审美的简体中文写一段不超过 85 字的开场串场词，不要用表情符号，只输出正文。",
        set.vibe_label, track_summary
    );

    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
    else {
        return;
    };

    let mut req = client.post(&url).json(&serde_json::json!({
        "model": mdl,
        "messages": [
            { "role": "user", "content": prompt }
        ],
        "temperature": 0.7,
        "max_tokens": 180
    }));
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        req = req.bearer_auth(key);
    }

    if let Ok(resp) = req.send().await {
        if resp.status().is_success() {
            if let Ok(json) = resp.json::<serde_json::Value>().await {
                if let Some(text) = json["choices"][0]["message"]["content"].as_str() {
                    let clean = text.trim();
                    if !clean.is_empty() {
                        set.intro_script = clean.to_string();
                        set.used_llm = true;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dj_curation_and_vibe_switching() {
        let tracks: Vec<TrackRecord> = (1..=8)
            .map(|i| TrackRecord {
                id: i,
                file_path: format!("C:\\music\\t{i}.flac"),
                cue_path: None,
                cue_track_no: 0,
                start_ms: 0,
                end_ms: None,
                title: format!("Piece {i}"),
                artist: format!("Artist {i}"),
                album_artist: format!("Artist {i}"),
                album: format!("Album {i}"),
                track_no: i as u32,
                disc_no: 1,
                year: Some(2024),
                genre: None,
                duration_ms: 210_000,
                format: if i % 2 == 0 { "DSD64".into() } else { "FLAC".into() },
                sample_rate: if i % 2 == 0 { 2_822_400 } else { 96_000 },
                bit_depth: if i % 2 == 0 { 1 } else { 24 },
                channels: 2,
                bitrate_kbps: 2400,
                file_size: 1000,
                file_mtime: 0,
                cover_hash: None,
                folder_dir: "C:\\music".into(),
            })
            .collect();

        let set1 = curate_dj_set(
            &tracks,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            DjVibe::HiddenGems,
            &HashSet::new(),
            101,
        )
        .unwrap();

        assert_eq!(set1.tracks.len(), 5);
        assert_eq!(set1.vibe_resolved, "hidden_gems");
        assert!(!set1.intro_script.is_empty());

        let exclude: HashSet<i64> = set1.tracks.iter().map(|c| c.track.id).collect();
        let set2 = curate_dj_set(
            &tracks,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            DjVibe::HighEnergy,
            &exclude,
            202,
        )
        .unwrap();
        assert_eq!(set2.tracks.len(), 5);
        // 排除了上一组曲目后至少引入了未播的其余 3 首
        let overlap = set2
            .tracks
            .iter()
            .filter(|c| exclude.contains(&c.track.id))
            .count();
        assert!(overlap <= 2, "换个氛围应尽量切换新曲目，实际重叠 {overlap}");
    }
}
