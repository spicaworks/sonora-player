use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// 离线提取的曲目声学特征
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackAcousticFeatures {
    pub track_id: i64,
    pub bpm: f32,
    pub energy: f32,
    pub brightness: f32,
    pub warmth: f32,
    pub dynamic_range: f32,
    pub analyzed_at: i64,
}

/// 曲目播放与跳过统计
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TrackPlayStats {
    pub track_id: i64,
    pub play_count: i64,
    pub skip_count: i64,
    pub last_played_at: i64,
}

/// 来自 Spotify 的艺人品味加权
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpotifyTasteEntry {
    pub artist_norm: String,
    pub artist_display: String,
    pub weight: f32,
}

/// 曲目完整数据模型
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackRecord {
    pub id: i64,
    pub file_path: String,
    pub cue_path: Option<String>,
    pub cue_track_no: i64,
    pub start_ms: u64,
    pub end_ms: Option<u64>,
    pub title: String,
    pub artist: String,
    pub album_artist: String,
    pub album: String,
    pub track_no: u32,
    pub disc_no: u32,
    pub year: Option<i32>,
    pub genre: Option<String>,
    pub duration_ms: u64,
    pub format: String,
    pub sample_rate: u32,
    pub bit_depth: u32,
    pub channels: u16,
    pub bitrate_kbps: u32,
    pub file_size: u64,
    pub file_mtime: i64,
    pub cover_hash: Option<String>,
    pub folder_dir: String,
}

/// 插入/更新曲目入参
#[derive(Debug, Clone)]
pub struct UpsertTrack {
    pub file_path: String,
    pub cue_path: Option<String>,
    pub cue_track_no: i64,
    pub start_ms: u64,
    pub end_ms: Option<u64>,
    pub title: String,
    pub artist: String,
    pub album_artist: String,
    pub album: String,
    pub track_no: u32,
    pub disc_no: u32,
    pub year: Option<i32>,
    pub genre: Option<String>,
    pub duration_ms: u64,
    pub format: String,
    pub sample_rate: u32,
    pub bit_depth: u32,
    pub channels: u16,
    pub bitrate_kbps: u32,
    pub file_size: u64,
    pub file_mtime: i64,
    pub cover_hash: Option<String>,
    pub folder_dir: String,
}

/// 专辑聚合摘要
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlbumSummary {
    pub album: String,
    pub album_artist: String,
    pub year: Option<i32>,
    pub track_count: u32,
    pub total_duration_ms: u64,
    pub cover_hash: Option<String>,
    pub max_sample_rate: u32,
    pub max_bit_depth: u32,
    pub primary_format: String,
}

/// 艺术家聚合摘要
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtistSummary {
    pub artist: String,
    pub album_count: u32,
    pub track_count: u32,
    pub cover_hash: Option<String>,
}

/// 文件夹节点（用于目录树浏览）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderNode {
    pub name: String,
    pub path: String,
    pub track_count: u32,
    pub children: Vec<FolderNode>,
}

/// 歌单记录
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistRecord {
    pub id: i64,
    pub name: String,
    pub track_count: u32,
    pub cover_hash: Option<String>,
}

/// 曲库总览指标
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryOverview {
    pub track_count: u32,
    pub album_count: u32,
    pub artist_count: u32,
    pub favorite_count: u32,
    pub folders: Vec<String>,
}

#[derive(Clone)]
pub struct LibraryDb {
    conn: Arc<Mutex<Connection>>,
}

impl LibraryDb {
    pub fn open(db_path: &Path) -> Result<Self, String> {
        let conn = Connection::open(db_path).map_err(|e| format!("打开数据库失败: {e}"))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS tracks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_path TEXT NOT NULL,
                cue_path TEXT,
                cue_track_no INTEGER NOT NULL DEFAULT 0,
                start_ms INTEGER NOT NULL DEFAULT 0,
                end_ms INTEGER,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                album_artist TEXT NOT NULL,
                album TEXT NOT NULL,
                track_no INTEGER NOT NULL DEFAULT 0,
                disc_no INTEGER NOT NULL DEFAULT 1,
                year INTEGER,
                genre TEXT,
                duration_ms INTEGER NOT NULL DEFAULT 0,
                format TEXT NOT NULL,
                sample_rate INTEGER NOT NULL DEFAULT 44100,
                bit_depth INTEGER NOT NULL DEFAULT 16,
                channels INTEGER NOT NULL DEFAULT 2,
                bitrate_kbps INTEGER NOT NULL DEFAULT 0,
                file_size INTEGER NOT NULL DEFAULT 0,
                file_mtime INTEGER NOT NULL DEFAULT 0,
                cover_hash TEXT,
                folder_dir TEXT NOT NULL,
                UNIQUE(file_path, cue_track_no)
            );

            CREATE INDEX IF NOT EXISTS idx_tracks_album ON tracks(album, album_artist);
            CREATE INDEX IF NOT EXISTS idx_tracks_artist ON tracks(artist);
            CREATE INDEX IF NOT EXISTS idx_tracks_folder ON tracks(folder_dir);

            CREATE TABLE IF NOT EXISTS playlists (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL UNIQUE,
                created_at INTEGER NOT NULL DEFAULT (strftime('%s','now'))
            );

