use directories::ProjectDirs;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 音频输出模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputMode {
    Exclusive,
    Shared,
}

impl Default for OutputMode {
    fn default() -> Self {
        Self::Exclusive
    }
}

/// WASAPI 独占模式传输机制（Push 定时器大缓冲 vs Event 硬件事件驱动）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExclusiveDeliveryMode {
    Push,
    Event,
}

impl Default for ExclusiveDeliveryMode {
    fn default() -> Self {
        Self::Push
    }
}

/// 循环播放模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    Off,
    All,
    One,
}

impl Default for RepeatMode {
    fn default() -> Self {
        Self::Off
    }
}

/// 三态随机播放模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShuffleMode {
    Off,
    Standard,
    Smart,
}

impl Default for ShuffleMode {
    fn default() -> Self {
        Self::Off
    }
}

/// 应用程序持久化配置
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// 界面主题: "dark" | "light"
    pub theme: String,
    /// 当前选择的音频设备 ID
    pub output_device_id: Option<String>,
    /// 设备友好名称（用于展示与重连匹配）
    pub output_device_name: Option<String>,
    /// 输出模式（独占/共享）
    pub output_mode: OutputMode,
    /// WASAPI 独占传输机制（Push 定时器大缓冲 / Event 硬件事件）
    pub exclusive_delivery: ExclusiveDeliveryMode,
    /// 100% Bit-Perfect 直通锁（开启后禁止数字音量衰减）
    pub bit_perfect_lock: bool,
    /// 音量标量 (0.0..=1.0)
    pub volume: f32,
    /// 静音状态
    pub muted: bool,
    /// 关闭窗口最小化到托盘
    pub minimize_to_tray: bool,
    /// 循环模式
    pub repeat_mode: RepeatMode,
    /// 兼容旧字段（同步反映 shuffle_mode != Off）
    pub shuffle: bool,
    /// 三态随机模式
    pub shuffle_mode: ShuffleMode,
    /// 私人 DJ 间隙语音播报开关
    pub dj_voice_enabled: bool,
    /// 私人 DJ 无限电台续播开关（播完本组自动无缝策展下一组）
    pub dj_continuous: bool,
    /// 私人 DJ 当前氛围
    pub dj_vibe: String,
    /// 可选 OpenAI 兼容 LLM 接口（用于润色 DJ 导赏文案）
    pub dj_llm_endpoint: Option<String>,
    /// 可选 LLM 模型名
    pub dj_llm_model: Option<String>,
    /// 可选 LLM API Key（不向前端日志暴露明文）
    pub dj_llm_api_key: Option<String>,
    /// Spotify Developer App Client ID（OAuth PKCE 用）
    pub spotify_client_id: Option<String>,
    /// 音乐文件夹列表
    pub music_folders: Vec<String>,
    /// 上次播放队列（Track ID 列表）
    pub last_queue: Vec<i64>,
    /// 上次播放的曲目 ID
    pub last_track_id: Option<i64>,
    /// 上次播放位置（毫秒）
    pub last_position_ms: u64,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: "dark".to_string(),
            output_device_id: None,
            output_device_name: None,
            output_mode: OutputMode::Exclusive,
            exclusive_delivery: ExclusiveDeliveryMode::Push,
            bit_perfect_lock: true,
            volume: 1.0,
            muted: false,
            minimize_to_tray: true,
            repeat_mode: RepeatMode::Off,
            shuffle: false,
            shuffle_mode: ShuffleMode::Off,
            dj_voice_enabled: false,
            dj_continuous: true,
            dj_vibe: "auto".to_string(),
            dj_llm_endpoint: None,
            dj_llm_model: None,
            dj_llm_api_key: None,
            spotify_client_id: None,
            music_folders: Vec::new(),
            last_queue: Vec::new(),
            last_track_id: None,
            last_position_ms: 0,
        }
    }
}

/// 运行期数据目录规划
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    pub db_path: PathBuf,
    pub covers_dir: PathBuf,
    pub spotify_token_path: PathBuf,
}

impl AppPaths {
    /// 初始化并确保数据目录存在
    pub fn init() -> Result<Self, String> {
        let base_dir = if let Some(proj) = ProjectDirs::from("app", "sonora", "Sonora") {
            proj.data_dir().to_path_buf()
        } else {
            PathBuf::from(".")
        };
        Self::from_base_dir(&base_dir)
    }

    pub fn from_base_dir(base_dir: &Path) -> Result<Self, String> {
        let covers_dir = base_dir.join("covers");
        fs::create_dir_all(base_dir).map_err(|e| format!("创建数据目录失败: {e}"))?;
        fs::create_dir_all(&covers_dir).map_err(|e| format!("创建封面目录失败: {e}"))?;
        Ok(Self {
            data_dir: base_dir.to_path_buf(),
            config_path: base_dir.join("config.json"),
            db_path: base_dir.join("library.db"),
            covers_dir,
            spotify_token_path: base_dir.join("spotify_tokens.json"),
        })
    }
}

/// 线程安全配置管理器
#[derive(Clone)]
pub struct ConfigManager {
    path: PathBuf,
    inner: Arc<RwLock<AppConfig>>,
}

impl ConfigManager {
    pub fn load(path: PathBuf) -> Self {
        let mut cfg = match fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str::<AppConfig>(&raw).unwrap_or_default(),
            Err(_) => AppConfig::default(),
        };
        if cfg.shuffle && cfg.shuffle_mode == ShuffleMode::Off {
            cfg.shuffle_mode = ShuffleMode::Standard;
        }
        cfg.shuffle = cfg.shuffle_mode != ShuffleMode::Off;
        Self {
            path,
            inner: Arc::new(RwLock::new(cfg)),
        }
    }

    pub fn get(&self) -> AppConfig {
        self.inner.read().clone()
    }

    pub fn update<F>(&self, f: F) -> Result<AppConfig, String>
    where
        F: FnOnce(&mut AppConfig),
    {
        let snapshot = {
            let mut guard = self.inner.write();
            f(&mut guard);
            guard.clone()
        };
        self.save_snapshot(&snapshot)?;
        Ok(snapshot)
    }

    fn save_snapshot(&self, cfg: &AppConfig) -> Result<(), String> {
        let json = serde_json::to_string_pretty(cfg).map_err(|e| format!("序列化配置失败: {e}"))?;
        let tmp_path = self.path.with_extension("json.tmp");
        fs::write(&tmp_path, json).map_err(|e| format!("写入临时配置失败: {e}"))?;
        fs::rename(&tmp_path, &self.path).map_err(|e| format!("替换配置文件失败: {e}"))?;
        Ok(())
    }
}
