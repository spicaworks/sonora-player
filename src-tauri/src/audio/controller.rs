use crate::audio::analyzer::AudioAnalyzer;
use crate::audio::decoder::{AudioDecoder, DecoderInfo};
use crate::audio::resampler::HighResResampler;
use crate::audio::ring_buffer::{create_audio_ring, AudioRingConsumer, AudioRingProducer};
use crate::audio::wasapi_engine::{
    list_output_devices, pack_sample_buffer_to_wasapi_bytes, NegotiatedStreamSpec,
    WasapiOutputSession, WasapiSampleFormat,
};
use crate::audio::{SampleBuffer, SignalPath, SignalStage};
use crate::config::{ConfigManager, ExclusiveDeliveryMode, OutputMode, RepeatMode, ShuffleMode};
use crate::intelligence::dj::{curate_dj_set, DjSet, DjVibe};
use crate::intelligence::smart_shuffle::{pick_discovery_track, pick_next_smart_track};
use crate::library::db::{LibraryDb, TrackRecord};
use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackStatus {
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerSnapshot {
    pub status: PlaybackStatus,
    pub current_track: Option<TrackRecord>,
    pub queue: Vec<TrackRecord>,
    pub queue_index: Option<usize>,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub output_device_id: Option<String>,
    pub output_device_name: Option<String>,
    pub output_mode: OutputMode,
    pub exclusive_delivery: ExclusiveDeliveryMode,
    pub bit_perfect_lock: bool,
    pub volume: f32,
    pub muted: bool,
    pub supports_hardware_volume: bool,
    pub repeat_mode: RepeatMode,
    pub shuffle: bool,
    pub shuffle_mode: ShuffleMode,
    pub dj_active: bool,
    pub dj_continuous: bool,
    pub dj_vibe: String,
    pub smart_added_ids: Vec<i64>,
    pub signal_path: SignalPath,
    pub last_error: Option<String>,
}

pub enum PlayerCommand {
    PlayTracks {
        tracks: Vec<TrackRecord>,
        start_index: usize,
        initial_position_ms: u64,
    },
    PlayDjSet {
        tracks: Vec<TrackRecord>,
        start_index: usize,
        vibe: String,
        start_paused_for_speech: bool,
    },
    SetDjContinuous(bool),
    ReleaseOutputForSpeech,
    TogglePlay,
    Pause,
    Resume,
    Next,
    Prev,
    Seek(u64),
    SetOutputDevice(Option<String>),
    SetOutputMode(OutputMode),
    SetExclusiveDelivery(ExclusiveDeliveryMode),
    SetBitPerfectLock(bool),
    SetVolume(f32),
    SetMuted(bool),
    SetRepeatMode(RepeatMode),
    SetShuffle(bool),
    SetShuffleMode(ShuffleMode),
    ReorderQueue {
        from_index: usize,
        to_index: usize,
    },
    RemoveFromQueue(usize),
    ClearQueue,
    RestoreSession {
        tracks: Vec<TrackRecord>,
        track_id: Option<i64>,
        position_ms: u64,
    },
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PositionTick {
    pub position_ms: u64,
    pub duration_ms: u64,
}

pub trait ControllerEvents: Send + Sync + 'static {
    fn on_state(&self, snapshot: PlayerSnapshot);
    fn on_position(&self, tick: PositionTick);
    fn on_device_disconnected(&self, device_name: String, message: String);
    fn on_error(&self, message: String);
    fn on_dj_set_updated(&self, set: DjSet);
}

#[derive(Clone)]
pub struct AudioController {
    cmd_tx: Sender<PlayerCommand>,
    snapshot: Arc<RwLock<PlayerSnapshot>>,
    active_diag: Arc<RwLock<Option<ActiveStreamDiag>>>,
}

#[derive(Clone)]
struct ActiveStreamDiag {
    spec: NegotiatedStreamSpec,
    shared: Arc<RenderShared>,
}

impl AudioController {
    pub fn spawn<E: ControllerEvents>(
        config: ConfigManager,
        db: LibraryDb,
        analyzer: AudioAnalyzer,
        dj_exclude_ids: Arc<Mutex<HashSet<i64>>>,
        events: E,
    ) -> Self {
        let cfg = config.get();
        let initial_snapshot = PlayerSnapshot {
            status: PlaybackStatus::Stopped,
            current_track: None,
            queue: Vec::new(),
            queue_index: None,
            position_ms: cfg.last_position_ms,
            duration_ms: 0,
            output_device_id: cfg.output_device_id.clone(),
            output_device_name: cfg.output_device_name.clone(),
            output_mode: cfg.output_mode,
            exclusive_delivery: cfg.exclusive_delivery,
            bit_perfect_lock: cfg.bit_perfect_lock,
            volume: cfg.volume,
            muted: cfg.muted,
            supports_hardware_volume: false,
            repeat_mode: cfg.repeat_mode,
            shuffle: cfg.shuffle_mode != ShuffleMode::Off,
            shuffle_mode: cfg.shuffle_mode,
            dj_active: false,
            dj_continuous: cfg.dj_continuous,
            dj_vibe: cfg.dj_vibe.clone(),
            smart_added_ids: Vec::new(),
            signal_path: SignalPath::default(),
            last_error: None,
        };

        let snapshot = Arc::new(RwLock::new(initial_snapshot));
        let active_diag = Arc::new(RwLock::new(None));
        let snapshot_clone = Arc::clone(&snapshot);
        let diag_clone = Arc::clone(&active_diag);
        let (cmd_tx, cmd_rx) = unbounded();

        thread::Builder::new()
            .name("sonora-audio-control".into())
            .spawn(move || {
                let mut engine = EngineRuntime::new(
                    config,
                    db,
                    analyzer,
                    snapshot_clone,
                    diag_clone,
                    dj_exclude_ids,
                    events,
                );
                engine.run(cmd_rx);
            })
            .expect("启动音频控制协调线程失败");

        Self {
            cmd_tx,
            snapshot,
            active_diag,
        }
    }

    pub fn send(&self, cmd: PlayerCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn snapshot(&self) -> PlayerSnapshot {
        let mut snap = self.snapshot.read().clone();
        if let Some(ref diag) = *self.active_diag.read() {
            if let Some(stage) = snap
                .signal_path
                .stages
                .iter_mut()
                .find(|s| s.kind == "output")
            {
                stage.detail = format_output_stage_detail(&diag.spec, &diag.shared);
            }
        }
        snap
    }
}

/// 渲染线程与控制/解码线程共享的无锁原子状态块
struct RenderShared {
    paused: AtomicBool,
    stop_flag: AtomicBool,
    flush_req: AtomicU64,
    flush_ack: AtomicU64,
    stream_eof: AtomicBool,
    stream_drained: AtomicBool,
    device_disconnected: AtomicBool,
    rendered_frames: AtomicU64,
    buffered_frames: AtomicU64,
    ring_underruns: AtomicU64,
    hw_underruns: AtomicU64,
    hw_vol_seq: AtomicU64,
    hw_vol_scalar_bits: AtomicU32,
    hw_muted: AtomicBool,
    /// f64::NAN 表示 None（100% Bit-Perfect 零乘算直通）
    sw_gain_bits: AtomicU64,
    fatal_error: Mutex<Option<String>>,
}

impl RenderShared {
    fn new(
        paused: bool,
        hw_vol_scalar: f32,
        hw_muted: bool,
        sw_gain_opt: Option<f64>,
    ) -> Self {
        Self {
            paused: AtomicBool::new(paused),
            stop_flag: AtomicBool::new(false),
            flush_req: AtomicU64::new(0),
            flush_ack: AtomicU64::new(0),
            stream_eof: AtomicBool::new(false),
            stream_drained: AtomicBool::new(false),
            device_disconnected: AtomicBool::new(false),
            rendered_frames: AtomicU64::new(0),
            buffered_frames: AtomicU64::new(0),
            ring_underruns: AtomicU64::new(0),
            hw_underruns: AtomicU64::new(0),
            hw_vol_seq: AtomicU64::new(1),
            hw_vol_scalar_bits: AtomicU32::new(hw_vol_scalar.to_bits()),
            hw_muted: AtomicBool::new(hw_muted),
            sw_gain_bits: AtomicU64::new(sw_gain_opt.unwrap_or(f64::NAN).to_bits()),
            fatal_error: Mutex::new(None),
        }
    }

    fn load_sw_gain(&self) -> Option<f64> {
        let v = f64::from_bits(self.sw_gain_bits.load(Ordering::Relaxed));
        if v.is_nan() {
            None
        } else {
            Some(v)
        }
    }

    fn store_sw_gain(&self, opt: Option<f64>) {
        self.sw_gain_bits
            .store(opt.unwrap_or(f64::NAN).to_bits(), Ordering::Relaxed);
    }

    fn store_hw_volume(&self, scalar: f32, muted: bool) {
        self.hw_vol_scalar_bits
            .store(scalar.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.hw_muted.store(muted, Ordering::Relaxed);
        self.hw_vol_seq.fetch_add(1, Ordering::Release);
    }
}

struct PreloadedNext {
    index: usize,
    track: TrackRecord,
    decoder: AudioDecoder,
    discovery_track: Option<TrackRecord>,
    appended_dj_set: Option<DjSet>,
}

struct TrackSpan {
    span_id: u64,
    queue_index: usize,
    track: TrackRecord,
    decoder_info: DecoderInfo,
    start_frame: u64,
    end_frame: Option<u64>,
    base_ms: u64,
    duration_ms: u64,
}

enum DecoderCmd {
    Seek {
        target_ms: u64,
        reply_tx: Sender<Result<u64, String>>,
    },
    QueueGaplessNext {
        span_id: u64,
        next: PreloadedNext,
    },
    ClearGaplessNext,
    Stop,
}

enum DecoderEvent {
    TrackEnded {
        span_id: u64,
        end_frame: u64,
    },
    GaplessStarted {
        span_id: u64,
        queue_index: usize,
        track: TrackRecord,
        decoder_info: DecoderInfo,
        start_frame: u64,
        duration_ms: u64,
    },
    Error(String),
}

enum PersistMsg {
    SaveSession {
        queue_ids: Vec<i64>,
        track_id: Option<i64>,
        position_ms: u64,
    },
    RecordPlay {
        track_id: i64,
        completed: bool,
    },
}

struct ActiveStream {
    spec: NegotiatedStreamSpec,
    shared: Arc<RenderShared>,
    dec_cmd_tx: Sender<DecoderCmd>,
    dec_event_rx: Receiver<DecoderEvent>,
    dec_thread: Option<JoinHandle<()>>,
    render_thread: Option<JoinHandle<()>>,
}

impl ActiveStream {
    fn shutdown(mut self) {
        let _ = self.dec_cmd_tx.send(DecoderCmd::Stop);
        self.shared.stop_flag.store(true, Ordering::Release);
        if let Some(h) = self.dec_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.render_thread.take() {
            let _ = h.join();
        }
    }
}

struct EngineRuntime<E: ControllerEvents> {
    config: ConfigManager,
    db: LibraryDb,
    analyzer: AudioAnalyzer,
    snapshot: Arc<RwLock<PlayerSnapshot>>,
    active_diag: Arc<RwLock<Option<ActiveStreamDiag>>>,
    events: E,

    status: PlaybackStatus,
    queue: Vec<TrackRecord>,
    queue_index: Option<usize>,
    position_ms: u64,
    duration_ms: u64,
    last_error: Option<String>,

    output_device_id: Option<String>,
    output_device_name: Option<String>,
    output_mode: OutputMode,
    exclusive_delivery: ExclusiveDeliveryMode,
    bit_perfect_lock: bool,
    volume: f32,
    muted: bool,
    repeat_mode: RepeatMode,
    shuffle_mode: ShuffleMode,
    dj_active: bool,
    dj_continuous: bool,
    dj_vibe: String,
    dj_exclude_ids: Arc<Mutex<HashSet<i64>>>,
    pending_dj_set_on_transition: Option<(i64, DjSet)>,
    smart_added_ids: Vec<i64>,
    recent_track_ids: Vec<i64>,
    current_track_recorded: bool,

    active_stream: Option<ActiveStream>,
    spans: VecDeque<TrackSpan>,
    next_span_seq: u64,

    paused_decoder: Option<AudioDecoder>,
    pending_reopen_next: Option<PreloadedNext>,
    preload_rx: Option<Receiver<Option<PreloadedNext>>>,
    preload_requested_span: Option<u64>,

    persist_tx: Sender<PersistMsg>,
    last_position_push: Instant,
    last_state_push: Instant,
    rng_seed: u64,
}

impl<E: ControllerEvents> EngineRuntime<E> {
    fn new(
        config: ConfigManager,
        db: LibraryDb,
        analyzer: AudioAnalyzer,
        snapshot: Arc<RwLock<PlayerSnapshot>>,
        active_diag: Arc<RwLock<Option<ActiveStreamDiag>>>,
        dj_exclude_ids: Arc<Mutex<HashSet<i64>>>,
        events: E,
    ) -> Self {
        let cfg = config.get();
        let mut dev_id = cfg.output_device_id.clone();
        let mut dev_name = cfg.output_device_name.clone();

        if dev_id.is_none() {
            if let Ok(devs) = list_output_devices() {
                if let Some(def) = devs.iter().find(|d| d.is_default).or_else(|| devs.first()) {
                    dev_id = Some(def.id.clone());
                    dev_name = Some(def.name.clone());
                }
            }
        }

        let (persist_tx, persist_rx) = bounded::<PersistMsg>(64);
        let cfg_persist = config.clone();
        let db_persist = db.clone();
        thread::Builder::new()
            .name("sonora-bg-persist".into())
            .spawn(move || {
                while let Ok(first) = persist_rx.recv() {
                    let mut latest_session: Option<(Vec<i64>, Option<i64>, u64)> = None;
                    let mut handle_msg = |msg: PersistMsg| match msg {
                        PersistMsg::SaveSession {
                            queue_ids,
                            track_id,
                            position_ms,
                        } => {
                            latest_session = Some((queue_ids, track_id, position_ms));
                        }
                        PersistMsg::RecordPlay {
                            track_id,
                            completed,
                        } => {
                            let _ = db_persist.record_track_play(track_id, completed);
                        }
                    };
                    handle_msg(first);
                    while let Ok(more) = persist_rx.try_recv() {
                        handle_msg(more);
                    }
                    if let Some((q_ids, tid, pos)) = latest_session {
                        let _ = cfg_persist.update(|c| {
                            c.last_queue = q_ids;
                            c.last_track_id = tid;
                            c.last_position_ms = pos;
                        });
                    }
                }
            })
            .ok();

        Self {
            config,
            db,
            analyzer,
            snapshot,
            active_diag,
            events,
            status: PlaybackStatus::Stopped,
            queue: Vec::new(),
            queue_index: None,
            position_ms: cfg.last_position_ms,
            duration_ms: 0,
            last_error: None,
            output_device_id: dev_id,
            output_device_name: dev_name,
            output_mode: cfg.output_mode,
            exclusive_delivery: cfg.exclusive_delivery,
            bit_perfect_lock: cfg.bit_perfect_lock,
            volume: cfg.volume,
            muted: cfg.muted,
            repeat_mode: cfg.repeat_mode,
            shuffle_mode: cfg.shuffle_mode,
            dj_active: false,
            dj_continuous: cfg.dj_continuous,
            dj_vibe: cfg.dj_vibe,
            dj_exclude_ids,
            pending_dj_set_on_transition: None,
            smart_added_ids: Vec::new(),
            recent_track_ids: Vec::new(),
            current_track_recorded: false,
            active_stream: None,
            spans: VecDeque::new(),
            next_span_seq: 1,
            paused_decoder: None,
            pending_reopen_next: None,
            preload_rx: None,
            preload_requested_span: None,
            persist_tx,
            last_position_push: Instant::now(),
            last_state_push: Instant::now(),
            rng_seed: 0x517cc1b727220a95,
        }
    }

    fn alloc_span_id(&mut self) -> u64 {
        let id = self.next_span_seq;
        self.next_span_seq += 1;
        id
    }

    fn run(&mut self, cmd_rx: Receiver<PlayerCommand>) {
        self.publish_state(true);

        loop {
            while let Ok(cmd) = cmd_rx.try_recv() {
                if matches!(cmd, PlayerCommand::Shutdown) {
                    self.stop_audio_session();
                    self.persist_session();
                    return;
                }
                self.handle_command(cmd);
            }

            if self.status == PlaybackStatus::Playing {
                self.poll_active_stream();

                if self.last_position_push.elapsed() >= Duration::from_millis(140) {
                    self.last_position_push = Instant::now();
                    {
                        let mut guard = self.snapshot.write();
                        guard.position_ms = self.position_ms;
                        guard.duration_ms = self.duration_ms;
                    }
                    self.events.on_position(PositionTick {
                        position_ms: self.position_ms,
                        duration_ms: self.duration_ms,
                    });
                }

                // 监听命令同时每 25ms 轻轮询流状态与预加载，绝不占满单核
                match cmd_rx.recv_timeout(Duration::from_millis(25)) {
                    Ok(cmd) => {
                        if matches!(cmd, PlayerCommand::Shutdown) {
                            self.stop_audio_session();
                            self.persist_session();
                            return;
                        }
                        self.handle_command(cmd);
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                }
            } else {
                match cmd_rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(cmd) => {
                        if matches!(cmd, PlayerCommand::Shutdown) {
                            self.stop_audio_session();
                            self.persist_session();
                            return;
                        }
                        self.handle_command(cmd);
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                }
            }
        }
    }

    fn poll_active_stream(&mut self) {
        // 1. 接收解码线程上报的曲目边界事件与错误
        let mut dec_events = Vec::new();
        let mut dec_err = None;
        if let Some(ref stream) = self.active_stream {
            while let Ok(ev) = stream.dec_event_rx.try_recv() {
                dec_events.push(ev);
            }
        }
        for ev in dec_events {
            match ev {
                DecoderEvent::TrackEnded { span_id, end_frame } => {
                    for s in &mut self.spans {
                        if s.span_id == span_id {
                            s.end_frame = Some(end_frame);
                            break;
                        }
                    }
                }
                DecoderEvent::GaplessStarted {
                    span_id,
                    queue_index,
                    track,
                    decoder_info,
                    start_frame,
                    duration_ms,
                } => {
                    self.spans.push_back(TrackSpan {
                        span_id,
                        queue_index,
                        track,
                        decoder_info,
                        start_frame,
                        end_frame: None,
                        base_ms: 0,
                        duration_ms,
                    });
                }
                DecoderEvent::Error(e) => {
                    dec_err = Some(e);
                }
            }
        }

        if let Some(err) = dec_err {
            self.last_error = Some(err.clone());
            self.events.on_error(err);
            self.pause_internal();
            return;
        }

        // 2. 检查渲染线程健康状态（DAC 断连 / 致命错误）与精确播放帧进度
        let (disconnected, fatal_err, rendered_frames, drained, sr) = {
            let Some(ref stream) = self.active_stream else {
                return;
            };
            let disc = stream.shared.device_disconnected.load(Ordering::Acquire);
            let ferr = stream.shared.fatal_error.lock().take();
            let rf = stream.shared.rendered_frames.load(Ordering::Acquire);
            let dr = stream.shared.stream_drained.load(Ordering::Acquire);
            (disc, ferr, rf, dr, stream.spec.sample_rate.max(1))
        };

        if disconnected {
            let name = self
                .output_device_name
                .clone()
                .unwrap_or_else(|| "当前音频设备".to_string());
            self.handle_device_disconnection(&name);
            return;
        }
        if let Some(err) = fatal_err {
            self.last_error = Some(err.clone());
            self.events.on_error(err);
            self.pause_internal();
            return;
        }

        // 3. 当 DAC 真实播过无缝拼接边界帧时，精确推进当前曲目状态
        let mut transitioned_gapless = false;
        while self.spans.len() > 1 {
            let should_pop = self
                .spans
                .front()
                .and_then(|f| f.end_frame)
                .is_some_and(|ef| rendered_frames >= ef);
            if !should_pop {
                break;
            }
            if let Some(finished) = self.spans.pop_front() {
                self.record_track_outcome_async(finished.track.id, true, finished.duration_ms);
            }
            let next_cur = self
                .spans
                .front()
                .map(|cur| (cur.track.id, cur.queue_index, cur.duration_ms));
            if let Some((tid, q_idx, dur)) = next_cur {
                self.push_recent_track(tid);
                self.current_track_recorded = false;
                self.queue_index = Some(q_idx);
                self.duration_ms = dur;
                self.preload_requested_span = None;
                transitioned_gapless = true;

                if let Some((pending_tid, _)) = &self.pending_dj_set_on_transition {
                    if *pending_tid == tid {
                        if let Some((_, new_set)) = self.pending_dj_set_on_transition.take() {
                            self.events.on_dj_set_updated(new_set);
                        }
                    }
                }
            }
        }

        if let Some(cur) = self.spans.front() {
            let played_in_span = rendered_frames.saturating_sub(cur.start_frame);
            let elapsed_ms = (played_in_span as u128 * 1000 / sr as u128) as u64;
            self.position_ms = (cur.base_ms + elapsed_ms).min(self.duration_ms);
        }

        if transitioned_gapless {
            self.persist_session();
            self.publish_state(true);
        }

        // 4. 后台低耦合预加载下一首（每首最后 15 秒最多触发一次）
        self.maybe_preload_next();

        // 5. 当前流完全播干排空后处理切流（如 48k → 96k）或自然停止
        if drained {
            if let Some(next) = self.pending_reopen_next.take() {
                self.record_current_track_outcome(true);
                if let Some((pending_tid, _)) = &self.pending_dj_set_on_transition {
                    if *pending_tid == next.track.id {
                        if let Some((_, new_set)) = self.pending_dj_set_on_transition.take() {
                            self.events.on_dj_set_updated(new_set);
                        }
                    }
                }
                self.start_track_with_opened_decoder(
                    next.index,
                    next.track,
                    next.decoder,
                    0,
                );
                return;
            }

            if let Some(next_idx) = self.pick_next_index_sync(1, false) {
                self.record_current_track_outcome(true);
                if let Some(t) = self.queue.get(next_idx) {
                    if let Some((pending_tid, _)) = &self.pending_dj_set_on_transition {
                        if *pending_tid == t.id {
                            if let Some((_, new_set)) = self.pending_dj_set_on_transition.take() {
                                self.events.on_dj_set_updated(new_set);
                            }
                        }
                    }
                }
                self.start_track_at(next_idx, 0);
            } else {
                self.record_current_track_outcome(true);
                self.stop_audio_session();
                self.status = PlaybackStatus::Stopped;
                self.position_ms = 0;
                self.publish_state(true);
            }
        }
    }

    fn handle_command(&mut self, cmd: PlayerCommand) {
        match cmd {
            PlayerCommand::PlayTracks {
                tracks,
                start_index,
                initial_position_ms,
            } => {
                if tracks.is_empty() {
                    return;
                }
                self.dj_active = false;
                self.pending_dj_set_on_transition = None;
                self.smart_added_ids.clear();
                let idx = start_index.min(tracks.len() - 1);
                self.queue = tracks;
                self.queue_index = Some(idx);
                self.cancel_pending_next();
                self.start_track_at(idx, initial_position_ms);
            }
            PlayerCommand::PlayDjSet {
                tracks,
                start_index,
                vibe,
                start_paused_for_speech,
            } => {
                if tracks.is_empty() {
                    return;
                }
                self.dj_active = true;
                self.dj_vibe = vibe;
                self.pending_dj_set_on_transition = None;
                self.smart_added_ids.clear();
                let idx = start_index.min(tracks.len() - 1);
                self.queue = tracks;
                self.queue_index = Some(idx);
                self.cancel_pending_next();
                if start_paused_for_speech {
                    self.stop_audio_session();
                    self.paused_decoder = None;
                    self.duration_ms = self.queue[idx].duration_ms;
                    self.position_ms = 0;
                    self.status = PlaybackStatus::Paused;
                    self.persist_session();
                    self.publish_state(true);
                } else {
                    self.start_track_at(idx, 0);
                }
            }
            PlayerCommand::SetDjContinuous(cont) => {
                self.dj_continuous = cont;
                self.cancel_pending_next();
                self.publish_state(true);
            }
            PlayerCommand::ReleaseOutputForSpeech => {
                self.stop_audio_session();
                self.status = PlaybackStatus::Paused;
                self.persist_session();
                self.publish_state(true);
            }
            PlayerCommand::TogglePlay => match self.status {
                PlaybackStatus::Playing => self.pause_internal(),
                PlaybackStatus::Paused => self.resume_internal(),
                PlaybackStatus::Stopped => {
                    if let Some(idx) = self.queue_index {
                        let pos = self.position_ms;
                        self.start_track_at(idx, pos);
                    } else if !self.queue.is_empty() {
                        self.start_track_at(0, 0);
                    }
                }
            },
            PlayerCommand::Pause => self.pause_internal(),
            PlayerCommand::Resume => self.resume_internal(),
            PlayerCommand::Next => self.advance_track(1, true),
            PlayerCommand::Prev => {
                if self.position_ms > 3000 {
                    self.seek_internal(0);
                } else {
                    self.advance_track(-1, true);
                }
            }
            PlayerCommand::Seek(ms) => self.seek_internal(ms),
            PlayerCommand::SetOutputDevice(dev_id) => {
                let mut dev_name = None;
                if let Some(ref id) = dev_id {
                    if let Ok(devs) = list_output_devices() {
                        dev_name = devs.into_iter().find(|d| &d.id == id).map(|d| d.name);
                    }
                }
                self.output_device_id = dev_id.clone();
                self.output_device_name = dev_name.clone();
                let _ = self.config.update(|c| {
                    c.output_device_id = dev_id;
                    c.output_device_name = dev_name;
                });
                self.reopen_stream_preserving_position();
            }
            PlayerCommand::SetOutputMode(mode) => {
                self.output_mode = mode;
                let _ = self.config.update(|c| c.output_mode = mode);
                self.reopen_stream_preserving_position();
            }
            PlayerCommand::SetExclusiveDelivery(delivery) => {
                self.exclusive_delivery = delivery;
                let _ = self.config.update(|c| c.exclusive_delivery = delivery);
                if self.output_mode == OutputMode::Exclusive {
                    self.reopen_stream_preserving_position();
                } else {
                    self.publish_state(true);
                }
            }
            PlayerCommand::SetBitPerfectLock(locked) => {
                self.bit_perfect_lock = locked;
                if locked {
                    self.volume = 1.0;
                    self.muted = false;
                }
                let vol = self.volume;
                let muted = self.muted;
                let _ = self.config.update(|c| {
                    c.bit_perfect_lock = locked;
                    c.volume = vol;
                    c.muted = muted;
                });
                self.apply_volume_to_session();
                self.publish_state(true);
            }
            PlayerCommand::SetVolume(vol) => {
                let clamped = vol.clamp(0.0, 1.0);
                if self.bit_perfect_lock && clamped < 0.999 {
                    self.publish_state(true);
                    return;
                }
                self.volume = clamped;
                let _ = self.config.update(|c| c.volume = clamped);
                self.apply_volume_to_session();
                self.publish_state(true);
            }
            PlayerCommand::SetMuted(m) => {
                self.muted = m;
                let _ = self.config.update(|c| c.muted = m);
                self.apply_volume_to_session();
                self.publish_state(true);
            }
            PlayerCommand::SetRepeatMode(mode) => {
                self.repeat_mode = mode;
                self.cancel_pending_next();
                let _ = self.config.update(|c| c.repeat_mode = mode);
                self.publish_state(true);
            }
            PlayerCommand::SetShuffle(shuf) => {
                let mode = if shuf {
                    ShuffleMode::Standard
                } else {
                    ShuffleMode::Off
                };
                self.shuffle_mode = mode;
                self.cancel_pending_next();
                let _ = self.config.update(|c| {
                    c.shuffle_mode = mode;
                    c.shuffle = shuf;
                });
                self.publish_state(true);
            }
            PlayerCommand::SetShuffleMode(mode) => {
                self.shuffle_mode = mode;
                self.cancel_pending_next();
                let _ = self.config.update(|c| {
                    c.shuffle_mode = mode;
                    c.shuffle = mode != ShuffleMode::Off;
                });
                self.publish_state(true);
            }
            PlayerCommand::ReorderQueue {
                from_index,
                to_index,
            } => {
                if from_index < self.queue.len()
                    && to_index < self.queue.len()
                    && from_index != to_index
                {
                    let current_id = self.queue_index.and_then(|i| self.queue.get(i).map(|t| t.id));
                    let item = self.queue.remove(from_index);
                    self.queue.insert(to_index, item);
                    if let Some(cid) = current_id {
                        self.queue_index = self.queue.iter().position(|t| t.id == cid);
                        if let Some(front) = self.spans.front_mut() {
                            if let Some(new_i) = self.queue_index {
                                front.queue_index = new_i;
                            }
                        }
                    }
                    self.cancel_pending_next();
                    self.persist_session();
                    self.publish_state(true);
                }
            }
            PlayerCommand::RemoveFromQueue(idx) => {
                if idx < self.queue.len() {
                    let was_current = self.queue_index == Some(idx);
                    self.queue.remove(idx);
                    if self.queue.is_empty() {
                        self.queue_index = None;
                        self.stop_audio_session();
                        self.status = PlaybackStatus::Stopped;
                        self.position_ms = 0;
                        self.duration_ms = 0;
                    } else if was_current {
                        let next_i = idx.min(self.queue.len() - 1);
                        self.queue_index = Some(next_i);
                        self.start_track_at(next_i, 0);
                    } else if let Some(cur) = self.queue_index {
                        if idx < cur {
                            let new_cur = cur - 1;
                            self.queue_index = Some(new_cur);
                            if let Some(front) = self.spans.front_mut() {
                                front.queue_index = new_cur;
                            }
                        }
                    }
                    self.cancel_pending_next();
                    self.persist_session();
                    self.publish_state(true);
                }
            }
            PlayerCommand::ClearQueue => {
                self.queue.clear();
                self.queue_index = None;
                self.cancel_pending_next();
                self.stop_audio_session();
                self.status = PlaybackStatus::Stopped;
                self.position_ms = 0;
                self.duration_ms = 0;
                self.persist_session();
                self.publish_state(true);
            }
            PlayerCommand::RestoreSession {
                tracks,
                track_id,
                position_ms,
            } => {
                if !tracks.is_empty() {
                    self.queue = tracks;
                    self.queue_index = track_id
                        .and_then(|tid| self.queue.iter().position(|t| t.id == tid))
                        .or(Some(0));
                    if let Some(idx) = self.queue_index {
                        self.duration_ms = self.queue[idx].duration_ms;
                        self.position_ms = position_ms.min(self.duration_ms);
                    }
                    self.status = PlaybackStatus::Paused;
                    self.publish_state(true);
                }
            }
            PlayerCommand::Shutdown => {}
        }
    }

    fn cancel_pending_next(&mut self) {
        self.pending_reopen_next = None;
        self.pending_dj_set_on_transition = None;
        self.preload_rx = None;
        self.preload_requested_span = None;
        if let Some(ref stream) = self.active_stream {
            let _ = stream.dec_cmd_tx.send(DecoderCmd::ClearGaplessNext);
        }
    }

    /// 将新策展的一组 DJ 曲目追加到队列末尾，并在队列过长时安全裁剪早先已播完曲目以防内存增长
    fn append_dj_set_and_trim(&mut self, new_set: &DjSet) -> usize {
        let mut first_idx = self.queue.len();
        for ct in &new_set.tracks {
            self.queue.push(ct.track.clone());
        }

        if self.queue.len() > 60 {
            if let Some(cur_idx) = self.queue_index {
                if cur_idx > 25 && first_idx > 15 {
                    let trim = (cur_idx - 15).min(first_idx);
                    if trim > 0 {
                        self.queue.drain(..trim);
                        self.queue_index = Some(cur_idx - trim);
                        first_idx -= trim;
                        for span in &mut self.spans {
                            span.queue_index = span.queue_index.saturating_sub(trim);
                        }
                    }
                }
            }
        }

        first_idx
    }

    fn start_track_at(&mut self, idx: usize, start_ms: u64) {
        self.record_current_track_outcome(false);
        let Some(track) = self.queue.get(idx).cloned() else {
            return;
        };

        let mut dec = match AudioDecoder::open(&track, Some(384_000)) {
            Ok(d) => d,
            Err(e) => {
                // 解码打开失败时彻底清理旧音频会话与进度残留，避免界面错显上一首歌的时间
                self.stop_audio_session();
                self.paused_decoder = None;
                self.queue_index = Some(idx);
                self.duration_ms = track.duration_ms;
                self.position_ms = 0;
                self.last_error = Some(e.clone());
                self.events.on_error(e);
                self.status = PlaybackStatus::Stopped;
                self.publish_state(true);
                return;
            }
        };

        if start_ms > 0 {
            let _ = dec.seek_relative_ms(start_ms);
        }

        self.start_track_with_opened_decoder(idx, track, dec, start_ms);
    }

    fn start_track_with_opened_decoder(
        &mut self,
        idx: usize,
        track: TrackRecord,
        dec: AudioDecoder,
        start_ms: u64,
    ) {
        self.stop_audio_session();

        let dinfo = dec.info().clone();
        self.push_recent_track(track.id);
        self.current_track_recorded = false;
        self.queue_index = Some(idx);
        self.duration_ms = track.duration_ms;
        self.position_ms = start_ms.min(track.duration_ms);
        self.last_error = None;
        self.paused_decoder = None;

        // 先尝试按给定格式在专属渲染线程内开启 WASAPI 会话，确保全流程在统一音频线程运行
        let span_id = self.alloc_span_id();
        match self.spawn_active_stream(span_id, idx, track.clone(), dec, &dinfo, start_ms) {
            Ok(stream) => {
                self.output_device_id = Some(stream.spec.device_id.clone());
                self.output_device_name = Some(stream.spec.device_name.clone());
                self.spans.clear();
                self.spans.push_back(TrackSpan {
                    span_id,
                    queue_index: idx,
                    track,
                    decoder_info: dinfo,
                    start_frame: 0,
                    end_frame: None,
                    base_ms: start_ms.min(self.duration_ms),
                    duration_ms: self.duration_ms,
                });
                *self.active_diag.write() = Some(ActiveStreamDiag {
                    spec: stream.spec.clone(),
                    shared: Arc::clone(&stream.shared),
                });
                self.active_stream = Some(stream);
                self.status = PlaybackStatus::Playing;
                self.analyzer.set_active(true);
                self.apply_volume_to_session();
                self.persist_session();
                self.publish_state(true);
            }
            Err(e) => {
                self.last_error = Some(e.clone());
                self.events.on_error(e);
                self.status = PlaybackStatus::Stopped;
                self.publish_state(true);
            }
        }
    }

    fn spawn_active_stream(
        &self,
        span_id: u64,
        queue_index: usize,
        track: TrackRecord,
        decoder: AudioDecoder,
        dinfo: &DecoderInfo,
        start_ms: u64,
    ) -> Result<ActiveStream, String> {
        let dev_id = self.output_device_id.clone();
        let mode = self.output_mode;
        let delivery = self.exclusive_delivery;
        let src_sr = dinfo.decoded_sample_rate;
        let src_bd = dinfo.decoded_bit_depth;
        let src_ch = dinfo.channels;

        let initial_sw_gain = self.compute_software_gain_for_hw(false);
        let hw_scalar = if self.bit_perfect_lock {
            1.0
        } else {
            self.volume
        };
        let shared = Arc::new(RenderShared::new(
            false,
            hw_scalar,
            self.muted,
            initial_sw_gain,
        ));

        let (spec_tx, spec_rx) = bounded::<Result<NegotiatedStreamSpec, String>>(1);
        let (ring_tx, ring_rx) = bounded::<AudioRingProducer>(1);
        let analyzer = self.analyzer.clone();
        let shared_render = Arc::clone(&shared);

        // 1. 实时 WASAPI 渲染线程（独占创建并持有 WasapiOutputSession）
        let render_thread = thread::Builder::new()
            .name("sonora-wasapi-render".into())
            .spawn(move || {
                let mut sess = match WasapiOutputSession::open(
                    dev_id.as_deref(),
                    mode,
                    delivery,
                    src_sr,
                    src_bd,
                    src_ch,
                ) {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = spec_tx.send(Err(e));
                        return;
                    }
                };

                let spec = sess.spec.clone();
                // 分配至少 2.5 秒的 SPSC 无锁音频帧环形缓冲区（约 1~2 MB，稳健抗任何磁盘与系统抖动）
                let target_ring_frames = ((spec.sample_rate as usize) * 5 / 2)
                    .max(spec.buffer_frames as usize * 8);
                let frame_bytes =
                    (spec.channels as usize) * (spec.format.container_bits() as usize / 8);
                let (producer, mut consumer) = create_audio_ring(target_ring_frames, frame_bytes);

                let _ = ring_tx.send(producer);
                let _ = spec_tx.send(Ok(spec.clone()));

                run_wasapi_render_loop(
                    &mut sess,
                    &mut consumer,
                    &shared_render,
                    &analyzer,
                );
            })
            .map_err(|e| format!("启动 WASAPI 实时渲染线程失败: {e}"))?;

        let spec = match spec_rx.recv() {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                let _ = render_thread.join();
                return Err(e);
            }
            Err(_) => {
                let _ = render_thread.join();
                return Err("WASAPI 渲染线程初始化意外退出".to_string());
            }
        };

        let producer = match ring_rx.recv() {
            Ok(p) => p,
            Err(_) => {
                shared.stop_flag.store(true, Ordering::Release);
                let _ = render_thread.join();
                return Err("创建音频环形缓冲区失败".to_string());
            }
        };

        // 依据协商结果精确更新是否走硬件控音还是 TPDF 软件衰减
        let exact_sw_gain = self.compute_software_gain_for_hw(spec.supports_hardware_volume);
        shared.store_sw_gain(exact_sw_gain);

        let (dec_cmd_tx, dec_cmd_rx) = unbounded::<DecoderCmd>();
        let (dec_event_tx, dec_event_rx) = unbounded::<DecoderEvent>();
        let shared_dec = Arc::clone(&shared);
        let spec_dec = spec.clone();

        // 2. 独立解码生产线程（负责 Symphonia/DSD 解码 + 可选 F64 重采样 + 原生位格式打包）
        let dec_thread = thread::Builder::new()
            .name("sonora-audio-decoder".into())
            .spawn(move || {
                run_decoder_producer_loop(
                    span_id,
                    queue_index,
                    track,
                    decoder,
                    start_ms > 0,
                    spec_dec,
                    producer,
                    shared_dec,
                    dec_cmd_rx,
                    dec_event_tx,
                );
            })
            .map_err(|e| {
                shared.stop_flag.store(true, Ordering::Release);
                format!("启动音频解码线程失败: {e}")
            })?;

        Ok(ActiveStream {
            spec,
            shared,
            dec_cmd_tx,
            dec_event_rx,
            dec_thread: Some(dec_thread),
            render_thread: Some(render_thread),
        })
    }

    fn reopen_stream_preserving_position(&mut self) {
        let was_playing = self.status == PlaybackStatus::Playing;
        let cur_idx = self.queue_index;
        let cur_pos = self.position_ms;
        self.stop_audio_session();

        if let Some(idx) = cur_idx {
            if was_playing {
                self.start_track_at(idx, cur_pos);
            } else {
                self.publish_state(true);
            }
        } else {
            self.publish_state(true);
        }
    }

    fn pause_internal(&mut self) {
        if self.status != PlaybackStatus::Playing {
            return;
        }
        self.status = PlaybackStatus::Paused;
        self.analyzer.set_active(false);
        if let Some(ref stream) = self.active_stream {
            stream.shared.paused.store(true, Ordering::Release);
        }
        self.persist_session();
        self.publish_state(true);
    }

    fn resume_internal(&mut self) {
        if self.status == PlaybackStatus::Playing {
            return;
        }
        if let Some(ref stream) = self.active_stream {
            if !stream.shared.stream_drained.load(Ordering::Acquire) {
                self.status = PlaybackStatus::Playing;
                self.analyzer.set_active(true);
                stream.shared.paused.store(false, Ordering::Release);
                self.apply_volume_to_session();
                self.publish_state(true);
                return;
            }
        }
        if let Some(idx) = self.queue_index {
            let pos = self.position_ms;
            self.start_track_at(idx, pos);
        }
    }

    fn seek_internal(&mut self, target_ms: u64) {
        let clamped = target_ms.min(self.duration_ms);
        self.position_ms = clamped;
        self.cancel_pending_next();

        let Some(ref stream) = self.active_stream else {
            self.publish_state(true);
            return;
        };

        let was_playing = self.status == PlaybackStatus::Playing;

        // 1. 屏障握手：暂停渲染线程并由消费者清空旧环形缓冲（维持 SPSC 单写者不变式）
        stream.shared.paused.store(true, Ordering::Release);
        let req = stream.shared.flush_req.load(Ordering::Relaxed) + 1;
        stream.shared.flush_req.store(req, Ordering::Release);
        let wait_start = Instant::now();
        while stream.shared.flush_ack.load(Ordering::Acquire) < req {
            if wait_start.elapsed() > Duration::from_millis(500) {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }

        // 2. 指令解码线程 Seek 并等待返回当前写入帧锚点
        let (reply_tx, reply_rx) = bounded(1);
        let _ = stream.dec_cmd_tx.send(DecoderCmd::Seek {
            target_ms: clamped,
            reply_tx,
        });

        match reply_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(anchor_frame)) => {
                stream
                    .shared
                    .rendered_frames
                    .store(anchor_frame, Ordering::Release);
                stream.shared.stream_eof.store(false, Ordering::Release);
                stream.shared.stream_drained.store(false, Ordering::Release);

                if let Some(mut cur_span) = self.spans.pop_front() {
                    self.spans.clear();
                    cur_span.start_frame = anchor_frame;
                    cur_span.end_frame = None;
                    cur_span.base_ms = clamped;
                    self.spans.push_back(cur_span);
                }

                if was_playing {
                    // 等最多 60ms 让解码线程先灌入首段 Seek 后音频，再唤醒渲染线程
                    let prefill_wait = Instant::now();
                    while stream.shared.buffered_frames.load(Ordering::Acquire) < 2048
                        && prefill_wait.elapsed() < Duration::from_millis(60)
                    {
                        thread::sleep(Duration::from_millis(2));
                    }
                    stream.shared.paused.store(false, Ordering::Release);
                }
            }
            Ok(Err(e)) => {
                self.events.on_error(e);
            }
            Err(_) => {
                self.events.on_error("音频 Seek 响应超时".to_string());
            }
        }

        self.persist_session();
        self.publish_state(true);
    }

    fn advance_track(&mut self, dir: i32, user_initiated: bool) {
        if let Some(next_idx) = self.pick_next_index_sync(dir, user_initiated) {
            if let Some(t) = self.queue.get(next_idx) {
                if let Some((pending_tid, _)) = &self.pending_dj_set_on_transition {
                    if *pending_tid == t.id {
                        if let Some((_, new_set)) = self.pending_dj_set_on_transition.take() {
                            self.events.on_dj_set_updated(new_set);
                        }
                    }
                }
            }
            self.start_track_at(next_idx, 0);
        } else {
            self.stop_audio_session();
            self.status = PlaybackStatus::Stopped;
            self.position_ms = 0;
            self.publish_state(true);
        }
    }

    fn maybe_preload_next(&mut self) {
        // 先收割已完成的后台预加载任务
        if let Some(ref rx) = self.preload_rx {
            match rx.try_recv() {
                Ok(Some(mut pre)) => {
                    self.preload_rx = None;
                    if let Some(new_set) = pre.appended_dj_set.take() {
                        let first_tid = new_set
                            .tracks
                            .first()
                            .map(|c| c.track.id)
                            .unwrap_or(pre.track.id);
                        pre.index = self.append_dj_set_and_trim(&new_set);
                        self.pending_dj_set_on_transition = Some((first_tid, new_set));
                        self.publish_state(true);
                    } else if let Some(disc) = pre.discovery_track.take() {
                        pre.index = self.queue.len();
                        self.smart_added_ids.push(disc.id);
                        self.queue.push(disc);
                    }
                    let can_gapless_reuse = self.active_stream.as_ref().is_some_and(|s| {
                        let ni = pre.decoder.info();
                        !s.shared.device_disconnected.load(Ordering::Relaxed)
                            && (self.output_mode == OutputMode::Shared
                                || (s.spec.sample_rate == ni.decoded_sample_rate
                                    && s.spec.channels == ni.channels
                                    && s.spec.format.valid_bits() as u32 == ni.decoded_bit_depth))
                    });

                    if can_gapless_reuse {
                        let new_span_id = self.alloc_span_id();
                        if let Some(ref stream) = self.active_stream {
                            let _ = stream.dec_cmd_tx.send(DecoderCmd::QueueGaplessNext {
                                span_id: new_span_id,
                                next: pre,
                            });
                        }
                    } else {
                        self.pending_reopen_next = Some(pre);
                    }
                    return;
                }
                Ok(None) | Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.preload_rx = None;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => return,
            }
        }

        // 若已经预加载到跨采样率下一首，或已在排队 Gapless 下一首，不再重复启动
        if self.pending_reopen_next.is_some() || self.spans.len() > 1 {
            return;
        }
        let Some(cur_span) = self.spans.front() else {
            return;
        };
        if self.preload_requested_span == Some(cur_span.span_id) {
            return;
        }
        if self.duration_ms > 0 && self.duration_ms.saturating_sub(self.position_ms) > 15_000 {
            return;
        }

        // 每首曲目最后 15 秒严格只触发一次后台异步挑选 + 预打开解码器（Smart Shuffle 与 DJ 续展查库也在后台完成！）
        self.preload_requested_span = Some(cur_span.span_id);

        let queue = self.queue.clone();
        let cur_idx = cur_span.queue_index;
        let repeat_mode = self.repeat_mode;
        let shuffle_mode = self.shuffle_mode;
        let dj_active = self.dj_active;
        let dj_continuous = self.dj_continuous;
        let dj_vibe = self.dj_vibe.clone();
        let dj_exclude_ids = Arc::clone(&self.dj_exclude_ids);
        let recent_ids = self.recent_track_ids.clone();
        let db = self.db.clone();
        self.rng_seed = self
            .rng_seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1);
        let seed = self.rng_seed;

        let (tx, rx) = bounded(1);
        self.preload_rx = Some(rx);
        thread::Builder::new()
            .name("sonora-preload".into())
            .spawn(move || {
                let picked = pick_next_index_off_thread(
                    &queue,
                    cur_idx,
                    1,
                    false,
                    repeat_mode,
                    shuffle_mode,
                    dj_active,
                    dj_continuous,
                    &dj_vibe,
                    &dj_exclude_ids,
                    &recent_ids,
                    &db,
                    seed,
                );
                let res = picked.and_then(|(next_idx, track, disc, dj_set)| {
                    AudioDecoder::open(&track, Some(384_000))
                        .ok()
                        .map(|decoder| PreloadedNext {
                            index: next_idx,
                            track,
                            decoder,
                            discovery_track: disc,
                            appended_dj_set: dj_set,
                        })
                });
                let _ = tx.send(res);
            })
            .ok();
    }

    fn pick_next_index_sync(&mut self, dir: i32, user_initiated: bool) -> Option<usize> {
        let cur = self.queue_index.unwrap_or(0);
        self.rng_seed = self
            .rng_seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1);
        let (idx, _, disc, dj_set) = pick_next_index_off_thread(
            &self.queue,
            cur,
            dir,
            user_initiated,
            self.repeat_mode,
            self.shuffle_mode,
            self.dj_active,
            self.dj_continuous,
            &self.dj_vibe,
            &self.dj_exclude_ids,
            &self.recent_track_ids,
            &self.db,
            self.rng_seed,
        )?;
        if let Some(new_set) = dj_set {
            let first_tid = new_set.tracks.first().map(|c| c.track.id).unwrap_or(0);
            let first_idx = self.append_dj_set_and_trim(&new_set);
            self.pending_dj_set_on_transition = Some((first_tid, new_set));
            return Some(first_idx);
        }
        if let Some(d) = disc {
            let new_idx = self.queue.len();
            self.smart_added_ids.push(d.id);
            self.queue.push(d);
            return Some(new_idx);
        }
        Some(idx)
    }

    fn push_recent_track(&mut self, id: i64) {
        self.recent_track_ids.push(id);
        if self.recent_track_ids.len() > 24 {
            self.recent_track_ids.remove(0);
        }
    }

    fn record_current_track_outcome(&mut self, natural_end: bool) {
        if self.current_track_recorded {
            return;
        }
        let Some(cur) = self.queue_index.and_then(|i| self.queue.get(i)) else {
            return;
        };
        if self.position_ms < 2_000 && !natural_end {
            return;
        }
        let completed = natural_end
            || self.position_ms >= 25_000
            || (self.duration_ms > 0 && self.position_ms * 10 >= self.duration_ms * 3);
        let _ = self.persist_tx.try_send(PersistMsg::RecordPlay {
            track_id: cur.id,
            completed,
        });
        self.current_track_recorded = true;
    }

    fn record_track_outcome_async(&self, track_id: i64, natural_end: bool, _dur_ms: u64) {
        let _ = self.persist_tx.try_send(PersistMsg::RecordPlay {
            track_id,
            completed: natural_end,
        });
    }

    fn compute_software_gain_for_hw(&self, supports_hardware_volume: bool) -> Option<f64> {
        if self.muted {
            return Some(0.0);
        }
        if self.bit_perfect_lock {
            return None;
        }
        if supports_hardware_volume {
            return None;
        }
        if self.volume >= 0.999 {
            None
        } else {
            let v = (self.volume as f64).clamp(0.0, 1.0);
            Some(v * v * v)
        }
    }

    fn apply_volume_to_session(&self) {
        let Some(ref stream) = self.active_stream else {
            return;
        };
        let hw_scalar = if self.bit_perfect_lock {
            1.0
        } else {
            self.volume
        };
        stream.shared.store_hw_volume(hw_scalar, self.muted);
        let sw_gain = self.compute_software_gain_for_hw(stream.spec.supports_hardware_volume);
        stream.shared.store_sw_gain(sw_gain);
    }

    /// DAC 断连安全保护：立即停播并保留精确位置，绝对禁止切向系统扬声器！
    fn handle_device_disconnection(&mut self, device_name: &str) {
        self.stop_audio_session();
        self.status = PlaybackStatus::Paused;
        let msg = format!(
            "独占音频设备「{device_name}」已断开连接，出于防外放与纯音保护已安全暂停播放。"
        );
        self.last_error = Some(msg.clone());
        self.persist_session();
        self.publish_state(true);
        self.events
            .on_device_disconnected(device_name.to_string(), msg);
    }

    fn stop_audio_session(&mut self) {
        self.analyzer.set_active(false);
        *self.active_diag.write() = None;
        if let Some(stream) = self.active_stream.take() {
            stream.shutdown();
        }
        self.spans.clear();
        self.pending_reopen_next = None;
        self.preload_rx = None;
        self.preload_requested_span = None;
    }

    fn build_signal_path(&self) -> SignalPath {
        let Some(track) = self
            .spans
            .front()
            .map(|s| &s.track)
            .or_else(|| self.queue_index.and_then(|i| self.queue.get(i)))
        else {
            return SignalPath::default();
        };

        let mut stages = Vec::new();
        let sr_khz = format!("{:.1} kHz", track.sample_rate as f64 / 1000.0);
        let src_desc = if track.bit_depth == 1 {
            format!(
                "{} · 1-bit / {:.4} MHz · {}ch",
                track.format,
                track.sample_rate as f64 / 1_000_000.0,
                track.channels
            )
        } else {
            format!(
                "{} · {}-bit / {} · {}ch{}",
                track.format,
                track.bit_depth,
                sr_khz,
                track.channels,
                if track.bitrate_kbps > 0 {
                    format!(" · {} kbps", track.bitrate_kbps)
                } else {
                    String::new()
                }
            )
        };
        stages.push(SignalStage {
            kind: "source".into(),
            title: "本地音频源".into(),
            detail: src_desc,
            status: "bit_perfect".into(),
        });

        let dinfo = self.spans.front().map(|s| s.decoder_info.clone());
        if let Some(ref di) = dinfo {
            stages.push(SignalStage {
                kind: "decoder".into(),
                title: if di.is_dsd {
                    "DSD 高精度线性相位解调".into()
                } else {
                    "原生无损解码".into()
                },
                detail: di.decoder_name.clone(),
                status: if di.is_dsd {
                    "high_res".into()
                } else {
                    "bit_perfect".into()
                },
            });
        }

        let spec = self.active_stream.as_ref().map(|s| &s.spec);
        let is_resampled = match (&dinfo, spec) {
            (Some(di), Some(sp)) => di.decoded_sample_rate != sp.sample_rate,
            _ => false,
        };
        let supports_hw = spec.is_some_and(|s| s.supports_hardware_volume);
        let sw_gain = self.compute_software_gain_for_hw(supports_hw);

        if is_resampled {
            let dst_sr = spec.map(|s| s.sample_rate).unwrap_or(track.sample_rate);
            stages.push(SignalStage {
                kind: "resampler".into(),
                title: "64-bit Sinc 采样率适配".into(),
                detail: format!(
                    "Rubato F64 ({:.1} kHz → {:.1} kHz)",
                    dinfo
                        .as_ref()
                        .map(|d| d.decoded_sample_rate)
                        .unwrap_or(track.sample_rate) as f64
                        / 1000.0,
                    dst_sr as f64 / 1000.0
                ),
                status: "high_res".into(),
            });
        }

        if self.bit_perfect_lock {
            stages.push(SignalStage {
                kind: "volume".into(),
                title: "音量与位元链路".into(),
                detail: "100% Bit-Perfect 直通锁（零字节修改 · 硬件控音）".into(),
                status: "bit_perfect".into(),
            });
        } else if sw_gain.is_some() {
            let db = if self.muted || self.volume <= 0.001 {
                "-∞ dB".to_string()
            } else {
                format!("{:.1} dB", 60.0 * (self.volume as f64).log10())
            };
            stages.push(SignalStage {
                kind: "volume".into(),
                title: "64-bit TPDF 数字衰减".into(),
                detail: format!("设备不支持硬件端点控音 · 已应用 {db} 三角抖动衰减"),
                status: "processed".into(),
            });
        } else {
            let pct = (self.volume * 100.0).round() as u32;
            stages.push(SignalStage {
                kind: "volume".into(),
                title: "硬件端点音量控制".into(),
                detail: format!("DAC 硬件控音 {pct}%（数字音频流零修改直通）"),
                status: "bit_perfect".into(),
            });
        }

        let out_status = if self.output_mode == OutputMode::Shared {
            "shared"
        } else if !is_resampled && sw_gain.is_none() && dinfo.as_ref().is_none_or(|d| !d.is_dsd)
        {
            "bit_perfect"
        } else {
            "high_res"
        };

        let out_detail = if let Some(ref stream) = self.active_stream {
            format_output_stage_detail(&stream.spec, &stream.shared)
        } else if self.output_mode == OutputMode::Exclusive {
            let d_tag = match self.exclusive_delivery {
                ExclusiveDeliveryMode::Push => "Push 大缓冲",
                ExclusiveDeliveryMode::Event => "Event 硬件事件",
            };
            format!("WASAPI 独占 {d_tag}（就绪待命）")
        } else {
            "WASAPI 共享模式（就绪待命）".to_string()
        };

        stages.push(SignalStage {
            kind: "output".into(),
            title: "音频传输后端".into(),
            detail: out_detail,
            status: out_status.into(),
        });

        stages.push(SignalStage {
            kind: "device".into(),
            title: "物理输出终端".into(),
            detail: self
                .output_device_name
                .clone()
                .unwrap_or_else(|| "默认音频端点".to_string()),
            status: out_status.into(),
        });

        let overall = if self.output_mode == OutputMode::Shared {
            "shared"
        } else if sw_gain.is_some() {
            "processed"
        } else if is_resampled || dinfo.as_ref().is_some_and(|d| d.is_dsd) {
            "high_res"
        } else {
            "bit_perfect"
        };

        let spec_short = if track.bit_depth == 1 {
            format!(
                "{} → {:.1}k",
                track.format,
                spec.map(|s| s.sample_rate).unwrap_or(352_800) as f64 / 1000.0
            )
        } else {
            format!(
                "{} {}/{:.1}k",
                track.format,
                track.bit_depth,
                track.sample_rate as f64 / 1000.0
            )
        };
        let mode_short = match overall {
            "bit_perfect" => "BIT-PERFECT",
            "high_res" => "HI-RES DIRECT",
            "processed" => "64-BIT TPDF",
            _ => "SHARED",
        };

        SignalPath {
            quality: overall.into(),
            summary_badge: format!("{spec_short} · {mode_short}"),
            stages,
        }
    }

    fn publish_state(&mut self, force: bool) {
        if !force && self.last_state_push.elapsed() < Duration::from_millis(160) {
            return;
        }
        self.last_state_push = Instant::now();

        let current_track = self
            .spans
            .front()
            .map(|s| s.track.clone())
            .or_else(|| self.queue_index.and_then(|i| self.queue.get(i).cloned()));
        let supports_hw = self
            .active_stream
            .as_ref()
            .is_some_and(|s| s.spec.supports_hardware_volume);
        let snap = PlayerSnapshot {
            status: self.status,
            current_track,
            queue: self.queue.clone(),
            queue_index: self.queue_index,
            position_ms: self.position_ms,
            duration_ms: self.duration_ms,
            output_device_id: self.output_device_id.clone(),
            output_device_name: self.output_device_name.clone(),
            output_mode: self.output_mode,
            exclusive_delivery: self.exclusive_delivery,
            bit_perfect_lock: self.bit_perfect_lock,
            volume: self.volume,
            muted: self.muted,
            supports_hardware_volume: supports_hw,
            repeat_mode: self.repeat_mode,
            shuffle: self.shuffle_mode != ShuffleMode::Off,
            shuffle_mode: self.shuffle_mode,
            dj_active: self.dj_active,
            dj_continuous: self.dj_continuous,
            dj_vibe: self.dj_vibe.clone(),
            smart_added_ids: self.smart_added_ids.clone(),
            signal_path: self.build_signal_path(),
            last_error: self.last_error.clone(),
        };
        *self.snapshot.write() = snap.clone();
        self.events.on_state(snap);
    }

    fn persist_session(&self) {
        let q_ids: Vec<i64> = self.queue.iter().map(|t| t.id).collect();
        let tid = self
            .queue_index
            .and_then(|i| self.queue.get(i).map(|t| t.id));
        let pos = self.position_ms;
        let _ = self.persist_tx.try_send(PersistMsg::SaveSession {
            queue_ids: q_ids,
            track_id: tid,
            position_ms: pos,
        });
    }
}

