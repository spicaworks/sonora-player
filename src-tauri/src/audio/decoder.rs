use crate::audio::dsd::DsdDecoder;
use crate::audio::SampleBuffer;
use crate::library::db::TrackRecord;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use symphonia::core::audio::AudioBufferRef;
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

/// 大缓冲文件数据源（1 MB BufReader），大幅降低高码率 FLAC/WAV 顺序读盘系统调用频率，减轻过滤驱动抖动
struct BufferedFileSource {
    inner: BufReader<File>,
    byte_len: Option<u64>,
}

impl BufferedFileSource {
    fn new(file: File) -> Self {
        let byte_len = file.metadata().ok().map(|m| m.len());
        Self {
            inner: BufReader::with_capacity(1024 * 1024, file),
            byte_len,
        }
    }
}

impl Read for BufferedFileSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Seek for BufferedFileSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

impl MediaSource for BufferedFileSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.byte_len
    }
}

/// 解码器技术详情
#[derive(Debug, Clone)]
pub struct DecoderInfo {
    pub decoder_name: String,
    pub source_format: String,
    pub source_sample_rate: u32,
    pub source_bit_depth: u32,
    pub decoded_sample_rate: u32,
    pub decoded_bit_depth: u32,
    pub channels: u16,
    pub is_dsd: bool,
}

enum InnerDecoder {
    Symphonia {
        format: Box<dyn FormatReader>,
        decoder: Box<dyn Decoder>,
        track_id: u32,
        sample_rate: u32,
        bit_depth: u32,
        channels: u16,
        current_frame: u64,
    },
    Dsd(DsdDecoder),
}

/// 统一无损音频解码器（支持 Symphonia 全格式 + 原生 DSD + CUE 精确边界）
pub struct AudioDecoder {
    inner: InnerDecoder,
    info: DecoderInfo,
    start_ms: u64,
    end_ms: Option<u64>,
    max_frames_limit: Option<u64>,
    emitted_frames: u64,
}

impl AudioDecoder {
    pub fn open(track: &TrackRecord, max_pcm_rate_for_dsd: Option<u32>) -> Result<Self, String> {
        let path = Path::new(&track.file_path);
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        if ext == "dsf" || ext == "dff" {
            let mut dsd = DsdDecoder::open(path, max_pcm_rate_for_dsd)?;
            if track.start_ms > 0 {
                dsd.seek_ms(track.start_ms)?;
            }
            let sr = dsd.target_pcm_rate;
            let ch = dsd.channels();
            let dsd_sr = dsd.dsd_sample_rate();
            let max_frames_limit = track.end_ms.map(|end| {
                let span_ms = end.saturating_sub(track.start_ms);
                (span_ms as u128 * sr as u128 / 1000) as u64
            });
            let info = DecoderInfo {
                decoder_name: format!(
                    "Sonora DSD FIR 抽取引擎 ({} → {:.1} kHz)",
                    track.format,
                    sr as f64 / 1000.0
                ),
                source_format: track.format.clone(),
                source_sample_rate: dsd_sr,
                source_bit_depth: 1,
                decoded_sample_rate: sr,
                decoded_bit_depth: 24,
                channels: ch,
                is_dsd: true,
            };
            return Ok(Self {
                inner: InnerDecoder::Dsd(dsd),
                info,
                start_ms: track.start_ms,
                end_ms: track.end_ms,
                max_frames_limit,
                emitted_frames: 0,
            });
        }

        let (effective_path, effective_ext, ext_bridge_label): (PathBuf, String, Option<String>) =
            if matches!(ext.as_str(), "ape" | "tta" | "tak" | "wv") {
                let (wav_path, tool_name) = decode_external_lossless_to_cached_wav(path, &ext)?;
                (wav_path, "wav".to_string(), Some(tool_name))
            } else {
                (path.to_path_buf(), ext.clone(), None)
            };

        let file = File::open(&effective_path).map_err(|e| format!("打开音频文件失败: {e}"))?;
        let mss = MediaSourceStream::new(
            Box::new(BufferedFileSource::new(file)),
            MediaSourceStreamOptions {
                buffer_len: 256 * 1024,
            },
        );

        let mut hint = Hint::new();
        if !effective_ext.is_empty() {
            hint.with_extension(&effective_ext);
        }

        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions {
                    enable_gapless: true,
                    ..Default::default()
                },
                &MetadataOptions::default(),
            )
            .map_err(|e| format!("探测音频封装失败: {e}"))?;