            CREATE TABLE IF NOT EXISTS playlist_tracks (
                playlist_id INTEGER NOT NULL,
                track_id INTEGER NOT NULL,
                position INTEGER NOT NULL,
                PRIMARY KEY (playlist_id, position),
                FOREIGN KEY (playlist_id) REFERENCES playlists(id) ON DELETE CASCADE,
                FOREIGN KEY (track_id) REFERENCES tracks(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS track_features (
                track_id INTEGER PRIMARY KEY,
                bpm REAL NOT NULL,
                energy REAL NOT NULL,
                brightness REAL NOT NULL,
                warmth REAL NOT NULL,
                dynamic_range REAL NOT NULL,
                analyzed_at INTEGER NOT NULL,
                FOREIGN KEY (track_id) REFERENCES tracks(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS play_history (
                track_id INTEGER PRIMARY KEY,
                play_count INTEGER NOT NULL DEFAULT 0,
                skip_count INTEGER NOT NULL DEFAULT 0,
                last_played_at INTEGER NOT NULL DEFAULT 0,
                FOREIGN KEY (track_id) REFERENCES tracks(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS spotify_taste (
                artist_norm TEXT PRIMARY KEY,
                artist_display TEXT NOT NULL,
                weight REAL NOT NULL DEFAULT 1.0,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS favorites (
                track_id INTEGER PRIMARY KEY,
                created_at INTEGER NOT NULL DEFAULT (strftime('%s','now')),
                FOREIGN KEY (track_id) REFERENCES tracks(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_favorites_created ON favorites(created_at DESC);
            ",
        )
        .map_err(|e| format!("初始化数据库表失败: {e}"))?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn upsert_tracks_batch(&self, items: &[UpsertTrack]) -> Result<Vec<i64>, String> {
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction()
            .map_err(|e| format!("开启数据库事务失败: {e}"))?;
        let mut ids = Vec::with_capacity(items.len());

        {
            let mut stmt = tx
                .prepare(
                    "
                    INSERT INTO tracks (
                        file_path, cue_path, cue_track_no, start_ms, end_ms,
                        title, artist, album_artist, album, track_no, disc_no,
                        year, genre, duration_ms, format, sample_rate, bit_depth,
                        channels, bitrate_kbps, file_size, file_mtime, cover_hash, folder_dir
                    ) VALUES (
                        ?1, ?2, ?3, ?4, ?5,
                        ?6, ?7, ?8, ?9, ?10, ?11,
                        ?12, ?13, ?14, ?15, ?16, ?17,
                        ?18, ?19, ?20, ?21, ?22, ?23
                    )
                    ON CONFLICT(file_path, cue_track_no) DO UPDATE SET
                        cue_path = excluded.cue_path,
                        start_ms = excluded.start_ms,
                        end_ms = excluded.end_ms,
                        title = excluded.title,
                        artist = excluded.artist,
                        album_artist = excluded.album_artist,
                        album = excluded.album,
                        track_no = excluded.track_no,
                        disc_no = excluded.disc_no,
                        year = excluded.year,
                        genre = excluded.genre,
                        duration_ms = excluded.duration_ms,
                        format = excluded.format,
                        sample_rate = excluded.sample_rate,
                        bit_depth = excluded.bit_depth,
                        channels = excluded.channels,
                        bitrate_kbps = excluded.bitrate_kbps,
                        file_size = excluded.file_size,
                        file_mtime = excluded.file_mtime,
                        cover_hash = excluded.cover_hash,
                        folder_dir = excluded.folder_dir
                    RETURNING id
                    ",
                )
                .map_err(|e| format!("准备写入语句失败: {e}"))?;

            for item in items {
                let id: i64 = stmt
                    .query_row(
                        params![
                            item.file_path,
                            item.cue_path,
                            item.cue_track_no,
                            item.start_ms as i64,
                            item.end_ms.map(|v| v as i64),
                            item.title,
                            item.artist,
                            item.album_artist,
                            item.album,
                            item.track_no,
                            item.disc_no,
                            item.year,
                            item.genre,
                            item.duration_ms as i64,
                            item.format,
                            item.sample_rate,
                            item.bit_depth,
                            item.channels,
                            item.bitrate_kbps,
                            item.file_size as i64,
                            item.file_mtime,
                            item.cover_hash,
                            item.folder_dir,
                        ],
                        |row| row.get(0),
                    )
                    .map_err(|e| format!("写入曲目失败 ({}): {e}", item.title))?;
                ids.push(id);
            }
        }

        tx.commit().map_err(|e| format!("提交曲库事务失败: {e}"))?;
        Ok(ids)
    }

    /// 清理不再存在或不在扫描集中的记录（全量扫描同步用）
    pub fn prune_missing_keys(&self, valid_keys: &[(String, i64)]) -> Result<usize, String> {
        let mut conn = self.conn.lock();
        let existing: Vec<(i64, String, i64)> = {
            let mut stmt = conn
                .prepare("SELECT id, file_path, cue_track_no FROM tracks")
                .map_err(|e| format!("查询现有曲目失败: {e}"))?;
            let rows = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .map_err(|e| format!("映射现有曲目失败: {e}"))?;
            rows.filter_map(Result::ok).collect()
        };

        let valid_set: std::collections::HashSet<(&str, i64)> =
            valid_keys.iter().map(|(p, t)| (p.as_str(), *t)).collect();
        let mut removed = 0usize;
        let tx = conn.transaction().map_err(|e| format!("开启清理事务失败: {e}"))?;
        {
            let mut del = tx
                .prepare("DELETE FROM tracks WHERE id = ?1")
                .map_err(|e| format!("准备删除语句失败: {e}"))?;
            for (id, fp, ct) in existing {
                if !valid_set.contains(&(fp.as_str(), ct)) {
                    del.execute(params![id]).ok();
                    removed += 1;
                }
            }
        }
        tx.commit().map_err(|e| format!("提交清理事务失败: {e}"))?;
        Ok(removed)
    }

    pub fn get_overview(&self, folders: Vec<String>) -> Result<LibraryOverview, String> {
        let conn = self.conn.lock();
        let track_count: u32 = conn
            .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
            .unwrap_or(0);
        let album_count: u32 = conn
            .query_row(
                "SELECT COUNT(*) FROM (SELECT DISTINCT album, album_artist FROM tracks)",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let artist_count: u32 = conn
            .query_row(
                "SELECT COUNT(DISTINCT album_artist) FROM tracks",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let favorite_count: u32 = conn
            .query_row(
                "SELECT COUNT(*) FROM favorites f JOIN tracks t ON t.id = f.track_id",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        Ok(LibraryOverview {
            track_count,
            album_count,
            artist_count,
            favorite_count,
            folders,
        })
    }

    pub fn get_tracks_by_ids(&self, ids: &[i64]) -> Result<Vec<TrackRecord>, String> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock();
        let mut by_id: HashMap<i64, TrackRecord> = HashMap::new();
        let mut stmt = conn
            .prepare(&format!("SELECT {} FROM tracks WHERE id = ?1", TRACK_COLUMNS))
            .map_err(|e| format!("准备 ID 查询失败: {e}"))?;
        for &id in ids {
            if let Some(t) = stmt
                .query_row(params![id], row_to_track)
                .optional()
                .map_err(|e| format!("按 ID 查询曲目失败: {e}"))?
            {
                by_id.insert(id, t);
            }
        }
        Ok(ids.iter().filter_map(|id| by_id.get(id).cloned()).collect())
    }

    pub fn get_track_by_id(&self, id: i64) -> Result<Option<TrackRecord>, String> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(&format!("SELECT {} FROM tracks WHERE id = ?1", TRACK_COLUMNS))
            .map_err(|e| format!("查询曲目失败: {e}"))?;
        stmt.query_row(params![id], row_to_track)
            .optional()
            .map_err(|e| format!("查询曲目失败: {e}"))
    }

    pub fn get_albums(&self, query: Option<&str>) -> Result<Vec<AlbumSummary>, String> {
        let conn = self.conn.lock();
        let sql = "
            SELECT
                album,
                album_artist,
                MAX(year) AS yr,
                COUNT(*) AS cnt,
                SUM(duration_ms) AS total_ms,
                MAX(cover_hash) AS cov,
                MAX(sample_rate) AS max_sr,
                MAX(bit_depth) AS max_bd,
                MAX(format) AS fmt
            FROM tracks
            GROUP BY album, album_artist
            ORDER BY album COLLATE NOCASE ASC
        ";
        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| format!("查询专辑列表失败: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(AlbumSummary {
                    album: row.get(0)?,
                    album_artist: row.get(1)?,
                    year: row.get(2)?,
                    track_count: row.get(3)?,
                    total_duration_ms: row.get::<_, i64>(4)?.max(0) as u64,
                    cover_hash: row.get(5)?,
                    max_sample_rate: row.get(6)?,
                    max_bit_depth: row.get(7)?,
                    primary_format: row.get(8)?,
                })
            })
            .map_err(|e| format!("映射专辑失败: {e}"))?;

        let needle = query.map(|q| q.trim().to_lowercase()).filter(|q| !q.is_empty());
        let mut out = Vec::new();
        for item in rows.filter_map(Result::ok) {
            if let Some(ref q) = needle {
                if !item.album.to_lowercase().contains(q)
                    && !item.album_artist.to_lowercase().contains(q)
                {
                    continue;
                }
            }
            out.push(item);
        }
        Ok(out)
    }

    pub fn get_album_tracks(
        &self,
        album: &str,
        album_artist: &str,
    ) -> Result<Vec<TrackRecord>, String> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {} FROM tracks WHERE album = ?1 AND album_artist = ?2 ORDER BY disc_no ASC, track_no ASC, cue_track_no ASC, title ASC",
                TRACK_COLUMNS
            ))
            .map_err(|e| format!("查询专辑曲目失败: {e}"))?;
        let rows = stmt
            .query_map(params![album, album_artist], row_to_track)
            .map_err(|e| format!("映射专辑曲目失败: {e}"))?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn get_artists(&self, query: Option<&str>) -> Result<Vec<ArtistSummary>, String> {
        let conn = self.conn.lock();
        let sql = "
            SELECT
                album_artist,
                COUNT(DISTINCT album) AS alb_cnt,
                COUNT(*) AS trk_cnt,
                MAX(cover_hash) AS cov
            FROM tracks
            GROUP BY album_artist
            ORDER BY album_artist COLLATE NOCASE ASC
        ";
        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| format!("查询艺术家失败: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(ArtistSummary {
                    artist: row.get(0)?,
                    album_count: row.get(1)?,
                    track_count: row.get(2)?,
                    cover_hash: row.get(3)?,
                })
            })
            .map_err(|e| format!("映射艺术家失败: {e}"))?;

        let needle = query.map(|q| q.trim().to_lowercase()).filter(|q| !q.is_empty());
        let mut out = Vec::new();
        for item in rows.filter_map(Result::ok) {
            if let Some(ref q) = needle {
                if !item.artist.to_lowercase().contains(q) {
                    continue;
                }
            }
            out.push(item);
        }
        Ok(out)
    }

    pub fn get_artist_tracks(&self, artist: &str) -> Result<Vec<TrackRecord>, String> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {} FROM tracks WHERE album_artist = ?1 OR artist = ?1 ORDER BY album COLLATE NOCASE ASC, disc_no ASC, track_no ASC",
                TRACK_COLUMNS
            ))
            .map_err(|e| format!("查询艺术家曲目失败: {e}"))?;
        let rows = stmt
            .query_map(params![artist], row_to_track)
            .map_err(|e| format!("映射艺术家曲目失败: {e}"))?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn get_all_tracks(&self, query: Option<&str>) -> Result<Vec<TrackRecord>, String> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {} FROM tracks ORDER BY album_artist COLLATE NOCASE ASC, album COLLATE NOCASE ASC, disc_no ASC, track_no ASC, title COLLATE NOCASE ASC",
                TRACK_COLUMNS
            ))
            .map_err(|e| format!("查询全部曲目失败: {e}"))?;
        let rows = stmt
            .query_map([], row_to_track)
            .map_err(|e| format!("映射全部曲目失败: {e}"))?;

        let needle = query.map(|q| q.trim().to_lowercase()).filter(|q| !q.is_empty());
        let mut out = Vec::new();
        for t in rows.filter_map(Result::ok) {
            if let Some(ref q) = needle {
                if !t.title.to_lowercase().contains(q)
                    && !t.artist.to_lowercase().contains(q)
                    && !t.album.to_lowercase().contains(q)
                    && !t.folder_dir.to_lowercase().contains(q)
                {
                    continue;
                }
            }
            out.push(t);
        }
        Ok(out)
    }

    pub fn get_folder_tracks(
        &self,
        folder_dir: &str,
        recursive: bool,
    ) -> Result<Vec<TrackRecord>, String> {
        let conn = self.conn.lock();
        let mut stmt = if recursive {
            conn.prepare(&format!(
                "SELECT {} FROM tracks WHERE folder_dir = ?1 OR folder_dir LIKE ?2 ORDER BY folder_dir COLLATE NOCASE ASC, disc_no ASC, track_no ASC, cue_track_no ASC, title COLLATE NOCASE ASC",
                TRACK_COLUMNS
            ))
        } else {
            conn.prepare(&format!(
                "SELECT {} FROM tracks WHERE folder_dir = ?1 ORDER BY disc_no ASC, track_no ASC, cue_track_no ASC, title COLLATE NOCASE ASC",
                TRACK_COLUMNS
            ))
        }
        .map_err(|e| format!("查询目录曲目失败: {e}"))?;

        let out = if recursive {
            let trimmed = folder_dir.trim_end_matches(['\\', '/']);
            let prefix = format!("{trimmed}\\%");
            let prefix_fwd = format!("{trimmed}/%");
            let mut stmt2 = conn
                .prepare(&format!(
                    "SELECT {} FROM tracks WHERE folder_dir = ?1 OR folder_dir LIKE ?2 OR folder_dir LIKE ?3 ORDER BY folder_dir COLLATE NOCASE ASC, disc_no ASC, track_no ASC, cue_track_no ASC, title COLLATE NOCASE ASC",
                    TRACK_COLUMNS
                ))
                .map_err(|e| format!("查询递归目录失败: {e}"))?;
            let rows = stmt2
                .query_map(params![folder_dir, prefix, prefix_fwd], row_to_track)
                .map_err(|e| format!("映射递归目录失败: {e}"))?;
            rows.filter_map(Result::ok).collect()
        } else {
            let rows = stmt
                .query_map(params![folder_dir], row_to_track)
                .map_err(|e| format!("映射目录曲目失败: {e}"))?;
            rows.filter_map(Result::ok).collect()
        };
        Ok(out)
    }

    /// 构建目录树视图
    pub fn get_folder_tree(&self, roots: &[String]) -> Result<Vec<FolderNode>, String> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare("SELECT folder_dir, COUNT(*) FROM tracks GROUP BY folder_dir ORDER BY folder_dir COLLATE NOCASE ASC")
            .map_err(|e| format!("统计目录曲目失败: {e}"))?;
        let dir_counts: Vec<(String, u32)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| format!("映射目录计数失败: {e}"))?
            .filter_map(Result::ok)
            .collect();

        let mut tree_roots: Vec<FolderNode> = Vec::new();
        let normalized_roots: Vec<String> = roots
            .iter()
            .map(|r| r.trim_end_matches(['\\', '/']).to_string())
            .collect();

        // 若没有匹配到配置根，按所有存在目录分组
        let mut root_buckets: BTreeMap<String, Vec<(String, u32)>> = BTreeMap::new();
        for (dir, cnt) in &dir_counts {
            let norm_dir = dir.trim_end_matches(['\\', '/']);
            let matched_root = normalized_roots
                .iter()
                .find(|r| {
                    norm_dir.eq_ignore_ascii_case(r)
                        || norm_dir
                            .to_lowercase()
                            .starts_with(&format!("{}\\", r.to_lowercase()))
                        || norm_dir
                            .to_lowercase()
                            .starts_with(&format!("{}/", r.to_lowercase()))
                })
                .cloned()
                .unwrap_or_else(|| dir.clone());
            root_buckets
                .entry(matched_root)
                .or_default()
                .push((dir.clone(), *cnt));
        }

        for root_path in normalized_roots {
            root_buckets.entry(root_path).or_default();
        }

        for (root_path, subdirs) in root_buckets {
            let root_name = Path::new(&root_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&root_path)
                .to_string();
            let mut root_node = FolderNode {
                name: root_name,
                path: root_path.clone(),
                track_count: 0,
                children: Vec::new(),
            };

            for (dir_path, cnt) in subdirs {
                let norm_dir = dir_path.trim_end_matches(['\\', '/']);
                if norm_dir.eq_ignore_ascii_case(&root_path) {
                    root_node.track_count += cnt;
                    continue;
                }
                let rel = norm_dir
                    .get(root_path.len()..)
                    .unwrap_or("")
                    .trim_start_matches(['\\', '/']);
                if rel.is_empty() {
                    root_node.track_count += cnt;
                    continue;
                }
                let segments: Vec<&str> = rel.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
                insert_folder_segments(&mut root_node, &root_path, &segments, cnt);
            }
            recalc_tree_counts(&mut root_node);
            tree_roots.push(root_node);
        }

        Ok(tree_roots)
    }

    pub fn get_playlists(&self) -> Result<Vec<PlaylistRecord>, String> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "
                SELECT
                    p.id,
                    p.name,
                    COUNT(pt.track_id) AS cnt,
                    (SELECT t.cover_hash FROM playlist_tracks pt2
                     JOIN tracks t ON t.id = pt2.track_id
                     WHERE pt2.playlist_id = p.id
                     ORDER BY pt2.position ASC LIMIT 1) AS cov
                FROM playlists p
                LEFT JOIN playlist_tracks pt ON pt.playlist_id = p.id
                GROUP BY p.id
                ORDER BY p.created_at ASC, p.id ASC
                ",
            )
            .map_err(|e| format!("查询歌单失败: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(PlaylistRecord {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    track_count: row.get(2)?,
                    cover_hash: row.get(3)?,
                })
            })
            .map_err(|e| format!("映射歌单失败: {e}"))?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn create_playlist(&self, name: &str) -> Result<PlaylistRecord, String> {
        let clean = name.trim();
        if clean.is_empty() {
            return Err("歌单名称不能为空".to_string());
        }
        let conn = self.conn.lock();
        conn.execute("INSERT INTO playlists (name) VALUES (?1)", params![clean])
            .map_err(|e| format!("创建歌单失败（可能已存在同名歌单）: {e}"))?;
        let id = conn.last_insert_rowid();
        Ok(PlaylistRecord {
            id,
            name: clean.to_string(),
            track_count: 0,
            cover_hash: None,
        })
    }

    pub fn rename_playlist(&self, id: i64, new_name: &str) -> Result<(), String> {
        let clean = new_name.trim();
        if clean.is_empty() {
            return Err("歌单名称不能为空".to_string());
        }
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE playlists SET name = ?1 WHERE id = ?2",
            params![clean, id],
        )
        .map_err(|e| format!("重命名歌单失败: {e}"))?;
        Ok(())
    }

    pub fn delete_playlist(&self, id: i64) -> Result<(), String> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM playlists WHERE id = ?1", params![id])
            .map_err(|e| format!("删除歌单失败: {e}"))?;
        Ok(())
    }

    pub fn add_tracks_to_playlist(&self, playlist_id: i64, track_ids: &[i64]) -> Result<(), String> {
        if track_ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction()
            .map_err(|e| format!("开启歌单事务失败: {e}"))?;
        let mut next_pos: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(position), -1) + 1 FROM playlist_tracks WHERE playlist_id = ?1",
                params![playlist_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        {
            let mut stmt = tx
                .prepare("INSERT INTO playlist_tracks (playlist_id, track_id, position) VALUES (?1, ?2, ?3)")
                .map_err(|e| format!("准备插入歌单曲目失败: {e}"))?;
            for &tid in track_ids {
                stmt.execute(params![playlist_id, tid, next_pos])
                    .map_err(|e| format!("添加曲目至歌单失败: {e}"))?;
                next_pos += 1;
            }
        }
        tx.commit().map_err(|e| format!("提交歌单事务失败: {e}"))?;
        Ok(())
    }

    pub fn remove_track_from_playlist(&self, playlist_id: i64, position: i64) -> Result<(), String> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(|e| format!("开启事务失败: {e}"))?;
        tx.execute(
            "DELETE FROM playlist_tracks WHERE playlist_id = ?1 AND position = ?2",
            params![playlist_id, position],
        )
        .map_err(|e| format!("从歌单移除曲目失败: {e}"))?;
        // 重新紧密排列 position
        let remaining: Vec<i64> = {
            let mut stmt = tx
                .prepare("SELECT track_id FROM playlist_tracks WHERE playlist_id = ?1 ORDER BY position ASC")
                .map_err(|e| format!("读取剩余歌单曲目失败: {e}"))?;
            let rows = stmt
                .query_map(params![playlist_id], |r| r.get(0))
                .map_err(|e| format!("映射歌单曲目失败: {e}"))?;
            let collected: Vec<i64> = rows.filter_map(Result::ok).collect();
            collected
        };
        tx.execute(
            "DELETE FROM playlist_tracks WHERE playlist_id = ?1",
            params![playlist_id],
        )
        .ok();
        {
            let mut ins = tx
                .prepare("INSERT INTO playlist_tracks (playlist_id, track_id, position) VALUES (?1, ?2, ?3)")
                .map_err(|e| format!("重排歌单失败: {e}"))?;
            for (idx, tid) in remaining.into_iter().enumerate() {
                ins.execute(params![playlist_id, tid, idx as i64]).ok();
            }
        }
        tx.commit().map_err(|e| format!("提交歌单事务失败: {e}"))?;
        Ok(())
    }

    pub fn get_playlist_tracks(&self, playlist_id: i64) -> Result<Vec<TrackRecord>, String> {
        let conn = self.conn.lock();
        let prefixed_cols = TRACK_COLUMNS
            .split(", ")
            .map(|c| format!("t.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {} FROM playlist_tracks pt JOIN tracks t ON t.id = pt.track_id WHERE pt.playlist_id = ?1 ORDER BY pt.position ASC",
                prefixed_cols
            ))
            .map_err(|e| format!("查询歌单曲目失败: {e}"))?;
        let rows = stmt
            .query_map(params![playlist_id], row_to_track)
            .map_err(|e| format!("映射歌单曲目失败: {e}"))?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn upsert_track_features(&self, feat: &TrackAcousticFeatures) -> Result<(), String> {
        let conn = self.conn.lock();
        conn.execute(
            "
            INSERT INTO track_features (track_id, bpm, energy, brightness, warmth, dynamic_range, analyzed_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(track_id) DO UPDATE SET
                bpm = excluded.bpm,
                energy = excluded.energy,
                brightness = excluded.brightness,
                warmth = excluded.warmth,
                dynamic_range = excluded.dynamic_range,
                analyzed_at = excluded.analyzed_at
            ",
            params![
                feat.track_id,
                feat.bpm,
                feat.energy,
                feat.brightness,
                feat.warmth,
                feat.dynamic_range,
                feat.analyzed_at
            ],
        )
        .map_err(|e| format!("写入声学特征失败: {e}"))?;
        Ok(())
    }

    pub fn get_track_features_map(&self) -> Result<HashMap<i64, TrackAcousticFeatures>, String> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare("SELECT track_id, bpm, energy, brightness, warmth, dynamic_range, analyzed_at FROM track_features")
            .map_err(|e| format!("查询声学特征失败: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(TrackAcousticFeatures {
                    track_id: row.get(0)?,
                    bpm: row.get(1)?,
                    energy: row.get(2)?,
                    brightness: row.get(3)?,
                    warmth: row.get(4)?,
                    dynamic_range: row.get(5)?,
                    analyzed_at: row.get(6)?,
                })
            })
            .map_err(|e| format!("映射声学特征失败: {e}"))?;
        let mut map = HashMap::new();
        for f in rows.filter_map(Result::ok) {
            map.insert(f.track_id, f);
        }
        Ok(map)
    }

    pub fn get_unanalyzed_tracks(&self) -> Result<Vec<TrackRecord>, String> {
        let conn = self.conn.lock();
        let prefixed = TRACK_COLUMNS
            .split(", ")
            .map(|c| format!("t.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {prefixed} FROM tracks t LEFT JOIN track_features f ON f.track_id = t.id WHERE f.track_id IS NULL ORDER BY t.id ASC"
            ))
            .map_err(|e| format!("查询未分析曲目失败: {e}"))?;
        let rows = stmt
            .query_map([], row_to_track)
            .map_err(|e| format!("映射未分析曲目失败: {e}"))?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn count_analyzed_tracks(&self) -> Result<(u32, u32), String> {
        let conn = self.conn.lock();
        let total: u32 = conn
            .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
            .unwrap_or(0);
        let analyzed: u32 = conn
            .query_row("SELECT COUNT(*) FROM track_features", [], |r| r.get(0))
            .unwrap_or(0);
        Ok((analyzed, total))
    }

    pub fn record_track_play(&self, track_id: i64, completed: bool) -> Result<(), String> {
        let now = now_unix_secs();
        let conn = self.conn.lock();
        let (play_inc, skip_inc) = if completed { (1i64, 0i64) } else { (0i64, 1i64) };
        conn.execute(
            "
            INSERT INTO play_history (track_id, play_count, skip_count, last_played_at)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(track_id) DO UPDATE SET
                play_count = play_history.play_count + excluded.play_count,
                skip_count = play_history.skip_count + excluded.skip_count,
                last_played_at = excluded.last_played_at
            ",
            params![track_id, play_inc, skip_inc, now],
        )
        .map_err(|e| format!("记录播放历史失败: {e}"))?;
        Ok(())
    }

    pub fn get_play_history_map(&self) -> Result<HashMap<i64, TrackPlayStats>, String> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare("SELECT track_id, play_count, skip_count, last_played_at FROM play_history")
            .map_err(|e| format!("查询播放历史失败: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(TrackPlayStats {
                    track_id: row.get(0)?,
                    play_count: row.get(1)?,
                    skip_count: row.get(2)?,
                    last_played_at: row.get(3)?,
                })
            })
            .map_err(|e| format!("映射播放历史失败: {e}"))?;
        let mut map = HashMap::new();
        for s in rows.filter_map(Result::ok) {
            map.insert(s.track_id, s);
        }
        Ok(map)
    }

    pub fn upsert_spotify_taste_batch(&self, entries: &[SpotifyTasteEntry]) -> Result<(), String> {
        if entries.is_empty() {
            return Ok(());
        }
        let now = now_unix_secs();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction()
            .map_err(|e| format!("开启品味写入事务失败: {e}"))?;
        {
            let mut stmt = tx
                .prepare(
                    "
                    INSERT INTO spotify_taste (artist_norm, artist_display, weight, updated_at)
                    VALUES (?1, ?2, ?3, ?4)
                    ON CONFLICT(artist_norm) DO UPDATE SET
                        artist_display = excluded.artist_display,
                        weight = MAX(spotify_taste.weight, excluded.weight),
                        updated_at = excluded.updated_at
                    ",
                )
                .map_err(|e| format!("准备品味写入语句失败: {e}"))?;
            for item in entries {
                stmt.execute(params![item.artist_norm, item.artist_display, item.weight, now])
                    .ok();
            }
        }
        tx.commit().map_err(|e| format!("提交品味事务失败: {e}"))?;
        Ok(())
    }

    pub fn get_spotify_taste_map(&self) -> Result<HashMap<String, f32>, String> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare("SELECT artist_norm, weight FROM spotify_taste")
            .map_err(|e| format!("查询 Spotify 品味失败: {e}"))?;
        let rows = stmt
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, f32>(1)?)))
            .map_err(|e| format!("映射 Spotify 品味失败: {e}"))?;
        let mut map = HashMap::new();
        for (k, v) in rows.filter_map(Result::ok) {
            map.insert(k, v);
        }
        Ok(map)
    }

    /// 查询所有已收藏曲目的 ID 列表（按收藏时间倒序）
    pub fn get_favorite_track_ids(&self) -> Result<Vec<i64>, String> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT f.track_id FROM favorites f
                 JOIN tracks t ON t.id = f.track_id
                 ORDER BY f.created_at DESC, f.track_id DESC",
            )
            .map_err(|e| format!("查询收藏 ID 列表失败: {e}"))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, i64>(0))
            .map_err(|e| format!("映射收藏 ID 列表失败: {e}"))?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    /// 查询已收藏曲目列表（按收藏时间倒序，支持关键词过滤）
    pub fn get_favorite_tracks(&self, query: Option<&str>) -> Result<Vec<TrackRecord>, String> {
        let conn = self.conn.lock();
        let prefixed_cols = TRACK_COLUMNS
            .split(", ")
            .map(|c| format!("t.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {prefixed_cols} FROM favorites f
                 JOIN tracks t ON t.id = f.track_id
                 ORDER BY f.created_at DESC, f.track_id DESC"
            ))
            .map_err(|e| format!("查询收藏曲目失败: {e}"))?;
        let rows = stmt
            .query_map([], row_to_track)
            .map_err(|e| format!("映射收藏曲目失败: {e}"))?;

        let needle = query
            .map(|q| q.trim().to_lowercase())
            .filter(|q| !q.is_empty());
        let mut out = Vec::new();
        for t in rows.filter_map(Result::ok) {
            if let Some(ref q) = needle {
                if !t.title.to_lowercase().contains(q)
                    && !t.artist.to_lowercase().contains(q)
                    && !t.album.to_lowercase().contains(q)
                    && !t.folder_dir.to_lowercase().contains(q)
                {
                    continue;
                }
            }
            out.push(t);
        }
        Ok(out)
    }

    /// 切换单首曲目的收藏状态，返回切换后的收藏状态（true=已收藏，false=已取消）
    pub fn toggle_favorite(&self, track_id: i64) -> Result<bool, String> {
        let conn = self.conn.lock();
        let exists_fav: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM favorites WHERE track_id = ?1)",
                params![track_id],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v != 0)
            .map_err(|e| format!("检查收藏状态失败: {e}"))?;

        if exists_fav {
            conn.execute("DELETE FROM favorites WHERE track_id = ?1", params![track_id])
                .map_err(|e| format!("取消收藏失败: {e}"))?;
            Ok(false)
        } else {
            let track_exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM tracks WHERE id = ?1)",
                    params![track_id],
                    |r| r.get::<_, i64>(0),
                )
                .map(|v| v != 0)
                .map_err(|e| format!("校验曲目存在性失败: {e}"))?;
            if !track_exists {
                return Err("曲目不存在，无法收藏".to_string());
            }
            let now = now_unix_secs();
            conn.execute(
                "INSERT OR REPLACE INTO favorites (track_id, created_at) VALUES (?1, ?2)",
                params![track_id, now],
            )
            .map_err(|e| format!("添加收藏失败: {e}"))?;
            Ok(true)
        }
    }

    /// 批量设置曲目收藏状态，返回实际影响的曲目数量
    pub fn set_tracks_favorite(&self, track_ids: &[i64], favorited: bool) -> Result<usize, String> {
        if track_ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction()
            .map_err(|e| format!("开启批量收藏事务失败: {e}"))?;
        let mut affected = 0usize;
        if favorited {
            let now = now_unix_secs();
            let mut stmt = tx
                .prepare("INSERT OR IGNORE INTO favorites (track_id, created_at) VALUES (?1, ?2)")
                .map_err(|e| format!("准备批量收藏语句失败: {e}"))?;
            for &tid in track_ids {
                if let Ok(cnt) = stmt.execute(params![tid, now]) {
                    affected += cnt;
                }
            }
        } else {
            let mut stmt = tx
                .prepare("DELETE FROM favorites WHERE track_id = ?1")
                .map_err(|e| format!("准备批量取消收藏语句失败: {e}"))?;
            for &tid in track_ids {
                if let Ok(cnt) = stmt.execute(params![tid]) {
                    affected += cnt;
                }
            }
        }
        tx.commit()
            .map_err(|e| format!("提交批量收藏事务失败: {e}"))?;
        Ok(affected)
    }
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn insert_folder_segments(
    parent: &mut FolderNode,
    parent_path: &str,
    segments: &[&str],
    leaf_count: u32,
) {
    if segments.is_empty() {
        return;
    }
    let seg = segments[0];
    let child_path = Path::new(parent_path).join(seg).to_string_lossy().into_owned();
    let idx = parent
        .children
        .iter()
        .position(|c| c.name.eq_ignore_ascii_case(seg));
    let child_idx = match idx {
        Some(i) => i,
        None => {
            parent.children.push(FolderNode {
                name: seg.to_string(),
                path: child_path.clone(),
                track_count: 0,
                children: Vec::new(),
            });
            parent.children.len() - 1
        }
    };
    if segments.len() == 1 {
        parent.children[child_idx].track_count += leaf_count;
    } else {
        let next_path = parent.children[child_idx].path.clone();
        insert_folder_segments(
            &mut parent.children[child_idx],
            &next_path,
            &segments[1..],
            leaf_count,
        );
    }
}