fn format_output_stage_detail(spec: &NegotiatedStreamSpec, shared: &RenderShared) -> String {
    let mode_label = match spec.mode {
        OutputMode::Exclusive => match spec.exclusive_delivery {
            ExclusiveDeliveryMode::Push => "WASAPI 独占 Push",
            ExclusiveDeliveryMode::Event => "WASAPI 独占 Event",
        },
        OutputMode::Shared => "WASAPI 系统共享",
    };
    let sr = spec.sample_rate.max(1) as f64;
    let ring_sec = shared.buffered_frames.load(Ordering::Relaxed) as f64 / sr;
    let total_underruns = shared.ring_underruns.load(Ordering::Relaxed)
        + shared.hw_underruns.load(Ordering::Relaxed);
    let underrun_txt = if total_underruns == 0 {
        "0 欠载".to_string()
    } else {
        format!("欠载 {total_underruns} 次")
    };
    format!(
        "{} · {} · {:.1} kHz · 硬件缓冲 {:.1}ms · 预缓冲 {:.1}s · {}",
        mode_label,
        spec.format.label(),
        sr / 1000.0,
        spec.buffer_ms,
        ring_sec,
        underrun_txt
    )
}

/// 实时 WASAPI 渲染线程主循环：严格零解码、零磁盘 I/O、零 SQLite、零 IPC、零堆分配
fn run_wasapi_render_loop(
    sess: &mut WasapiOutputSession,
    consumer: &mut AudioRingConsumer,
    shared: &Arc<RenderShared>,
    analyzer: &AudioAnalyzer,
) {
    let mut local_flush_ack = 0u64;
    let mut local_vol_seq = 0u64;
    let mut meter_scratch = Vec::with_capacity(sess.spec.buffer_frames as usize * sess.spec.channels as usize);
    let prefill_threshold = (sess.spec.buffer_frames as usize * 2)
        .min((sess.spec.sample_rate as usize) / 4)
        .max(sess.spec.buffer_frames as usize);

    while !shared.stop_flag.load(Ordering::Acquire) {
        // 1. Seek / Flush 同步屏障（必须在消费者侧推进 read_frame，保持 SPSC 单写者不变式）
        let req = shared.flush_req.load(Ordering::Acquire);
        if req != local_flush_ack {
            sess.stop();
            consumer.discard_all();
            local_flush_ack = req;
            shared.buffered_frames.store(0, Ordering::Release);
            shared.flush_ack.store(req, Ordering::Release);
            continue;
        }

        // 2. 硬件端点音量变更同步
        let vseq = shared.hw_vol_seq.load(Ordering::Acquire);
        if vseq != local_vol_seq {
            let scalar = f32::from_bits(shared.hw_vol_scalar_bits.load(Ordering::Relaxed));
            let muted = shared.hw_muted.load(Ordering::Relaxed);
            sess.apply_hardware_volume(scalar, muted);
            local_vol_seq = vseq;
        }

        // 3. 暂停待命状态
        if shared.paused.load(Ordering::Acquire) {
            if sess.is_started() {
                sess.stop();
            }
            thread::sleep(Duration::from_millis(5));
            continue;
        }

        // 4. 流已彻底播干等待 Seek 或退出
        if shared.stream_drained.load(Ordering::Acquire) {
            if sess.is_started() {
                sess.stop();
            }
            thread::sleep(Duration::from_millis(8));
            continue;
        }

        let sw_gain_opt = shared.load_sw_gain();
        let collect_meter = analyzer.is_ui_visible();
        let eof = shared.stream_eof.load(Ordering::Acquire);

        // 5. 首次启动（或暂停恢复）：先等环形缓冲积攒安全水位再开流，保证零首帧欠载
        if !sess.is_started() {
            let avail = consumer.available_read();
            if avail < prefill_threshold && !eof {
                thread::sleep(Duration::from_millis(2));
                continue;
            }
            match sess.start_with_prefill(consumer, sw_gain_opt, &mut meter_scratch, collect_meter)
            {
                Ok((prefilled_frames, _)) => {
                    if prefilled_frames > 0 {
                        shared
                            .rendered_frames
                            .fetch_add(prefilled_frames as u64, Ordering::Release);
                        if collect_meter && !meter_scratch.is_empty() {
                            let samples = std::mem::take(&mut meter_scratch);
                            analyzer.push_samples(
                                samples,
                                sess.spec.channels as usize,
                                sess.spec.sample_rate,
                            );
                            meter_scratch = Vec::with_capacity(
                                sess.spec.buffer_frames as usize * sess.spec.channels as usize,
                            );
                        }
                    }
                    shared
                        .buffered_frames
                        .store(consumer.available_read() as u64, Ordering::Relaxed);
                }
                Err(e) => {
                    if e == "DEVICE_INVALIDATED" {
                        shared.device_disconnected.store(true, Ordering::Release);
                    } else {
                        *shared.fatal_error.lock() = Some(e);
                    }
                    break;
                }
            }
            continue;
        }

        // 6. 检查是否到达整个流末尾且环形缓冲已空：排空硬件残留尾帧后宣布 stream_drained
        if eof && consumer.available_read() == 0 {
            let drain_wait_ms = ((sess.spec.buffer_ms.ceil() as u64) + 15).min(180);
            thread::sleep(Duration::from_millis(drain_wait_ms));
            sess.stop();
            shared.buffered_frames.store(0, Ordering::Relaxed);
            shared.stream_drained.store(true, Ordering::Release);
            continue;
        }

        // 7. 等待下一次可写时机（Push 模式高精度定时器 / Event 模式硬件事件）
        let (writable, hw_underrun) = match sess.wait_writable_frames() {
            Ok(v) => v,
            Err(e) => {
                if e == "DEVICE_INVALIDATED" {
                    shared.device_disconnected.store(true, Ordering::Release);
                } else {
                    *shared.fatal_error.lock() = Some(e);
                }
                break;
            }
        };

        if hw_underrun && !eof {
            shared.hw_underruns.fetch_add(1, Ordering::Relaxed);
        }
        if writable == 0 {
            continue;
        }

        // 8. 纯内存写入 DMA（无锁、无解码、单次 GetBuffer/ReleaseBuffer）
        match sess.write_from_ring(
            writable as usize,
            consumer,
            sw_gain_opt,
            eof,
            &mut meter_scratch,
            collect_meter,
        ) {
            Ok((consumed_frames, ring_underrun)) => {
                if ring_underrun {
                    shared.ring_underruns.fetch_add(1, Ordering::Relaxed);
                }
                if consumed_frames > 0 {
                    shared
                        .rendered_frames
                        .fetch_add(consumed_frames as u64, Ordering::Release);
                    if collect_meter && !meter_scratch.is_empty() {
                        let cap = meter_scratch.capacity();
                        let samples = std::mem::replace(
                            &mut meter_scratch,
                            Vec::with_capacity(cap),
                        );
                        analyzer.push_samples(
                            samples,
                            sess.spec.channels as usize,
                            sess.spec.sample_rate,
                        );
                    }
                }
                shared
                    .buffered_frames
                    .store(consumer.available_read() as u64, Ordering::Relaxed);
            }
            Err(e) => {
                if e == "DEVICE_INVALIDATED" {
                    shared.device_disconnected.store(true, Ordering::Release);
                } else {
                    *shared.fatal_error.lock() = Some(e);
                }
                break;
            }
        }
    }

    sess.stop();
}