        let mut format = probed.format;
        let audio_track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| "未找到可解码的音频流".to_string())?;

        let track_id = audio_track.id;
        let codec_params = audio_track.codec_params.clone();
        let sample_rate = codec_params.sample_rate.unwrap_or(track.sample_rate.max(44_100));
        let bit_depth = codec_params
            .bits_per_sample
            .unwrap_or(track.bit_depth.max(16));
        let channels = codec_params
            .channels
            .map(|c| c.count() as u16)
            .unwrap_or(track.channels.max(2));

        let decoder = symphonia::default::get_codecs()
            .make(&codec_params, &DecoderOptions::default())
            .map_err(|e| format!("初始化无损解码器失败: {e}"))?;

        let mut current_frame = 0u64;
        if track.start_ms > 0 {
            let secs = track.start_ms / 1000;
            let frac = (track.start_ms % 1000) as f64 / 1000.0;
            if let Ok(seeked) = format.seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: Time::new(secs, frac),
                    track_id: Some(track_id),
                },
            ) {
                current_frame = seeked.actual_ts;
            }
        }

        let max_frames_limit = track.end_ms.map(|end| {
            let span_ms = end.saturating_sub(track.start_ms);
            (span_ms as u128 * sample_rate as u128 / 1000) as u64
        });

        let bit_label = match bit_depth {
            16 => "Int16",
            24 => "Int24",
            32 => "Int32",
            _ => "Native PCM",
        };

        let decoder_name = match ext_bridge_label {
            Some(tool) => format!("外部无损解码 ({tool} → Native {bit_label})"),
            None => format!("Symphonia 原生无损解码 ({bit_label})"),
        };

        let info = DecoderInfo {
            decoder_name,
            source_format: track.format.clone(),
            source_sample_rate: sample_rate,
            source_bit_depth: bit_depth,
            decoded_sample_rate: sample_rate,
            decoded_bit_depth: bit_depth,
            channels,
            is_dsd: false,
        };

        Ok(Self {
            inner: InnerDecoder::Symphonia {
                format,
                decoder,
                track_id,
                sample_rate,
                bit_depth,
                channels,
                current_frame,
            },
            info,
            start_ms: track.start_ms,
            end_ms: track.end_ms,
            max_frames_limit,
            emitted_frames: 0,
        })
    }

    pub fn info(&self) -> &DecoderInfo {
        &self.info
    }

    /// 定位到当前曲目内的相对毫秒位置（已自动加上 CUE 起点偏移）
    pub fn seek_relative_ms(&mut self, rel_ms: u64) -> Result<(), String> {
        let abs_ms = self.start_ms.saturating_add(rel_ms);
        let clamped_abs = match self.end_ms {
            Some(end) => abs_ms.min(end.saturating_sub(10)),
            None => abs_ms,
        };
        let eff_rel_ms = clamped_abs.saturating_sub(self.start_ms);

        match &mut self.inner {
            InnerDecoder::Dsd(dsd) => {
                dsd.seek_ms(clamped_abs)?;
                self.emitted_frames =
                    (eff_rel_ms as u128 * self.info.decoded_sample_rate as u128 / 1000) as u64;
                Ok(())
            }
            InnerDecoder::Symphonia {
                format,
                decoder,
                track_id,
                sample_rate,
                current_frame,
                ..
            } => {
                let secs = clamped_abs / 1000;
                let frac = (clamped_abs % 1000) as f64 / 1000.0;
                let seeked = format
                    .seek(
                        SeekMode::Accurate,
                        SeekTo::Time {
                            time: Time::new(secs, frac),
                            track_id: Some(*track_id),
                        },
                    )
                    .map_err(|e| format!("定位失败: {e}"))?;
                decoder.reset();
                *current_frame = seeked.actual_ts;
                self.emitted_frames =
                    (eff_rel_ms as u128 * *sample_rate as u128 / 1000) as u64;
                Ok(())
            }
        }
    }

    pub fn current_relative_ms(&self) -> u64 {
        let sr = self.info.decoded_sample_rate.max(1) as u128;
        (self.emitted_frames as u128 * 1000 / sr) as u64
    }

    /// 读取下一帧块；到达 EOF 或 CUE 终点时返回 Ok(None)
    pub fn next_buffer(&mut self) -> Result<Option<SampleBuffer>, String> {
        if let Some(limit) = self.max_frames_limit {
            if self.emitted_frames >= limit {
                return Ok(None);
            }
        }

        let mut buf = match &mut self.inner {
            InnerDecoder::Dsd(dsd) => match dsd.next_pcm_chunk(2048)? {
                Some(b) => b,
                None => return Ok(None),
            },
            InnerDecoder::Symphonia {
                format,
                decoder,
                track_id,
                bit_depth,
                channels,
                current_frame,
                ..
            } => loop {
                let packet = match format.next_packet() {
                    Ok(p) => p,
                    Err(SymphoniaError::IoError(e))
                        if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                    {
                        return Ok(None);
                    }
                    Err(SymphoniaError::ResetRequired) => {
                        decoder.reset();
                        continue;
                    }
                    Err(e) => return Err(format!("读取音频包失败: {e}")),
                };

                if packet.track_id() != *track_id {
                    continue;
                }

                match decoder.decode(&packet) {
                    Ok(decoded) => {
                        let frames = decoded.frames();
                        if frames == 0 {
                            continue;
                        }
                        *current_frame = packet.ts + frames as u64;
                        let sb = convert_symphonia_buffer(decoded, *bit_depth, *channels as usize);
                        break sb;
                    }
                    Err(SymphoniaError::IoError(_)) | Err(SymphoniaError::DecodeError(_)) => {
                        continue;
                    }
                    Err(SymphoniaError::ResetRequired) => {
                        decoder.reset();
                        continue;
                    }
                    Err(e) => return Err(format!("解码失败: {e}")),
                }
            },
        };

        let ch = self.info.channels.max(1) as usize;
        let mut frames = buf.frame_count(ch);
        if let Some(limit) = self.max_frames_limit {
            let remaining = (limit - self.emitted_frames) as usize;
            if frames > remaining {
                buf.truncate_frames(remaining, ch);
                frames = remaining;
            }
        }
        self.emitted_frames += frames as u64;
        if frames == 0 {
            Ok(None)
        } else {
            Ok(Some(buf))
        }
    }
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 查找本机可用的外部无损音频解码器（优先程序同级 encoders、foobar2000 编码器包、PATH）
fn find_external_tool(candidates: &[&str]) -> Option<(PathBuf, String)> {
    let mut search_dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            search_dirs.push(dir.join("encoders"));
            search_dirs.push(dir.to_path_buf());
        }
    }
    search_dirs.push(PathBuf::from(r"C:\Program Files\foobar2000\encoders"));
    search_dirs.push(PathBuf::from(r"C:\Program Files (x86)\foobar2000\encoders"));
    if let Ok(appdata) = std::env::var("APPDATA") {
        search_dirs.push(PathBuf::from(&appdata).join("foobar2000-v2").join("encoders"));
        search_dirs.push(PathBuf::from(&appdata).join("foobar2000").join("encoders"));
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for p in std::env::split_paths(&path_var) {
            search_dirs.push(p);
        }
    }

    for &name in candidates {
        for dir in &search_dirs {
            let p = dir.join(name);
            if p.is_file() {
                return Some((p, name.to_string()));
            }
        }
    }
    None
}

