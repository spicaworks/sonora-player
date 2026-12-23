use crate::library::db::{TrackAcousticFeatures, TrackPlayStats, TrackRecord};
use std::collections::HashMap;

/// 智能随机（Smart Shuffle）：结合声学平滑、新鲜度、防艺人扎堆、跳过惩罚与 Spotify 品味加权选歌
pub fn pick_next_smart_track(
    queue: &[TrackRecord],
    current_index: usize,
    recent_ids: &[i64],
    features: &HashMap<i64, TrackAcousticFeatures>,
    history: &HashMap<i64, TrackPlayStats>,
    spotify_taste: &HashMap<String, f32>,
    rng_seed: u64,
) -> Option<usize> {
    if queue.len() <= 1 {
        return None;
    }

    let current = &queue[current_index];
    let cur_feat = features.get(&current.id);
    let cur_artist_norm = norm_artist(&current.artist);

    let mut best_idx = None;
    let mut best_score = f32::NEG_INFINITY;

    for (idx, cand) in queue.iter().enumerate() {
        if idx == current_index {
            continue;
        }

        let score = score_candidate(
            cand,
            cur_feat,
            &cur_artist_norm,
            recent_ids,
            features.get(&cand.id),
            history.get(&cand.id),
            spotify_taste,
            rng_seed ^ ((idx as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
        );

        if score > best_score {
            best_score = score;
            best_idx = Some(idx);
        }
    }

    best_idx
}

/// 当队列已全部播完时，从本地曲库挑选 1 首声学与品味最契合的“✨ 智能推荐”曲目无缝续播
pub fn pick_discovery_track(
    all_library: &[TrackRecord],
    current: &TrackRecord,
    recent_ids: &[i64],
    features: &HashMap<i64, TrackAcousticFeatures>,
    history: &HashMap<i64, TrackPlayStats>,
    spotify_taste: &HashMap<String, f32>,
    rng_seed: u64,
) -> Option<TrackRecord> {
    let cur_feat = features.get(&current.id);
    let cur_artist_norm = norm_artist(&current.artist);

    let mut best_track: Option<&TrackRecord> = None;
    let mut best_score = f32::NEG_INFINITY;

    for (idx, cand) in all_library.iter().enumerate() {
        if cand.id == current.id {
            continue;
        }
        // 避免刚播过的曲目立刻作为智能推荐再插入
        if recent_ids.iter().rev().take(12).any(|&id| id == cand.id) {
            continue;
        }

        let mut score = score_candidate(
            cand,
            cur_feat,
            &cur_artist_norm,
            recent_ids,
            features.get(&cand.id),
            history.get(&cand.id),
            spotify_taste,
            rng_seed ^ ((idx as u64 + 17).wrapping_mul(0xBF58_476D_1CE4_E5B9)),
        );

        // 稍微偏爱高解析规格与久未播曲目
        if cand.bit_depth >= 24 || cand.bit_depth == 1 {
            score += 0.08;
        }

        if score > best_score {
            best_score = score;
            best_track = Some(cand);
        }
    }

    best_track.cloned()
}

#[allow(clippy::too_many_arguments)]
fn score_candidate(
    cand: &TrackRecord,
    cur_feat: Option<&TrackAcousticFeatures>,
    cur_artist_norm: &str,
    recent_ids: &[i64],
    cand_feat: Option<&TrackAcousticFeatures>,
    stats: Option<&TrackPlayStats>,
    spotify_taste: &HashMap<String, f32>,
    seed: u64,
) -> f32 {
    // 1. 声学连续性（0.0 ~ 1.0，权重 0.42）
    let acoustic_score = match (cur_feat, cand_feat) {
        (Some(cf), Some(nf)) => {
            let bpm_diff = (cf.bpm - nf.bpm).abs();
            // 同时兼容半拍/倍拍自然过渡
            let half_diff = (cf.bpm - nf.bpm * 0.5).abs().min((cf.bpm * 0.5 - nf.bpm).abs());
            let effective_bpm_diff = bpm_diff.min(half_diff);
            let bpm_sim = (1.0 - effective_bpm_diff / 45.0).clamp(0.0, 1.0);
            let energy_sim = (1.0 - (cf.energy - nf.energy).abs() * 1.4).clamp(0.0, 1.0);
            let bright_sim = (1.0 - (cf.brightness - nf.brightness).abs() * 1.2).clamp(0.0, 1.0);
            0.40 * bpm_sim + 0.38 * energy_sim + 0.22 * bright_sim
        }
        _ => 0.5,
    };

    // 2. 新鲜度与防扎堆（权重 0.35）
    let mut freshness = 1.0f32;
    if let Some(pos_from_end) = recent_ids.iter().rev().position(|&id| id == cand.id) {
        // 越近播放过的曲目惩罚越重
        let decay = 1.0 - (pos_from_end as f32 / 16.0).min(0.9);
        freshness -= 0.95 * decay;
    }
    if norm_artist(&cand.artist) == cur_artist_norm {
        freshness -= 0.55;
    }

    // 3. 个人听歌历史 + 跳过惩罚 + Spotify 品味加权（权重 0.23）
    let mut affinity = 0.0f32;
    if let Some(st) = stats {
        affinity += (st.play_count as f32 * 0.12).min(0.45);
        affinity -= (st.skip_count as f32 * 0.35).min(1.1);
    } else {
        // 从未听过的新鲜遗珠小幅加分
        affinity += 0.18;
    }

    let cand_artist_key = norm_artist(&cand.artist);
    if let Some(&w) = spotify_taste.get(&cand_artist_key) {
        affinity += (w * 0.30).min(0.65);
    } else {
        let cand_alb_key = norm_artist(&cand.album_artist);
        if let Some(&w) = spotify_taste.get(&cand_alb_key) {
            affinity += (w * 0.24).min(0.5);
        }
    }

    // 微小随机抖动 (0..0.09) 防止队列固定顺序锁死
    let jitter = ((seed.wrapping_mul(6364136223846793005).wrapping_add(1) >> 40) as f32
        / 16777216.0)
        * 0.09;

    0.42 * acoustic_score + 0.35 * freshness + 0.23 * affinity + jitter
}

pub fn norm_artist(s: &str) -> String {
    s.trim().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_track(id: i64, artist: &str) -> TrackRecord {
        TrackRecord {
            id,
            file_path: format!("C:\\music\\{id}.flac"),
            cue_path: None,
            cue_track_no: 0,
            start_ms: 0,
            end_ms: None,
            title: format!("Track {id}"),
            artist: artist.into(),
            album_artist: artist.into(),
            album: "Album".into(),
            track_no: id as u32,
            disc_no: 1,
            year: Some(2025),
            genre: None,
            duration_ms: 200_000,
            format: "FLAC".into(),
            sample_rate: 96_000,
            bit_depth: 24,
            channels: 2,
            bitrate_kbps: 2800,
            file_size: 1000,
            file_mtime: 0,
            cover_hash: None,
            folder_dir: "C:\\music".into(),
        }
    }

    #[test]
    fn test_smart_shuffle_prefers_acoustic_match_and_penalizes_skips() {
        let queue = vec![
            mk_track(1, "Artist A"), // 当前
            mk_track(2, "Artist A"), // 同艺人 + 跳歌惩罚
            mk_track(3, "Artist B"), // 声学最接近 + 命中 Spotify 品味
            mk_track(4, "Artist C"), // BPM/能量相差甚远
        ];

        let mut features = HashMap::new();
        features.insert(
            1,
            TrackAcousticFeatures {
                track_id: 1,
                bpm: 92.0,
                energy: 0.35,
                brightness: 0.40,
                warmth: 0.60,
                dynamic_range: 0.7,
                analyzed_at: 0,
            },
        );
        features.insert(
            2,
            TrackAcousticFeatures {
                track_id: 2,
                bpm: 92.0,
                energy: 0.35,
                brightness: 0.40,
                warmth: 0.60,
                dynamic_range: 0.7,
                analyzed_at: 0,
            },
        );
        features.insert(
            3,
            TrackAcousticFeatures {
                track_id: 3,
                bpm: 95.0,
                energy: 0.38,
                brightness: 0.42,
                warmth: 0.58,
                dynamic_range: 0.7,
                analyzed_at: 0,
            },
        );
        features.insert(
            4,
            TrackAcousticFeatures {
                track_id: 4,
                bpm: 155.0,
                energy: 0.95,
                brightness: 0.90,
                warmth: 0.10,
                dynamic_range: 0.3,
                analyzed_at: 0,
            },
        );

        let mut history = HashMap::new();
        history.insert(
            2,
            TrackPlayStats {
                track_id: 2,
                play_count: 0,
                skip_count: 4,
                last_played_at: 100,
            },
        );

        let mut taste = HashMap::new();
        taste.insert("artist b".into(), 1.2);

        let next = pick_next_smart_track(&queue, 0, &[1], &features, &history, &taste, 42);
        assert_eq!(next, Some(2), "应优先选出声学平滑且非同艺人的 Track 3 (index=2)");
    }
}