/// 独立解码生产线程：把磁盘解码 + 重采样 + 原生位打包源源不断写入 2.5s 无锁环形缓冲
#[allow(clippy::too_many_arguments)]
fn run_decoder_producer_loop(
    initial_span_id: u64,
    _initial_queue_index: usize,
    _initial_track: TrackRecord,
    mut decoder: AudioDecoder,
    initial_seeked: bool,
    spec: NegotiatedStreamSpec,
    mut producer: AudioRingProducer,
    shared: Arc<RenderShared>,
    cmd_rx: Receiver<DecoderCmd>,
    event_tx: Sender<DecoderEvent>,
) {
    let mut cur_span_id = initial_span_id;
    let mut resampler: Option<HighResResampler> = {
        let info = decoder.info();
        if info.decoded_sample_rate != spec.sample_rate {
            match HighResResampler::new(
                info.decoded_sample_rate,
                spec.sample_rate,
                info.channels.max(1) as usize,
            ) {
                Ok(r) => Some(r),
                Err(e) => {
                    let _ = event_tx.send(DecoderEvent::Error(e));
                    return;
                }
            }
        } else {
            None
        }
    };

    let mut fade_in_left = if initial_seeked {
        ((spec.sample_rate as usize) * 2 / 1000).max(32)
    } else {
        0usize
    };
    let mut fade_in_total = fade_in_left;
    let mut packed_buf: Vec<u8> = Vec::with_capacity(8192 * producer.frame_bytes());
    let mut pending_offset_bytes: usize = 0;
    let mut current_eof = false;
    let mut pending_gapless: Option<(u64, PreloadedNext)> = None;

    loop {
        if shared.stop_flag.load(Ordering::Acquire) {
            break;
        }

        // 先非阻塞处理来自控制线程的 Seek / 预加载 Gapless / Stop 指令
        let mut should_exit = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                DecoderCmd::Stop => {
                    should_exit = true;
                    break;
                }
                DecoderCmd::QueueGaplessNext { span_id, next } => {
                    pending_gapless = Some((span_id, next));
                }
                DecoderCmd::ClearGaplessNext => {
                    pending_gapless = None;
                }
                DecoderCmd::Seek {
                    target_ms,
                    reply_tx,
                } => {
                    pending_gapless = None;
                    packed_buf.clear();
                    pending_offset_bytes = 0;
                    current_eof = false;
                    resampler = None;
                    if let Err(e) = decoder.seek_relative_ms(target_ms) {
                        let _ = reply_tx.send(Err(e));
                        continue;
                    }
                    let info = decoder.info().clone();
                    if info.decoded_sample_rate != spec.sample_rate {
                        match HighResResampler::new(
                            info.decoded_sample_rate,
                            spec.sample_rate,
                            info.channels.max(1) as usize,
                        ) {
                            Ok(r) => resampler = Some(r),
                            Err(e) => {
                                let _ = reply_tx.send(Err(e));
                                continue;
                            }
                        }
                    }
                    fade_in_left = ((spec.sample_rate as usize) * 2 / 1000).max(32);
                    fade_in_total = fade_in_left;
                    let _ = reply_tx.send(Ok(producer.written_frames()));
                }
            }
        }
        if should_exit {
            break;
        }

        // 若上次还有未全部压入环形缓冲的打包字节，优先继续压入
        if pending_offset_bytes < packed_buf.len() {
            let wrote_frames = producer.push_raw_frames(&packed_buf[pending_offset_bytes..]);
            if wrote_frames > 0 {
                pending_offset_bytes += wrote_frames * producer.frame_bytes();
                shared
                    .buffered_frames
                    .store(producer.available_read() as u64, Ordering::Relaxed);
                continue;
            }
            // 环形缓冲已满：阻塞等待命令 12ms，兼顾即时响应 Seek/Stop
            match cmd_rx.recv_timeout(Duration::from_millis(12)) {
                Ok(cmd) => {
                    match cmd {
                        DecoderCmd::Stop => break,
                        DecoderCmd::QueueGaplessNext { span_id, next } => {
                            pending_gapless = Some((span_id, next));
                        }
                        DecoderCmd::ClearGaplessNext => {
                            pending_gapless = None;
                        }
                        DecoderCmd::Seek {
                            target_ms,
                            reply_tx,
                        } => {
                            pending_gapless = None;
                            packed_buf.clear();
                            pending_offset_bytes = 0;
                            current_eof = false;
                            resampler = None;
                            if let Err(e) = decoder.seek_relative_ms(target_ms) {
                                let _ = reply_tx.send(Err(e));
                                continue;
                            }
                            let info = decoder.info().clone();
                            if info.decoded_sample_rate != spec.sample_rate {
                                if let Ok(r) = HighResResampler::new(
                                    info.decoded_sample_rate,
                                    spec.sample_rate,
                                    info.channels.max(1) as usize,
                                ) {
                                    resampler = Some(r);
                                }
                            }
                            fade_in_left = ((spec.sample_rate as usize) * 2 / 1000).max(32);
                            fade_in_total = fade_in_left;
                            let _ = reply_tx.send(Ok(producer.written_frames()));
                        }
                    }
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
            continue;
        }

        // 如果当前文件已全部写完至环形缓冲，等待后续 Gapless 曲目或指令
        if current_eof {
            if let Some((next_span_id, next)) = pending_gapless.take() {
                let start_frame = producer.written_frames();
                let next_info = next.decoder.info().clone();
                if next_info.decoded_sample_rate != spec.sample_rate {
                    match HighResResampler::new(
                        next_info.decoded_sample_rate,
                        spec.sample_rate,
                        next_info.channels.max(1) as usize,
                    ) {
                        Ok(r) => resampler = Some(r),
                        Err(e) => {
                            let _ = event_tx.send(DecoderEvent::Error(e));
                            break;
                        }
                    }
                } else {
                    resampler = None;
                }
                let duration_ms = next.track.duration_ms;
                let queue_index = next.index;
                let track = next.track;
                decoder = next.decoder;
                cur_span_id = next_span_id;
                current_eof = false;
                fade_in_left = 0;
                shared.stream_eof.store(false, Ordering::Release);

                let _ = event_tx.send(DecoderEvent::GaplessStarted {
                    span_id: cur_span_id,
                    queue_index,
                    track,
                    decoder_info: next_info,
                    start_frame,
                    duration_ms,
                });
                continue;
            }

            shared.stream_eof.store(true, Ordering::Release);
            match cmd_rx.recv_timeout(Duration::from_millis(30)) {
                Ok(cmd) => match cmd {
                    DecoderCmd::Stop => break,
                    DecoderCmd::QueueGaplessNext { span_id, next } => {
                        pending_gapless = Some((span_id, next));
                    }
                    DecoderCmd::ClearGaplessNext => {
                        pending_gapless = None;
                    }
                    DecoderCmd::Seek {
                        target_ms,
                        reply_tx,
                    } => {
                        pending_gapless = None;
                        packed_buf.clear();
                        pending_offset_bytes = 0;
                        current_eof = false;
                        resampler = None;
                        if let Err(e) = decoder.seek_relative_ms(target_ms) {
                            let _ = reply_tx.send(Err(e));
                            continue;
                        }
                        let info = decoder.info().clone();
                        if info.decoded_sample_rate != spec.sample_rate {
                            if let Ok(r) = HighResResampler::new(
                                info.decoded_sample_rate,
                                spec.sample_rate,
                                info.channels.max(1) as usize,
                            ) {
                                resampler = Some(r);
                            }
                        }
                        fade_in_left = ((spec.sample_rate as usize) * 2 / 1000).max(32);
                        fade_in_total = fade_in_left;
                        let _ = reply_tx.send(Ok(producer.written_frames()));
                    }
                },
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
            continue;
        }

        // 解码下一包
        if producer.available_write() < 512 {
            // 提前稍微退让避免刚解出就无法立即入环
            match cmd_rx.recv_timeout(Duration::from_millis(10)) {
                Ok(DecoderCmd::Stop) => break,
                Ok(DecoderCmd::QueueGaplessNext { span_id, next }) => {
                    pending_gapless = Some((span_id, next));
                }
                Ok(DecoderCmd::ClearGaplessNext) => pending_gapless = None,
                Ok(DecoderCmd::Seek {
                    target_ms,
                    reply_tx,
                }) => {
                    pending_gapless = None;
                    packed_buf.clear();
                    pending_offset_bytes = 0;
                    current_eof = false;
                    resampler = None;
                    if let Err(e) = decoder.seek_relative_ms(target_ms) {
                        let _ = reply_tx.send(Err(e));
                        continue;
                    }
                    let info = decoder.info().clone();
                    if info.decoded_sample_rate != spec.sample_rate {
                        if let Ok(r) = HighResResampler::new(
                            info.decoded_sample_rate,
                            spec.sample_rate,
                            info.channels.max(1) as usize,
                        ) {
                            resampler = Some(r);
                        }
                    }
                    fade_in_left = ((spec.sample_rate as usize) * 2 / 1000).max(32);
                    fade_in_total = fade_in_left;
                    let _ = reply_tx.send(Ok(producer.written_frames()));
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
            continue;
        }

        match decoder.next_buffer() {
            Ok(Some(raw_buf)) => {
                let info = decoder.info();
                let src_ch = info.channels.max(1) as usize;
                let dst_ch = spec.channels.max(1) as usize;

                if let Some(ref mut rs) = resampler {
                    match rs.process_buffer(&raw_buf) {
                        Ok(out_f64) if !out_f64.is_empty() => {
                            let out_buf = f64_to_target_sample_buffer(&out_f64, spec.format);
                            pack_sample_buffer_to_wasapi_bytes(
                                &out_buf,
                                src_ch,
                                dst_ch,
                                spec.format,
                                &mut fade_in_left,
                                fade_in_total,
                                &mut packed_buf,
                            );
                            pending_offset_bytes = 0;
                        }
                        Ok(_) => {}
                        Err(e) => {
                            let _ = event_tx.send(DecoderEvent::Error(e));
                            break;
                        }
                    }
                } else {
                    pack_sample_buffer_to_wasapi_bytes(
                        &raw_buf,
                        src_ch,
                        dst_ch,
                        spec.format,
                        &mut fade_in_left,
                        fade_in_total,
                        &mut packed_buf,
                    );
                    pending_offset_bytes = 0;
                }
            }
            Ok(None) => {
                if let Some(ref mut rs) = resampler.take() {
                    if let Ok(tail) = rs.flush() {
                        if !tail.is_empty() {
                            let src_ch = decoder.info().channels.max(1) as usize;
                            let dst_ch = spec.channels.max(1) as usize;
                            let out_buf = f64_to_target_sample_buffer(&tail, spec.format);
                            pack_sample_buffer_to_wasapi_bytes(
                                &out_buf,
                                src_ch,
                                dst_ch,
                                spec.format,
                                &mut fade_in_left,
                                fade_in_total,
                                &mut packed_buf,
                            );
                            pending_offset_bytes = 0;
                            // 先压完尾帧再标记 EOF
                            while pending_offset_bytes < packed_buf.len()
                                && !shared.stop_flag.load(Ordering::Acquire)
                            {
                                let w = producer.push_raw_frames(&packed_buf[pending_offset_bytes..]);
                                if w > 0 {
                                    pending_offset_bytes += w * producer.frame_bytes();
                                } else {
                                    thread::sleep(Duration::from_millis(5));
                                }
                            }
                        }
                    }
                }
                current_eof = true;
                let end_frame = producer.written_frames();
                let _ = event_tx.send(DecoderEvent::TrackEnded {
                    span_id: cur_span_id,
                    end_frame,
                });
            }
            Err(e) => {
                let _ = event_tx.send(DecoderEvent::Error(e));
                break;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn pick_next_index_off_thread(
    queue: &[TrackRecord],
    cur: usize,
    dir: i32,
    user_initiated: bool,
    repeat_mode: RepeatMode,
    shuffle_mode: ShuffleMode,
    dj_active: bool,
    dj_continuous: bool,
    dj_vibe: &str,
    dj_exclude_ids: &Arc<Mutex<HashSet<i64>>>,
    recent_track_ids: &[i64],
    db: &LibraryDb,
    seed: u64,
) -> Option<(usize, TrackRecord, Option<TrackRecord>, Option<DjSet>)> {
    if queue.is_empty() {
        return None;
    }
    let cur = cur.min(queue.len() - 1);
    if !user_initiated && repeat_mode == RepeatMode::One {
        return Some((cur, queue[cur].clone(), None, None));
    }

    // 私人 AI DJ 无限电台续播：当播放至本组末首（或手动切下一首超出末首）时自动策展下一组 5 首无缝接力
    if dir >= 0 && cur + 1 >= queue.len() && repeat_mode == RepeatMode::Off && dj_active && dj_continuous {
        if let Some(new_set) = curate_next_dj_extension(
            queue,
            cur,
            dj_vibe,
            dj_exclude_ids,
            recent_track_ids,
            db,
            seed,
        ) {
            if let Some(first) = new_set.tracks.first() {
                return Some((queue.len(), first.track.clone(), None, Some(new_set)));
            }
        }
    }

    match shuffle_mode {
        ShuffleMode::Standard if queue.len() > 1 => {
            let mut x = seed;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let mut candidate = (x as usize) % queue.len();
            if candidate == cur {
                candidate = (cur + 1) % queue.len();
            }
            return Some((candidate, queue[candidate].clone(), None, None));
        }
        ShuffleMode::Smart => {
            let features = db.get_track_features_map().unwrap_or_default();
            let history = db.get_play_history_map().unwrap_or_default();
            let taste = db.get_spotify_taste_map().unwrap_or_default();

            let unplayed_in_queue = queue.iter().enumerate().any(|(i, t)| {
                i != cur
                    && !recent_track_ids
                        .iter()
                        .rev()
                        .take(queue.len().min(12))
                        .any(|&id| id == t.id)
            });

            if queue.len() > 1
                && (unplayed_in_queue || repeat_mode == RepeatMode::All || user_initiated)
            {
                if let Some(idx) = pick_next_smart_track(
                    queue,
                    cur,
                    recent_track_ids,
                    &features,
                    &history,
                    &taste,
                    seed,
                ) {
                    return Some((idx, queue[idx].clone(), None, None));
                }
            } else if !user_initiated && dir >= 0 && repeat_mode == RepeatMode::Off {
                if let Ok(all_lib) = db.get_all_tracks(None) {
                    if let Some(disc) = pick_discovery_track(
                        &all_lib,
                        &queue[cur],
                        recent_track_ids,
                        &features,
                        &history,
                        &taste,
                        seed,
                    ) {
                        return Some((queue.len(), disc.clone(), Some(disc), None));
                    }
                }
            }
        }
        _ => {}
    }

    if dir >= 0 {
        if cur + 1 < queue.len() {
            Some((cur + 1, queue[cur + 1].clone(), None, None))
        } else if repeat_mode == RepeatMode::All
            || (user_initiated && repeat_mode == RepeatMode::One)
        {
            Some((0, queue[0].clone(), None, None))
        } else {
            None
        }
    } else if cur > 0 {
        Some((cur - 1, queue[cur - 1].clone(), None, None))
    } else if repeat_mode == RepeatMode::All {
        let last = queue.len() - 1;
        Some((last, queue[last].clone(), None, None))
    } else {
        Some((0, queue[0].clone(), None, None))
    }
}

fn curate_next_dj_extension(
    queue: &[TrackRecord],
    cur: usize,
    dj_vibe: &str,
    dj_exclude_ids: &Arc<Mutex<HashSet<i64>>>,
    recent_track_ids: &[i64],
    db: &LibraryDb,
    seed: u64,
) -> Option<DjSet> {
    let all_tracks = db.get_all_tracks(None).ok()?;
    if all_tracks.is_empty() {
        return None;
    }
    let features = db.get_track_features_map().unwrap_or_default();
    let history = db.get_play_history_map().unwrap_or_default();
    let taste = db.get_spotify_taste_map().unwrap_or_default();

    let mut ex = {
        let mut guard = dj_exclude_ids.lock();
        if guard.len() >= (all_tracks.len() * 3 / 4).max(8) {
            guard.clear();
        }
        for t in queue.iter().rev().take(5) {
            guard.insert(t.id);
        }
        if let Some(cur_t) = queue.get(cur) {
            guard.insert(cur_t.id);
        }
        guard.clone()
    };
    for &rid in recent_track_ids.iter().rev().take(8) {
        ex.insert(rid);
    }

    let vibe = DjVibe::from_str_or_auto(dj_vibe);
    let set = curate_dj_set(&all_tracks, &features, &history, &taste, vibe, &ex, seed).ok()?;

    {
        let mut guard = dj_exclude_ids.lock();
        for ct in &set.tracks {
            guard.insert(ct.track.id);
        }
    }

    Some(set)
}

fn f64_to_target_sample_buffer(samples: &[f64], target: WasapiSampleFormat) -> SampleBuffer {
    match target {
        WasapiSampleFormat::I16 => SampleBuffer::I16(
            samples
                .iter()
                .map(|&s| (s * 32768.0).round().clamp(-32768.0, 32767.0) as i16)
                .collect(),
        ),
        WasapiSampleFormat::I24In32 => SampleBuffer::I24In32(
            samples
                .iter()
                .map(|&s| (s * 8388608.0).round().clamp(-8388608.0, 8388607.0) as i32)
                .collect(),
        ),
        WasapiSampleFormat::I32 => SampleBuffer::I32(
            samples
                .iter()
                .map(|&s| {
                    (s * 2147483648.0)
                        .round()
                        .clamp(-2147483648.0, 2147483647.0) as i32
                })
                .collect(),
        ),
        WasapiSampleFormat::F32 => {
            SampleBuffer::F32(samples.iter().map(|&s| s as f32).collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::db::UpsertTrack;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn test_dj_continuous_auto_extension_without_repetition() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let db_path = std::env::temp_dir().join(format!("sonora_dj_cont_{nanos}.db"));
        let db = LibraryDb::open(&db_path).unwrap();

        let tracks: Vec<UpsertTrack> = (1..=20)
            .map(|i| UpsertTrack {
                file_path: format!("C:\\music\\dj_track_{i}.flac"),
                cue_path: None,
                cue_track_no: 0,
                start_ms: 0,
                end_ms: None,
                title: format!("Track {i}"),
                artist: format!("Artist {i}"),
                album_artist: format!("Artist {i}"),
                album: format!("Album {i}"),
                track_no: i as u32,
                disc_no: 1,
                year: Some(2025),
                genre: None,
                duration_ms: 180_000,
                format: "FLAC".into(),
                sample_rate: 96_000,
                bit_depth: 24,
                channels: 2,
                bitrate_kbps: 2800,
                file_size: 40_000_000,
                file_mtime: 0,
                cover_hash: None,
                folder_dir: "C:\\music".into(),
            })
            .collect();
        db.upsert_tracks_batch(&tracks).unwrap();
        let stored = db.get_all_tracks(None).unwrap();
        assert_eq!(stored.len(), 20);

        let exclude = Arc::new(Mutex::new(HashSet::new()));
        let mut queue: Vec<TrackRecord> = Vec::new();
        let mut seen_first_3_rounds = HashSet::new();

        // 连续 4 轮（共 20 首）自动接力，验证每轮 5 首且排重池满后能自动重置继续产出
        for round in 0..4 {
            let cur = queue.len().saturating_sub(1);
            let picked = pick_next_index_off_thread(
                if queue.is_empty() {
                    &stored[0..5]
                } else {
                    &queue
                },
                if queue.is_empty() { 4 } else { cur },
                1,
                false,
                RepeatMode::Off,
                ShuffleMode::Off,
                true,
                true,
                "hidden_gems",
                &exclude,
                &[],
                &db,
                1000 + round as u64,
            );
            let (_, _, _, maybe_set) = picked.expect("开启无限续播后应自动策展下一组");
            let new_set = maybe_set.expect("应返回完整的 5 首 DjSet");
            assert_eq!(new_set.tracks.len(), 5);
            if round < 2 {
                for ct in &new_set.tracks {
                    assert!(
                        seen_first_3_rounds.insert(ct.track.id),
                        "前几轮未满排重池前不应重复选出曲目 {}",
                        ct.track.id
                    );
                }
            }
            for ct in new_set.tracks {
                queue.push(ct.track);
            }
        }
        assert_eq!(queue.len(), 20);
        drop(db);
        let _ = std::fs::remove_file(&db_path);
    }
}