fn recalc_tree_counts(node: &mut FolderNode) -> u32 {
    let mut sum = node.track_count;
    for child in &mut node.children {
        sum += recalc_tree_counts(child);
    }
    node.children
        .sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    node.track_count = sum;
    sum
}

const TRACK_COLUMNS: &str = "id, file_path, cue_path, cue_track_no, start_ms, end_ms, title, artist, album_artist, album, track_no, disc_no, year, genre, duration_ms, format, sample_rate, bit_depth, channels, bitrate_kbps, file_size, file_mtime, cover_hash, folder_dir";

fn row_to_track(row: &rusqlite::Row<'_>) -> rusqlite::Result<TrackRecord> {
    Ok(TrackRecord {
        id: row.get(0)?,
        file_path: row.get(1)?,
        cue_path: row.get(2)?,
        cue_track_no: row.get(3)?,
        start_ms: row.get::<_, i64>(4)?.max(0) as u64,
        end_ms: row.get::<_, Option<i64>>(5)?.map(|v| v.max(0) as u64),
        title: row.get(6)?,
        artist: row.get(7)?,
        album_artist: row.get(8)?,
        album: row.get(9)?,
        track_no: row.get(10)?,
        disc_no: row.get(11)?,
        year: row.get(12)?,
        genre: row.get(13)?,
        duration_ms: row.get::<_, i64>(14)?.max(0) as u64,
        format: row.get(15)?,
        sample_rate: row.get(16)?,
        bit_depth: row.get(17)?,
        channels: row.get(18)?,
        bitrate_kbps: row.get(19)?,
        file_size: row.get::<_, i64>(20)?.max(0) as u64,
        file_mtime: row.get(21)?,
        cover_hash: row.get(22)?,
        folder_dir: row.get(23)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_db_migration_and_intelligence_tables() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let db_path = std::env::temp_dir().join(format!("sonora_mig_{nanos}.db"));

        // 先模拟旧版仅含 tracks 表的数据库
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE tracks (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    file_path TEXT NOT NULL,
                    cue_path TEXT,
                    cue_track_no INTEGER NOT NULL DEFAULT 0,
                    start_ms INTEGER NOT NULL DEFAULT 0,
                    end_ms INTEGER,
                    title TEXT NOT NULL,
                    artist TEXT NOT NULL,
                    album_artist TEXT NOT NULL,
                    album TEXT NOT NULL,
                    track_no INTEGER NOT NULL DEFAULT 0,
                    disc_no INTEGER NOT NULL DEFAULT 1,
                    year INTEGER,
                    genre TEXT,
                    duration_ms INTEGER NOT NULL DEFAULT 0,
                    format TEXT NOT NULL,
                    sample_rate INTEGER NOT NULL DEFAULT 44100,
                    bit_depth INTEGER NOT NULL DEFAULT 16,
                    channels INTEGER NOT NULL DEFAULT 2,
                    bitrate_kbps INTEGER NOT NULL DEFAULT 0,
                    file_size INTEGER NOT NULL DEFAULT 0,
                    file_mtime INTEGER NOT NULL DEFAULT 0,
                    cover_hash TEXT,
                    folder_dir TEXT NOT NULL,
                    UNIQUE(file_path, cue_track_no)
                );
                INSERT INTO tracks (file_path, title, artist, album_artist, album, format, folder_dir)
                VALUES ('C:\\\\music\\\\a.flac', 'Song A', 'Artist A', 'Artist A', 'Album A', 'FLAC', 'C:\\\\music');",
            )
            .unwrap();
        }

        let db = LibraryDb::open(&db_path).unwrap();
        let unanalyzed = db.get_unanalyzed_tracks().unwrap();
        assert_eq!(unanalyzed.len(), 1);
        let tid = unanalyzed[0].id;

        db.upsert_track_features(&TrackAcousticFeatures {
            track_id: tid,
            bpm: 118.5,
            energy: 0.62,
            brightness: 0.48,
            warmth: 0.35,
            dynamic_range: 0.7,
            analyzed_at: 1000,
        })
        .unwrap();
        assert_eq!(db.count_analyzed_tracks().unwrap(), (1, 1));

        db.record_track_play(tid, true).unwrap();
        db.record_track_play(tid, false).unwrap();
        let hist = db.get_play_history_map().unwrap();
        assert_eq!(hist[&tid].play_count, 1);
        assert_eq!(hist[&tid].skip_count, 1);

        db.upsert_spotify_taste_batch(&[SpotifyTasteEntry {
            artist_norm: "artist a".into(),
            artist_display: "Artist A".into(),
            weight: 1.5,
        }])
        .unwrap();
        let taste = db.get_spotify_taste_map().unwrap();
        assert_eq!(taste["artist a"], 1.5);

        // 验证收藏表 CRUD 与外键级联清理
        assert!(db.get_favorite_track_ids().unwrap().is_empty());
        assert!(db.toggle_favorite(tid).unwrap());
        assert_eq!(db.get_favorite_track_ids().unwrap(), vec![tid]);
        assert_eq!(db.get_favorite_tracks(Some("song a")).unwrap().len(), 1);
        assert_eq!(db.get_favorite_tracks(Some("not-found")).unwrap().len(), 0);
        assert_eq!(db.get_overview(vec![]).unwrap().favorite_count, 1);

        // 取消收藏与批量收藏
        assert!(!db.toggle_favorite(tid).unwrap());
        assert!(db.get_favorite_track_ids().unwrap().is_empty());
        assert_eq!(db.set_tracks_favorite(&[tid], true).unwrap(), 1);
        assert_eq!(db.get_favorite_track_ids().unwrap(), vec![tid]);

        // 删除曲目时外键级联清理收藏记录
        assert_eq!(db.prune_missing_keys(&[]).unwrap(), 1);
        assert!(db.get_favorite_track_ids().unwrap().is_empty());

        let _ = std::fs::remove_file(&db_path);
    }
}