/// 将 Symphonia 不原生支持的小众无损格式（APE/TTA/TAK/WV）通过本机官方无损解码器解为带缓存的原生 PCM WAV
fn decode_external_lossless_to_cached_wav(
    src_path: &Path,
    ext: &str,
) -> Result<(PathBuf, String), String> {
    let meta = fs::metadata(src_path).map_err(|e| format!("读取音频文件元信息失败: {e}"))?;
    let file_size = meta.len();
    let mtime_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let canon = fs::canonicalize(src_path).unwrap_or_else(|_| src_path.to_path_buf());

    let mut hasher = Sha256::new();
    hasher.update(canon.to_string_lossy().as_bytes());
    hasher.update(file_size.to_le_bytes());
    hasher.update(mtime_secs.to_le_bytes());
    let key = format!("{:x}", hasher.finalize())[..24].to_string();

    let cache_dir = std::env::temp_dir().join("sonora_ext_pcm_cache");
    fs::create_dir_all(&cache_dir).map_err(|e| format!("创建临时解码缓存目录失败: {e}"))?;
    let target_wav = cache_dir.join(format!("{key}.wav"));

    let (tool_path, tool_name, is_ffmpeg) = match ext {
        "ape" => {
            if let Some((p, n)) = find_external_tool(&["MAC.exe", "mac.exe", "mac"]) {
                (p, n, false)
            } else if let Some((p, n)) = find_external_tool(&["ffmpeg.exe", "ffmpeg"]) {
                (p, n, true)
            } else {
                return Err(
                    "未检测到 APE 无损解码工具（MAC.exe 或 ffmpeg），建议转换为 FLAC 或安装 foobar2000 编码器包"
                        .to_string(),
                );
            }
        }
        "tta" => {
            if let Some((p, n)) = find_external_tool(&["ttaenc.exe", "tta.exe", "ttaenc", "tta"]) {
                (p, n, false)
            } else if let Some((p, n)) = find_external_tool(&["ffmpeg.exe", "ffmpeg"]) {
                (p, n, true)
            } else {
                return Err(
                    "未检测到 TTA 无损解码工具（ttaenc.exe 或 ffmpeg），建议转换为 FLAC 或安装 foobar2000 编码器包"
                        .to_string(),
                );
            }
        }
        "tak" => {
            if let Some((p, n)) = find_external_tool(&["Takc.exe", "takc.exe"]) {
                (p, n, false)
            } else if let Some((p, n)) = find_external_tool(&["ffmpeg.exe", "ffmpeg"]) {
                (p, n, true)
            } else {
                return Err(
                    "未检测到 TAK 无损解码工具（Takc.exe 或 ffmpeg），建议转换为 FLAC 或安装 foobar2000 编码器包"
                        .to_string(),
                );
            }
        }
        "wv" => {
            if let Some((p, n)) = find_external_tool(&["wvunpack.exe", "wvunpack"]) {
                (p, n, false)
            } else if let Some((p, n)) = find_external_tool(&["ffmpeg.exe", "ffmpeg"]) {
                (p, n, true)
            } else {
                return Err(
                    "未检测到 WavPack 无损解码工具（wvunpack.exe 或 ffmpeg），建议转换为 FLAC"
                        .to_string(),
                );
            }
        }
        _ => return Err(format!("不支持的外部无损格式: .{ext}")),
    };

    // 命中整轨 PCM 缓存时直接返回，实现 CUE 切歌零延迟
    if target_wav
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() > 44)
    {
        return Ok((target_wav, tool_name));
    }

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_wav = cache_dir.join(format!("{key}_{}_{nanos}.tmp.wav", std::process::id()));

    let mut cmd = Command::new(&tool_path);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    if is_ffmpeg {
        cmd.arg("-v")
            .arg("error")
            .arg("-y")
            .arg("-i")
            .arg(src_path)
            .arg("-f")
            .arg("wav")
            .arg(&tmp_wav);
    } else {
        match ext {
            "ape" => {
                cmd.arg(src_path).arg(&tmp_wav).arg("-d");
            }
            "tta" => {
                cmd.arg("-d").arg(src_path).arg(&tmp_wav);
            }
            "tak" => {
                cmd.arg("-d").arg("-overwrite").arg(src_path).arg(&tmp_wav);
            }
            "wv" => {
                cmd.arg("-y").arg(src_path).arg("-o").arg(&tmp_wav);
            }
            _ => unreachable!(),
        }
    }

    let output = cmd
        .output()
        .map_err(|e| format!("启动外部无损解码器 {tool_name} 失败: {e}"))?;

    if !output.status.success() {
        let _ = fs::remove_file(&tmp_wav);
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(format!(
            "{} 无损解码失败 ({}): {}",
            ext.to_ascii_uppercase(),
            tool_name,
            if detail.is_empty() {
                format!("exit code {:?}", output.status.code())
            } else {
                detail
            }
        ));
    }

    let ok_size = tmp_wav.metadata().map(|m| m.len()).unwrap_or(0);
    if ok_size <= 44 {
        let _ = fs::remove_file(&tmp_wav);
        return Err(format!("{tool_name} 输出的 PCM 音频数据无效"));
    }

    // 原子落盘到目标缓存；若并发线程抢先写好，直接清理自己的临时文件
    if fs::rename(&tmp_wav, &target_wav).is_err() {
        if target_wav
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 44)
        {
            let _ = fs::remove_file(&tmp_wav);
        } else {
            let _ = fs::remove_file(&target_wav);
            fs::rename(&tmp_wav, &target_wav)
                .map_err(|e| format!("写入解码缓存失败: {e}"))?;
        }
    }

    prune_external_pcm_cache(&cache_dir, &target_wav, 4);
    Ok((target_wav, tool_name))
}

/// 限制外部无损解码 WAV 缓存数量，防止长期占用临时磁盘空间
fn prune_external_pcm_cache(cache_dir: &Path, keep_file: &Path, max_files: usize) {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };
    let mut wavs: Vec<(PathBuf, SystemTime)> = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p == keep_file {
            continue;
        }
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.ends_with(".tmp.wav") {
            continue;
        }
        if name.ends_with(".wav") {
            let mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            wavs.push((p, mtime));
        }
    }
    if wavs.len() < max_files {
        return;
    }
    wavs.sort_by(|a, b| b.1.cmp(&a.1));
    for (old_path, _) in wavs.into_iter().skip(max_files.saturating_sub(1)) {
        let _ = fs::remove_file(old_path);
    }
}

/// 将 Symphonia AudioBufferRef 严格转换为原生无损交错样本（绝不无谓浮点化 16/24/32-bit 整数）
fn convert_symphonia_buffer(
    decoded: AudioBufferRef<'_>,
    declared_bit_depth: u32,
    expected_channels: usize,
) -> SampleBuffer {
    let ch = decoded.spec().channels.count().max(expected_channels).max(1);
    let frames = decoded.frames();

    match decoded {
        AudioBufferRef::S16(buf) => {
            let mut out = Vec::with_capacity(frames * ch);
            let planes = buf.planes();
            let p = planes.planes();
            for f in 0..frames {
                for c in 0..ch {
                    out.push(p[c.min(p.len() - 1)][f]);
                }
            }
            SampleBuffer::I16(out)
        }
        AudioBufferRef::S24(buf) => {
            let mut out = Vec::with_capacity(frames * ch);
            let planes = buf.planes();
            let p = planes.planes();
            for f in 0..frames {
                for c in 0..ch {
                    out.push(p[c.min(p.len() - 1)][f].inner());
                }
            }
            SampleBuffer::I24In32(out)
        }
        AudioBufferRef::S32(buf) => {
            let planes = buf.planes();
            let p = planes.planes();
            if declared_bit_depth == 24 {
                // Symphonia FLAC 等解码器会将 24-bit 样本左移 8 位存放在 S32 MSB；
                // 右移 8 位无损还原为低 24 位符号扩展，与 WAV S24 / DSD 解调统一走 I24In32 纯整数直通
                let mut out = Vec::with_capacity(frames * ch);
                for f in 0..frames {
                    for c in 0..ch {
                        out.push(p[c.min(p.len() - 1)][f] >> 8);
                    }
                }
                SampleBuffer::I24In32(out)
            } else {
                let mut out = Vec::with_capacity(frames * ch);
                for f in 0..frames {
                    for c in 0..ch {
                        out.push(p[c.min(p.len() - 1)][f]);
                    }
                }
                SampleBuffer::I32(out)
            }
        }
        AudioBufferRef::U8(buf) => {
            let mut out = Vec::with_capacity(frames * ch);
            let planes = buf.planes();
            let p = planes.planes();
            for f in 0..frames {
                for c in 0..ch {
                    let s = p[c.min(p.len() - 1)][f] as i16 - 128;
                    out.push(s << 8);
                }
            }
            SampleBuffer::I16(out)
        }
        AudioBufferRef::S8(buf) => {
            let mut out = Vec::with_capacity(frames * ch);
            let planes = buf.planes();
            let p = planes.planes();
            for f in 0..frames {
                for c in 0..ch {
                    out.push((p[c.min(p.len() - 1)][f] as i16) << 8);
                }
            }
            SampleBuffer::I16(out)
        }
        AudioBufferRef::U16(buf) => {
            let mut out = Vec::with_capacity(frames * ch);
            let planes = buf.planes();
            let p = planes.planes();
            for f in 0..frames {
                for c in 0..ch {
                    out.push((p[c.min(p.len() - 1)][f] as i32 - 32768) as i16);
                }
            }
            SampleBuffer::I16(out)
        }
        AudioBufferRef::U24(buf) => {
            let mut out = Vec::with_capacity(frames * ch);
            let planes = buf.planes();
            let p = planes.planes();
            for f in 0..frames {
                for c in 0..ch {
                    let v = p[c.min(p.len() - 1)][f].inner() as i32 - 8_388_608;
                    out.push(v);
                }
            }
            SampleBuffer::I24In32(out)
        }
        AudioBufferRef::U32(buf) => {
            let mut out = Vec::with_capacity(frames * ch);
            let planes = buf.planes();
            let p = planes.planes();
            for f in 0..frames {
                for c in 0..ch {
                    let v = (p[c.min(p.len() - 1)][f] as i64 - 2_147_483_648) as i32;
                    out.push(v);
                }
            }
            SampleBuffer::I32(out)
        }
        AudioBufferRef::F32(buf) => {
            let mut out = Vec::with_capacity(frames * ch);
            let planes = buf.planes();
            let p = planes.planes();
            for f in 0..frames {
                for c in 0..ch {
                    out.push(p[c.min(p.len() - 1)][f]);
                }
            }
            SampleBuffer::F32(out)
        }
        AudioBufferRef::F64(buf) => {
            let mut out = Vec::with_capacity(frames * ch);
            let planes = buf.planes();
            let p = planes.planes();
            for f in 0..frames {
                for c in 0..ch {
                    out.push(p[c.min(p.len() - 1)][f] as f32);
                }
            }
            SampleBuffer::F32(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn dummy_track(path: &Path, sr: u32, bd: u32) -> TrackRecord {
        TrackRecord {
            id: 1,
            file_path: path.to_string_lossy().into_owned(),
            cue_path: None,
            cue_track_no: 0,
            start_ms: 0,
            end_ms: None,
            title: "Test".into(),
            artist: "Artist".into(),
            album_artist: "Artist".into(),
            album: "Album".into(),
            track_no: 1,
            disc_no: 1,
            year: None,
            genre: None,
            duration_ms: 1000,
            format: "WAV".into(),
            sample_rate: sr,
            bit_depth: bd,
            channels: 2,
            bitrate_kbps: 0,
            file_size: 0,
            file_mtime: 0,
            cover_hash: None,
            folder_dir: String::new(),
        }
    }

    #[test]
    fn test_wav_24bit_bit_exact_and_msb_shift() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("sonora_wav24_{nanos}.wav"));

        // 构造 4 帧精确的 24-bit/96kHz PCM 样本
        let expected: Vec<i32> = vec![
            0x123456,
            -0x010203,
            0x7FFFFF,
            -0x800000,
            0x000001,
            -1,
            0x345678,
            -0x456789,
        ];
        let data_bytes: u32 = (expected.len() * 3) as u32;
        {
            let mut f = File::create(&path).unwrap();
            f.write_all(b"RIFF").unwrap();
            f.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
            f.write_all(b"WAVEfmt ").unwrap();
            f.write_all(&16u32.to_le_bytes()).unwrap();
            f.write_all(&1u16.to_le_bytes()).unwrap(); // PCM
            f.write_all(&2u16.to_le_bytes()).unwrap(); // 2 ch
            f.write_all(&96_000u32.to_le_bytes()).unwrap();
            f.write_all(&(96_000u32 * 2 * 3).to_le_bytes()).unwrap();
            f.write_all(&6u16.to_le_bytes()).unwrap();
            f.write_all(&24u16.to_le_bytes()).unwrap();
            f.write_all(b"data").unwrap();
            f.write_all(&data_bytes.to_le_bytes()).unwrap();
            for &s in &expected {
                let le = s.to_le_bytes();
                f.write_all(&le[0..3]).unwrap();
            }
        }

        let track = dummy_track(&path, 96_000, 24);
        let mut dec = AudioDecoder::open(&track, None).unwrap();
        assert_eq!(dec.info().decoded_sample_rate, 96_000);
        assert_eq!(dec.info().decoded_bit_depth, 24);

        let mut collected = Vec::new();
        while let Some(buf) = dec.next_buffer().unwrap() {
            match buf {
                SampleBuffer::I24In32(v) => collected.extend(v),
                other => panic!("期望 I24In32 整数样本，实际收到 {other:?}"),
            }
        }
        assert_eq!(collected, expected);

        // 验证送往 WASAPI 24-in-32 容器的 MSB 左移 8 位无损对齐
        assert_eq!(collected[0] << 8, 0x12345600_i32);
        assert_eq!(collected[2] << 8, 0x7FFFFF00_i32);
        assert_eq!(collected[3] << 8, i32::MIN);

        let _ = std::fs::remove_file(&path);
    }

    fn flac_crc8(data: &[u8]) -> u8 {
        let mut crc = 0u8;
        for &b in data {
            crc ^= b;
            for _ in 0..8 {
                crc = if (crc & 0x80) != 0 {
                    (crc << 1) ^ 0x07
                } else {
                    crc << 1
                };
            }
        }
        crc
    }

    fn flac_crc16(data: &[u8]) -> u16 {
        let mut crc = 0u16;
        for &b in data {
            crc ^= (b as u16) << 8;
            for _ in 0..8 {
                crc = if (crc & 0x8000) != 0 {
                    (crc << 1) ^ 0x8005
                } else {
                    crc << 1
                };
            }
        }
        crc
    }

    #[test]
    fn test_flac_24bit_96khz_bit_exact_decode() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("sonora_flac24_{nanos}.flac"));

        let left: [i32; 16] = [
            0x123456, -0x010203, 0x7FFFFF, -0x800000, 100, -200, 0x223344, -0x334455,
            0x000001, -1, 0x556677, -0x667788, 0, 12345, -54321, 0x400000,
        ];
        let right: [i32; 16] = [
            -0x123456, 0x010203, -0x7FFFFF, 0x7FFFFE, -100, 200, -0x223344, 0x334455,
            -1, 1, -0x556677, 0x667788, 777, -888, 99999, -0x400000,
        ];

        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"fLaC");
        // STREAMINFO (last=1, type=0, len=34)
        bytes.extend_from_slice(&[0x80, 0x00, 0x00, 0x22]);
        bytes.extend_from_slice(&16u16.to_be_bytes()); // min block size
        bytes.extend_from_slice(&16u16.to_be_bytes()); // max block size
        bytes.extend_from_slice(&[0, 0, 0]); // min frame size
        bytes.extend_from_slice(&[0, 0, 0]); // max frame size
        let packed: u64 = (96_000u64 << 44) | (1u64 << 41) | (23u64 << 36) | 16u64;
        bytes.extend_from_slice(&packed.to_be_bytes());
        bytes.extend_from_slice(&[0u8; 16]); // MD5

        // FLAC Frame (16 samples, 96kHz [0xB], 2ch, 24-bit [0x6], VERBATIM)
        let frame_start = bytes.len();
        bytes.extend_from_slice(&[0xFF, 0xF8, 0x6B, 0x1C, 0x00, 0x0F]);
        let hdr_crc = flac_crc8(&bytes[frame_start..]);
        bytes.push(hdr_crc);

        // Subframe L (VERBATIM)
        bytes.push(0x02);
        for &s in &left {
            let be = s.to_be_bytes();
            bytes.extend_from_slice(&be[1..4]);
        }
        // Subframe R (VERBATIM)
        bytes.push(0x02);
        for &s in &right {
            let be = s.to_be_bytes();
            bytes.extend_from_slice(&be[1..4]);
        }

        let frame_crc = flac_crc16(&bytes[frame_start..]);
        bytes.extend_from_slice(&frame_crc.to_be_bytes());
        std::fs::write(&path, &bytes).unwrap();

        let mut track = dummy_track(&path, 96_000, 24);
        track.format = "FLAC".into();
        let mut dec = AudioDecoder::open(&track, None).unwrap();
        assert_eq!(dec.info().decoded_sample_rate, 96_000);
        assert_eq!(dec.info().decoded_bit_depth, 24);

        let mut collected = Vec::new();
        while let Some(buf) = dec.next_buffer().unwrap() {
            match buf {
                SampleBuffer::I24In32(v) => collected.extend(v),
                other => panic!("期望 FLAC 输出 I24In32，实际收到 {other:?}"),
            }
        }
        assert_eq!(collected.len(), 32);
        for i in 0..16 {
            assert_eq!(collected[i * 2], left[i], "左声道样本 {i} 不匹配");
            assert_eq!(collected[i * 2 + 1], right[i], "右声道样本 {i} 不匹配");
        }

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_external_lossless_real_samples_if_present() {
        let stage = std::env::var_os("SONORA_TEST_AUDIO_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("sonora_orig_test"));
        let cases = [
            ("sample.ape", "APE", 0u64, None),
            ("sample.tta", "TTA", 0u64, None),
            ("sample.tak", "TAK", 0u64, None),
        ];
        for (fname, fmt, start_ms, end_ms) in cases {
            let p = stage.join(fname);
            if !p.is_file() {
                continue;
            }
            let mut tr = dummy_track(&p, 44_100, 16);
            tr.format = fmt.into();
            tr.start_ms = start_ms;
            tr.end_ms = end_ms;
            let mut dec = AudioDecoder::open(&tr, None)
                .unwrap_or_else(|e| panic!("解码 {fname} 失败: {e}"));
            assert_eq!(dec.info().decoded_sample_rate, 44_100);
            assert_eq!(dec.info().decoded_bit_depth, 16);
            assert!(
                dec.info().decoder_name.contains("外部无损解码"),
                "decoder_name 应体现外部无损解码: {}",
                dec.info().decoder_name
            );
            // 读取开头帧验证返回原生 I16 样本
            let mut total_frames = 0usize;
            for _ in 0..4 {
                if let Some(buf) = dec.next_buffer().unwrap() {
                    match buf {
                        SampleBuffer::I16(v) => {
                            total_frames += v.len() / 2;
                        }
                        other => panic!("{fname} 期望原生 I16 输出，实际得到 {other:?}"),
                    }
                }
            }
            assert!(total_frames > 1000, "{fname} 解码帧数过少: {total_frames}");
            // 验证精准 Seek 到 00:01（不依赖私有测试曲目的总时长）
            let seek_ms = 1_000u64;
            dec.seek_relative_ms(seek_ms).unwrap();
            assert_eq!(dec.current_relative_ms(), seek_ms);
            let mut mid_non_zero = 0usize;
            for _ in 0..8 {
                if let Some(buf) = dec.next_buffer().unwrap() {
                    match buf {
                        SampleBuffer::I16(v) => {
                            mid_non_zero += v.iter().filter(|&&x| x != 0).count();
                        }
                        other => panic!("{fname} Seek 后期望原生 I16 输出，实际得到 {other:?}"),
                    }
                }
            }
            assert!(mid_non_zero > 0, "{fname} Seek 后解码样本全为静音");
        }
    }
}
