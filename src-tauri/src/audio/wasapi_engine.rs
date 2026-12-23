use crate::audio::ring_buffer::AudioRingConsumer;
use crate::audio::{AudioDeviceInfo, SampleBuffer};
use crate::config::{ExclusiveDeliveryMode, OutputMode};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::{implement, GUID, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator,
    IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator,
    AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, AUDCLNT_E_DEVICE_INVALIDATED,
    AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_NOPERSIST, DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
};
use windows::Win32::Media::KernelStreaming::{
    KSDATAFORMAT_SUBTYPE_PCM, SPEAKER_FRONT_LEFT, SPEAKER_FRONT_RIGHT, WAVE_FORMAT_EXTENSIBLE,
};
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, AvSetMmThreadPriority,
    CreateEventW, CreateWaitableTimerExW, GetCurrentThread, ResetEvent, SetEvent,
    SetThreadPriority, SetWaitableTimer, WaitForSingleObject, AVRT_PRIORITY_CRITICAL,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, THREAD_PRIORITY_TIME_CRITICAL, TIMER_ALL_ACCESS,
};
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;

/// 实际开启的 WASAPI 输出格式详情
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WasapiSampleFormat {
    I16,
    I24In32,
    I32,
    F32,
}

impl WasapiSampleFormat {
    pub fn container_bits(self) -> u16 {
        match self {
            Self::I16 => 16,
            Self::I24In32 | Self::I32 | Self::F32 => 32,
        }
    }

    pub fn valid_bits(self) -> u16 {
        match self {
            Self::I16 => 16,
            Self::I24In32 => 24,
            Self::I32 | Self::F32 => 32,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::I16 => "16-bit PCM",
            Self::I24In32 => "24-in-32 PCM",
            Self::I32 => "32-bit PCM",
            Self::F32 => "32-bit Float",
        }
    }
}

#[derive(Debug, Clone)]
pub struct NegotiatedStreamSpec {
    pub device_id: String,
    pub device_name: String,
    pub mode: OutputMode,
    pub exclusive_delivery: ExclusiveDeliveryMode,
    pub sample_rate: u32,
    pub channels: u16,
    pub format: WasapiSampleFormat,
    pub supports_hardware_volume: bool,
    pub buffer_frames: u32,
    pub buffer_ms: f64,
    pub period_ms: f64,
}

/// 枚举当前主机所有处于 Active 状态的 WASAPI 渲染端点
pub fn list_output_devices() -> Result<Vec<AudioDeviceInfo>, String> {
    unsafe {
        let need_uninit = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let res = list_output_devices_inner();
        if need_uninit {
            CoUninitialize();
        }
        res
    }
}

unsafe fn list_output_devices_inner() -> Result<Vec<AudioDeviceInfo>, String> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .map_err(|e| format!("创建 MMDeviceEnumerator 失败: {e}"))?;

    let default_id = enumerator
        .GetDefaultAudioEndpoint(eRender, eConsole)
        .ok()
        .and_then(|dev| get_device_id(&dev).ok());

    let collection = enumerator
        .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
        .map_err(|e| format!("枚举音频设备失败: {e}"))?;
    let count = collection
        .GetCount()
        .map_err(|e| format!("获取设备数量失败: {e}"))?;

    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let Ok(dev) = collection.Item(i) else {
            continue;
        };
        let Ok(id) = get_device_id(&dev) else {
            continue;
        };
        let name = get_device_name(&dev).unwrap_or_else(|_| "未知音频输出设备".to_string());
        let supports_hw_vol = dev
            .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
            .is_ok();
        let is_default = default_id.as_deref() == Some(id.as_str());
        out.push(AudioDeviceInfo {
            id,
            name,
            is_default,
            supports_hardware_volume: supports_hw_vol,
        });
    }

    // 默认设备置顶，其余按字母序
    out.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(out)
}

unsafe fn get_device_id(dev: &IMMDevice) -> Result<String, String> {
    let pwstr = dev
        .GetId()
        .map_err(|e| format!("读取设备 ID 失败: {e}"))?;
    let s = pwstr.to_string().unwrap_or_default();
    CoTaskMemFree(Some(pwstr.0 as *const _));
    Ok(s)
}

unsafe fn get_device_name(dev: &IMMDevice) -> Result<String, String> {
    let store = dev
        .OpenPropertyStore(STGM_READ)
        .map_err(|e| format!("读取设备属性失败: {e}"))?;
    let pv = store
        .GetValue(&PKEY_Device_FriendlyName)
        .map_err(|e| format!("读取友好名称失败: {e}"))?;
    let pwstr = PropVariantToStringAlloc(&pv)
        .map_err(|e| format!("转换设备名称失败: {e}"))?;
    let s = pwstr.to_string().unwrap_or_default();
    CoTaskMemFree(Some(pwstr.0 as *const _));
    Ok(s)
}

#[implement(IMMNotificationClient)]
struct DeviceDisconnectWatcher {
    target_device_id: String,
    disconnected_flag: Arc<AtomicBool>,
}

impl IMMNotificationClient_Impl for DeviceDisconnectWatcher_Impl {
    fn OnDeviceStateChanged(
        &self,
        pwstrdeviceid: &PCWSTR,
        dwnewstate: DEVICE_STATE,
    ) -> windows::core::Result<()> {
        let id = unsafe { pwstrdeviceid.to_string().unwrap_or_default() };
        if id.eq_ignore_ascii_case(&self.target_device_id) && dwnewstate != DEVICE_STATE_ACTIVE {
            self.disconnected_flag.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
        let id = unsafe { pwstrdeviceid.to_string().unwrap_or_default() };
        if id.eq_ignore_ascii_case(&self.target_device_id) {
            self.disconnected_flag.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        _flow: EDataFlow,
        _role: ERole,
        _pwstrdefaultdeviceid: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        _key: &PROPERTYKEY,
    ) -> windows::core::Result<()> {
        Ok(())
    }
}

struct ExclusiveInitResult {
    client: IAudioClient,
    sample_rate: u32,
    channels: u16,
    format: WasapiSampleFormat,
    buffer_frames: u32,
    delivery: ExclusiveDeliveryMode,
    period_ms: f64,
}

/// 已打开并正在运行中的 WASAPI 输出会话
/// 必须严格在创建它的同一线程中调用方法与 Drop（COM / MMCSS 亲和性）
pub struct WasapiOutputSession {
    pub spec: NegotiatedStreamSpec,
    enumerator: IMMDeviceEnumerator,
    watcher_client: Option<IMMNotificationClient>,
    audio_client: IAudioClient,
    render_client: IAudioRenderClient,
    endpoint_volume: Option<IAudioEndpointVolume>,
    event_handle: HANDLE,
    wait_timer: HANDLE,
    disconnected_flag: Arc<AtomicBool>,
    mmcss_handle: HANDLE,
    com_initialized: bool,
    started: bool,
    rng_state: u64,
    scratch_bytes: Vec<u8>,
}

impl WasapiOutputSession {
    /// 打开指定设备并按要求协商 WASAPI Exclusive (Push/Event) 或 Shared 流
    /// 绝不在目标指定设备找不到时偷偷降级到系统默认扬声器！
    pub fn open(
        device_id: Option<&str>,
        preferred_mode: OutputMode,
        preferred_delivery: ExclusiveDeliveryMode,
        source_sample_rate: u32,
        source_bit_depth: u32,
        channels: u16,
    ) -> Result<Self, String> {
        unsafe {
            let com_initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let res = Self::open_inner(
                device_id,
                preferred_mode,
                preferred_delivery,
                source_sample_rate,
                source_bit_depth,
                channels,
                com_initialized,
            );
            if res.is_err() && com_initialized {
                CoUninitialize();
            }
            res
        }
    }

    unsafe fn open_inner(
        device_id: Option<&str>,
        preferred_mode: OutputMode,
        preferred_delivery: ExclusiveDeliveryMode,
        source_sample_rate: u32,
        source_bit_depth: u32,
        channels: u16,
        com_initialized: bool,
    ) -> Result<Self, String> {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| format!("初始化 MMDeviceEnumerator 失败: {e}"))?;

        let device: IMMDevice = if let Some(id) = device_id.filter(|s| !s.is_empty()) {
            let wide: Vec<u16> = OsStr::new(id).encode_wide().chain(Some(0)).collect();
            enumerator
                .GetDevice(PCWSTR(wide.as_ptr()))
                .map_err(|_| "目标音频设备当前未连接或已被移除".to_string())?
        } else {
            enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| format!("未找到可用的系统默认音频设备: {e}"))?
        };

        if let Ok(state) = device.GetState() {
            if state != DEVICE_STATE_ACTIVE {
                return Err("目标音频设备未处于就绪状态".to_string());
            }
        }

        let resolved_id = get_device_id(&device)?;
        let device_name = get_device_name(&device).unwrap_or_else(|_| "音频输出设备".to_string());
        let endpoint_volume = device
            .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
            .ok();

        let disconnected_flag = Arc::new(AtomicBool::new(false));
        let watcher: IMMNotificationClient = DeviceDisconnectWatcher {
            target_device_id: resolved_id.clone(),
            disconnected_flag: Arc::clone(&disconnected_flag),
        }
        .into();
        let watcher_client = if enumerator.RegisterEndpointNotificationCallback(&watcher).is_ok() {
            Some(watcher)
        } else {
            None
        };

        let init_res = match preferred_mode {
            OutputMode::Exclusive => Self::init_exclusive_with_fallback(
                &device,
                preferred_delivery,
                source_sample_rate,
                source_bit_depth,
                channels,
            )?,
            OutputMode::Shared => Self::init_shared(&device)?,
        };

        let mut event_handle = HANDLE::default();
        let mut wait_timer = HANDLE::default();

        if preferred_mode == OutputMode::Shared
            || init_res.delivery == ExclusiveDeliveryMode::Event
        {
            event_handle = CreateEventW(None, false, false, None)
                .map_err(|e| format!("创建 WASAPI 同步事件失败: {e}"))?;
            if let Err(e) = init_res.client.SetEventHandle(event_handle) {
                let _ = CloseHandle(event_handle);
                return Err(format!("绑定 WASAPI 事件句柄失败: {e}"));
            }
        } else {
            // Exclusive Push 模式：启用 Win10/11 高精度可等待定时器（约 0.5ms 粒度）
            wait_timer = CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .or_else(|_| CreateWaitableTimerExW(None, PCWSTR::null(), 0, TIMER_ALL_ACCESS.0))
            .unwrap_or(HANDLE::default());
        }

        let render_client: IAudioRenderClient = match init_res.client.GetService() {
            Ok(rc) => rc,
            Err(e) => {
                if !event_handle.is_invalid() {
                    let _ = CloseHandle(event_handle);
                }
                if !wait_timer.is_invalid() {
                    let _ = CloseHandle(wait_timer);
                }
                return Err(format!("获取 IAudioRenderClient 失败: {e}"));
            }
        };

        let mut task_idx = 0u32;
        let pro_audio_w: Vec<u16> = OsStr::new("Pro Audio").encode_wide().chain(Some(0)).collect();
        let mmcss_handle = AvSetMmThreadCharacteristicsW(PCWSTR(pro_audio_w.as_ptr()), &mut task_idx)
            .unwrap_or(HANDLE::default());
        if !mmcss_handle.is_invalid() {
            let _ = AvSetMmThreadPriority(mmcss_handle, AVRT_PRIORITY_CRITICAL);
        }
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);

        let buffer_ms =
            init_res.buffer_frames as f64 * 1000.0 / init_res.sample_rate.max(1) as f64;
        let frame_bytes =
            (init_res.channels as usize) * (init_res.format.container_bits() as usize / 8);
        let scratch_capacity = (init_res.buffer_frames as usize).saturating_mul(frame_bytes);

        let spec = NegotiatedStreamSpec {
            device_id: resolved_id,
            device_name,
            mode: preferred_mode,
            exclusive_delivery: init_res.delivery,
            sample_rate: init_res.sample_rate,
            channels: init_res.channels,
            format: init_res.format,
            supports_hardware_volume: endpoint_volume.is_some(),
            buffer_frames: init_res.buffer_frames,
            buffer_ms,
            period_ms: init_res.period_ms,
        };

        Ok(Self {
            spec,
            enumerator,
            watcher_client,
            audio_client: init_res.client,
            render_client,
            endpoint_volume,
            event_handle,
            wait_timer,
            disconnected_flag,
            mmcss_handle,
            com_initialized,
            started: false,
            rng_state: 0x9E37_79B9_7F4A_7C15,
            scratch_bytes: vec![0u8; scratch_capacity],
        })
    }

    unsafe fn init_exclusive_with_fallback(
        device: &IMMDevice,
        preferred_delivery: ExclusiveDeliveryMode,
        src_sr: u32,
        src_bd: u32,
        channels: u16,
    ) -> Result<ExclusiveInitResult, String> {
        let ch = channels.max(2).min(8);

        // 先构造按同族采样率优先的候选采样率列表：源采样率永远放第一位
        let mut sr_candidates = vec![src_sr];
        let is_44k_family = src_sr % 44_100 == 0;
        let family_list: &[u32] = if is_44k_family {
            &[352_800, 176_400, 88_200, 44_100, 705_600, 384_000, 192_000, 96_000, 48_000]
        } else {
            &[384_000, 192_000, 96_000, 48_000, 768_000, 352_800, 176_400, 88_200, 44_100]
        };
        for &sr in family_list {
            if !sr_candidates.contains(&sr) {
                sr_candidates.push(sr);
            }
        }

        // 位深优先序：源位深优先，绝不强行降位深
        let fmt_candidates: Vec<WasapiSampleFormat> = match src_bd {
            16 => vec![
                WasapiSampleFormat::I16,
                WasapiSampleFormat::I24In32,
                WasapiSampleFormat::I32,
            ],
            24 => vec![
                WasapiSampleFormat::I24In32,
                WasapiSampleFormat::I32,
                WasapiSampleFormat::I16,
            ],
            _ => vec![
                WasapiSampleFormat::I32,
                WasapiSampleFormat::I24In32,
                WasapiSampleFormat::I16,
            ],
        };

        let probe_client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("激活 IAudioClient 失败: {e}"))?;

        let mut chosen = None;
        'outer: for &sr in &sr_candidates {
            for &fmt in &fmt_candidates {
                let wf = build_waveformat_extensible(sr, ch, fmt);
                let hr = probe_client.IsFormatSupported(
                    AUDCLNT_SHAREMODE_EXCLUSIVE,
                    &wf.Format as *const WAVEFORMATEX,
                    None,
                );
                if hr.is_ok() {
                    chosen = Some((sr, fmt, wf));
                    break 'outer;
                }
            }
        }

        let (sr, fmt, wf) = chosen.ok_or_else(|| {
            "该设备未接受任何 WASAPI 独占格式（可能已被其他程序独占占用）".to_string()
        })?;

        let mut default_period: i64 = 100_000;
        let mut min_period: i64 = 100_000;
        let _ = probe_client.GetDevicePeriod(Some(&mut default_period), Some(&mut min_period));
        if default_period <= 0 {
            default_period = 100_000;
        }
        let period_ms = default_period as f64 / 10_000.0;
        drop(probe_client);

        if preferred_delivery == ExclusiveDeliveryMode::Push {
            match Self::init_exclusive_push(device, sr, ch, fmt, &wf, period_ms) {
                Ok(res) => return Ok(res),
                Err(push_err) => {
                    tracing::warn!(
                        "WASAPI 独占 Push 模式初始化未成功（{}），自动回退至 Event 硬件事件模式",
                        push_err
                    );
                }
            }
        }

        Self::init_exclusive_event(device, sr, ch, fmt, &wf, default_period, period_ms)
    }

    unsafe fn init_exclusive_push(
        device: &IMMDevice,
        sr: u32,
        ch: u16,
        fmt: WasapiSampleFormat,
        wf: &WAVEFORMATEXTENSIBLE,
        period_ms: f64,
    ) -> Result<ExclusiveInitResult, String> {
        // Push 模式严禁设置 AUDCLNT_STREAMFLAGS_EVENTCALLBACK，且 hnsPeriodicity 必须为 0
        let flags = AUDCLNT_STREAMFLAGS_NOPERSIST;
        let candidates = [1_000_000_i64, 800_000_i64, 600_000_i64, 400_000_i64];
        let mut last_err = String::new();

        for &hns in &candidates {
            let client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("激活 IAudioClient 失败: {e}"))?;

            match client.Initialize(
                AUDCLNT_SHAREMODE_EXCLUSIVE,
                flags,
                hns,
                0,
                &wf.Format as *const WAVEFORMATEX,
                None,
            ) {
                Ok(()) => {
                    let buffer_frames = client
                        .GetBufferSize()
                        .map_err(|e| format!("获取独占 Push 缓冲帧数失败: {e}"))?;
                    return Ok(ExclusiveInitResult {
                        client,
                        sample_rate: sr,
                        channels: ch,
                        format: fmt,
                        buffer_frames,
                        delivery: ExclusiveDeliveryMode::Push,
                        period_ms,
                    });
                }
                Err(err) if err.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
                    let aligned_frames = client
                        .GetBufferSize()
                        .map_err(|e| format!("读取 Push 对齐缓冲失败: {e}"))?;
                    let aligned_hns =
                        ((aligned_frames as f64 * 10_000_000.0 / sr as f64) + 0.5) as i64;
                    drop(client);
                    let retry_client: IAudioClient = device
                        .Activate(CLSCTX_ALL, None)
                        .map_err(|e| format!("Push 对齐重试激活失败: {e}"))?;
                    match retry_client.Initialize(
                        AUDCLNT_SHAREMODE_EXCLUSIVE,
                        flags,
                        aligned_hns,
                        0,
                        &wf.Format as *const WAVEFORMATEX,
                        None,
                    ) {
                        Ok(()) => {
                            let buffer_frames = retry_client
                                .GetBufferSize()
                                .map_err(|e| format!("获取独占 Push 对齐帧数失败: {e}"))?;
                            return Ok(ExclusiveInitResult {
                                client: retry_client,
                                sample_rate: sr,
                                channels: ch,
                                format: fmt,
                                buffer_frames,
                                delivery: ExclusiveDeliveryMode::Push,
                                period_ms,
                            });
                        }
                        Err(e2) => {
                            last_err = format!("WASAPI 独占 Push 对齐初始化失败: {e2}");
                        }
                    }
                }
                Err(err) => {
                    last_err = format!("WASAPI 独占 Push 初始化失败: {err}");
                }
            }
        }

        Err(if last_err.is_empty() {
            "WASAPI 独占 Push 模式不可用".to_string()
        } else {
            last_err
        })
    }

    unsafe fn init_exclusive_event(
        device: &IMMDevice,
        sr: u32,
        ch: u16,
        fmt: WasapiSampleFormat,
        wf: &WAVEFORMATEXTENSIBLE,
        default_period: i64,
        period_ms: f64,
    ) -> Result<ExclusiveInitResult, String> {
        let mut candidates = Vec::with_capacity(3);
        for &c in &[
            400_000_i64.max(default_period),
            250_000_i64.max(default_period),
            default_period,
        ] {
            if !candidates.contains(&c) {
                candidates.push(c);
            }
        }

        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_NOPERSIST;
        let mut last_err = String::new();

        for &hns in &candidates {
            let client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("激活 IAudioClient 失败: {e}"))?;

            match client.Initialize(
                AUDCLNT_SHAREMODE_EXCLUSIVE,
                flags,
                hns,
                hns,
                &wf.Format as *const WAVEFORMATEX,
                None,
            ) {
                Ok(()) => {
                    let buffer_frames = client
                        .GetBufferSize()
                        .map_err(|e| format!("获取独占 Event 缓冲帧数失败: {e}"))?;
                    return Ok(ExclusiveInitResult {
                        client,
                        sample_rate: sr,
                        channels: ch,
                        format: fmt,
                        buffer_frames,
                        delivery: ExclusiveDeliveryMode::Event,
                        period_ms,
                    });
                }
                Err(err) if err.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
                    let aligned_frames = client
                        .GetBufferSize()
                        .map_err(|e| format!("读取 Event 对齐缓冲失败: {e}"))?;
                    let aligned_hns =
                        ((aligned_frames as f64 * 10_000_000.0 / sr as f64) + 0.5) as i64;
                    drop(client);
                    let retry_client: IAudioClient = device
                        .Activate(CLSCTX_ALL, None)
                        .map_err(|e| format!("Event 对齐重试激活失败: {e}"))?;
                    match retry_client.Initialize(
                        AUDCLNT_SHAREMODE_EXCLUSIVE,
                        flags,
                        aligned_hns,
                        aligned_hns,
                        &wf.Format as *const WAVEFORMATEX,
                        None,
                    ) {
                        Ok(()) => {
                            let buffer_frames = retry_client
                                .GetBufferSize()
                                .map_err(|e| format!("获取独占 Event 对齐帧数失败: {e}"))?;
                            return Ok(ExclusiveInitResult {
                                client: retry_client,
                                sample_rate: sr,
                                channels: ch,
                                format: fmt,
                                buffer_frames,
                                delivery: ExclusiveDeliveryMode::Event,
                                period_ms,
                            });
                        }
                        Err(e2) => {
                            last_err = format!("WASAPI 独占 Event 对齐初始化失败: {e2}");
                        }
                    }
                }
                Err(err) => {
                    last_err = format!("WASAPI 独占 Event 初始化失败: {err}");
                }
            }
        }

        Err(if last_err.is_empty() {
            "WASAPI 独占模式初始化失败".to_string()
        } else {
            last_err
        })
    }

    unsafe fn init_shared(device: &IMMDevice) -> Result<ExclusiveInitResult, String> {
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("激活共享模式 IAudioClient 失败: {e}"))?;

        let mix_ptr = client
            .GetMixFormat()
            .map_err(|e| format!("获取混音器格式失败: {e}"))?;
        let mix = *mix_ptr;
        let sr = mix.nSamplesPerSec;
        let ch = mix.nChannels;
        let bits = mix.wBitsPerSample;

        let is_float = if mix.wFormatTag == WAVE_FORMAT_EXTENSIBLE as u16 {
            let ext = *(mix_ptr as *const WAVEFORMATEXTENSIBLE);
            let sub = ext.SubFormat;
            sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        } else {
            mix.wFormatTag == 3
        };

        let fmt = if is_float && bits == 32 {
            WasapiSampleFormat::F32
        } else if bits == 32 {
            WasapiSampleFormat::I32
        } else {
            WasapiSampleFormat::I16
        };

        let mut default_period: i64 = 100_000;
        let mut min_period: i64 = 100_000;
        let _ = client.GetDevicePeriod(Some(&mut default_period), Some(&mut min_period));
        let period_ms = (default_period.max(10_000) as f64) / 10_000.0;

        let res = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_NOPERSIST,
            1_000_000,
            0,
            mix_ptr,
            None,
        );
        CoTaskMemFree(Some(mix_ptr as *const _));
        res.map_err(|e| format!("WASAPI 共享模式初始化失败: {e}"))?;

        let buffer_frames = client
            .GetBufferSize()
            .map_err(|e| format!("获取共享缓冲帧数失败: {e}"))?;

        Ok(ExclusiveInitResult {
            client,
            sample_rate: sr,
            channels: ch,
            format: fmt,
            buffer_frames,
            delivery: ExclusiveDeliveryMode::Event,
            period_ms,
        })
    }

    pub fn is_disconnected(&self) -> bool {
        self.disconnected_flag.load(Ordering::SeqCst)
    }

    pub fn is_started(&self) -> bool {
        self.started
    }

    /// 设置硬件端点音量 (0.0..=1.0) 与静音
    pub fn apply_hardware_volume(&self, scalar: f32, muted: bool) -> bool {
        let Some(ref ep) = self.endpoint_volume else {
            return false;
        };
        unsafe {
            let _ = ep.SetMute(muted, std::ptr::null());
            ep.SetMasterVolumeLevelScalar(scalar.clamp(0.0, 1.0), std::ptr::null())
                .is_ok()
        }
    }

    /// 启动音频流：
    /// - Push / Shared 模式直接将环形缓冲里的真实音频预填满硬件缓冲区后再 Start()，零启动缝隙
    /// - Event 独占模式先 ResetEvent 并预填 1 周期静音再 Start()，严格遵守微软双缓冲事件时序
    pub fn start_with_prefill(
        &mut self,
        consumer: &mut AudioRingConsumer,
        sw_gain_opt: Option<f64>,
        meter_scratch: &mut Vec<f32>,
        collect_meter: bool,
    ) -> Result<(usize, bool), String> {
        if self.started {
            return Ok((0, false));
        }

        let mut prefilled_audio_frames = 0usize;
        let mut underrun = false;

        if self.spec.mode == OutputMode::Exclusive
            && self.spec.exclusive_delivery == ExclusiveDeliveryMode::Event
        {
            unsafe {
                if !self.event_handle.is_invalid() {
                    let _ = ResetEvent(self.event_handle);
                }
            }
            let _ = self.write_silence(self.spec.buffer_frames as usize);
        } else {
            let padding = unsafe { self.audio_client.GetCurrentPadding().unwrap_or(0) };
            let to_fill = self.spec.buffer_frames.saturating_sub(padding) as usize;
            if to_fill > 0 {
                let (got, u) = self.write_from_ring(
                    to_fill,
                    consumer,
                    sw_gain_opt,
                    true,
                    meter_scratch,
                    collect_meter,
                )?;
                prefilled_audio_frames = got;
                underrun = u;
            }
        }

        unsafe {
            self.audio_client.Start().map_err(|e| {
                if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                    self.disconnected_flag.store(true, Ordering::SeqCst);
                    "DEVICE_INVALIDATED".to_string()
                } else {
                    format!("启动音频流失败: {e}")
                }
            })?;
        }
        self.started = true;
        Ok((prefilled_audio_frames, underrun))
    }

    pub fn stop(&mut self) {
        if self.started {
            unsafe {
                let _ = self.audio_client.Stop();
                let _ = self.audio_client.Reset();
                if !self.event_handle.is_invalid() {
                    let _ = ResetEvent(self.event_handle);
                }
            }
            self.started = false;
        }
    }

    /// 等待下一次可写时机，返回 `(可写入帧数, 是否检测到硬件缓冲耗尽欠载)`
    pub fn wait_writable_frames(&self) -> Result<(u32, bool), String> {
        if self.is_disconnected() {
            return Err("DEVICE_INVALIDATED".to_string());
        }

        unsafe {
            if self.spec.mode == OutputMode::Exclusive
                && self.spec.exclusive_delivery == ExclusiveDeliveryMode::Push
            {
                if !self.wait_timer.is_invalid() {
                    // 负值代表相对时间（约 1/4 硬件缓冲时长，范围 5ms ~ 20ms）
                    let wait_ms = (self.spec.buffer_ms * 0.25).clamp(5.0, 20.0);
                    let due_time_hns = -((wait_ms * 10_000.0) as i64);
                    if SetWaitableTimer(self.wait_timer, &due_time_hns, 0, None, None, false)
                        .is_ok()
                    {
                        let _ = WaitForSingleObject(self.wait_timer, 250);
                    } else {
                        std::thread::sleep(std::time::Duration::from_millis(8));
                    }
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(8));
                }

                if self.is_disconnected() {
                    return Err("DEVICE_INVALIDATED".to_string());
                }

                let padding = self.audio_client.GetCurrentPadding().map_err(|e| {
                    if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                        self.disconnected_flag.store(true, Ordering::SeqCst);
                        "DEVICE_INVALIDATED".to_string()
                    } else {
                        format!("获取独占 Push 填充失败: {e}")
                    }
                })?;

                let hw_underrun = self.started && padding == 0;
                return Ok((self.spec.buffer_frames.saturating_sub(padding), hw_underrun));
            }

            // Event 模式 / Shared 模式
            let w = WaitForSingleObject(self.event_handle, 250);
            if self.is_disconnected() {
                return Err("DEVICE_INVALIDATED".to_string());
            }
            if w != WAIT_OBJECT_0 {
                if let Err(e) = self.audio_client.GetCurrentPadding() {
                    if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                        self.disconnected_flag.store(true, Ordering::SeqCst);
                        return Err("DEVICE_INVALIDATED".to_string());
                    }
                }
                return Ok((0, false));
            }

            let padding = match self.spec.mode {
                OutputMode::Exclusive => 0u32,
                OutputMode::Shared => self.audio_client.GetCurrentPadding().map_err(|e| {
                    if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                        self.disconnected_flag.store(true, Ordering::SeqCst);
                        "DEVICE_INVALIDATED".to_string()
                    } else {
                        format!("获取共享填充失败: {e}")
                    }
                })?,
            };

            Ok((self.spec.buffer_frames.saturating_sub(padding), false))
        }
    }

    /// 零分配实时消费环形缓冲区并直写 WASAPI DMA（单次 GetBuffer / ReleaseBuffer）
    /// 返回 `(实际消费音频帧数, 是否发生环形缓冲欠载)`
    pub fn write_from_ring(
        &mut self,
        total_frames: usize,
        consumer: &mut AudioRingConsumer,
        sw_gain_opt: Option<f64>,
        allow_eof_silence: bool,
        meter_scratch: &mut Vec<f32>,
        collect_meter: bool,
    ) -> Result<(usize, bool), String> {
        if total_frames == 0 {
            return Ok((0, false));
        }
        if self.is_disconnected() {
            return Err("DEVICE_INVALIDATED".to_string());
        }

        let dst_ch = self.spec.channels as usize;
        let out_fmt = self.spec.format;
        let block_align = dst_ch * (out_fmt.container_bits() as usize / 8);
        let needed_bytes = total_frames * block_align;
        let is_muted = sw_gain_opt.is_some_and(|g| g <= 1e-6);

        unsafe {
            let ptr = self
                .render_client
                .GetBuffer(total_frames as u32)
                .map_err(|e| {
                    if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                        self.disconnected_flag.store(true, Ordering::SeqCst);
                        "DEVICE_INVALIDATED".to_string()
                    } else {
                        format!("GetBuffer 失败: {e}")
                    }
                })?;

            let got;
            let mut release_flags = 0u32;

            if sw_gain_opt.is_none() {
                // 100% Bit-Perfect 纯零拷贝路径：直接从 SPSC 环 memcpy 到硬件 DMA 映射页
                got = consumer.pop_into_raw(ptr, total_frames);
                if got < total_frames {
                    std::ptr::write_bytes(
                        ptr.add(got * block_align),
                        0,
                        (total_frames - got) * block_align,
                    );
                }
                if got == 0 {
                    release_flags = 2; // AUDCLNT_BUFFERFLAGS_SILENT
                } else if collect_meter {
                    fill_meter_scratch_from_raw(
                        std::slice::from_raw_parts(ptr, got * block_align),
                        out_fmt,
                        meter_scratch,
                    );
                }
            } else {
                if self.scratch_bytes.len() < needed_bytes {
                    self.scratch_bytes.resize(needed_bytes, 0);
                }
                got = consumer.pop_into_raw(self.scratch_bytes.as_mut_ptr(), total_frames);

                if is_muted || got == 0 {
                    std::ptr::write_bytes(ptr, 0, needed_bytes);
                    release_flags = 2;
                    if collect_meter && got > 0 {
                        meter_scratch.clear();
                        meter_scratch.resize(got * dst_ch, 0.0);
                    }
                } else {
                    let gain = sw_gain_opt.unwrap_or(1.0);
                    apply_gain_tpdf_from_packed(
                        &self.scratch_bytes[..got * block_align],
                        ptr,
                        got,
                        dst_ch,
                        out_fmt,
                        gain,
                        &mut self.rng_state,
                    );
                    if got < total_frames {
                        std::ptr::write_bytes(
                            ptr.add(got * block_align),
                            0,
                            (total_frames - got) * block_align,
                        );
                    }
                    if collect_meter {
                        fill_meter_scratch_from_raw(
                            std::slice::from_raw_parts(ptr, got * block_align),
                            out_fmt,
                            meter_scratch,
                        );
                    }
                }
            }

            let ring_underrun = got < total_frames && !allow_eof_silence;

            self.render_client
                .ReleaseBuffer(total_frames as u32, release_flags)
                .map_err(|e| {
                    if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                        self.disconnected_flag.store(true, Ordering::SeqCst);
                        "DEVICE_INVALIDATED".to_string()
                    } else {
                        format!("ReleaseBuffer 失败: {e}")
                    }
                })?;

            Ok((got, ring_underrun))
        }
    }

    pub fn write_silence(&mut self, frames: usize) -> Result<(), String> {
        if frames == 0 {
            return Ok(());
        }
        unsafe {
            let ptr = self
                .render_client
                .GetBuffer(frames as u32)
                .map_err(|e| format!("写入静音失败: {e}"))?;
            let bytes = frames
                * (self.spec.channels as usize)
                * (self.spec.format.container_bits() as usize / 8);
            std::ptr::write_bytes(ptr, 0, bytes);
            self.render_client
                .ReleaseBuffer(frames as u32, 2)
                .map_err(|e| format!("释放静音缓冲失败: {e}"))?;
        }
        Ok(())
    }
}

impl Drop for WasapiOutputSession {
    fn drop(&mut self) {
        self.stop();
        unsafe {
            if let Some(ref client) = self.watcher_client {
                let _ = self.enumerator.UnregisterEndpointNotificationCallback(client);
            }
            if !self.mmcss_handle.is_invalid() {
                let _ = AvRevertMmThreadCharacteristics(self.mmcss_handle);
            }
            if !self.wait_timer.is_invalid() {
                let _ = CloseHandle(self.wait_timer);
            }
            if !self.event_handle.is_invalid() {
                let _ = SetEvent(self.event_handle);
                let _ = CloseHandle(self.event_handle);
            }
            if self.com_initialized {
                CoUninitialize();
            }
        }
    }
}

/// 将解码后的 `SampleBuffer` 无损打包为目标 WASAPI 设备原生字节流（供解码线程使用）
/// - 对匹配位深与声道数（`I16->I16`, `I24In32->I24In32(<<8)`, `I32->I32`, `F32->F32`）执行零浮点纯整数位精确打包
/// - 若存在 Seek 微淡入需求，在打包时平滑施加以保证实时渲染线程完全零额外状态
pub fn pack_sample_buffer_to_wasapi_bytes(
    buf: &SampleBuffer,
    src_ch: usize,
    dst_ch: usize,
    target_fmt: WasapiSampleFormat,
    fade_in_left: &mut usize,
    fade_in_total: usize,
    out: &mut Vec<u8>,
) {
    out.clear();
    let src_ch = src_ch.max(1);
    let dst_ch = dst_ch.max(1);
    let frames = buf.frame_count(src_ch);
    if frames == 0 {
        return;
    }

    let frame_bytes = dst_ch * (target_fmt.container_bits() as usize / 8);
    out.reserve(frames * frame_bytes);

    if *fade_in_left == 0 && src_ch == dst_ch {
        match (buf, target_fmt) {
            (SampleBuffer::I16(src), WasapiSampleFormat::I16) => {
                let byte_len = frames * dst_ch * 2;
                out.resize(byte_len, 0);
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        src.as_ptr() as *const u8,
                        out.as_mut_ptr(),
                        byte_len,
                    );
                }
                return;
            }
            (SampleBuffer::I24In32(src), WasapiSampleFormat::I24In32) => {
                let samples = frames * dst_ch;
                out.resize(samples * 4, 0);
                let dst_i32 =
                    unsafe { std::slice::from_raw_parts_mut(out.as_mut_ptr() as *mut i32, samples) };
                for i in 0..samples {
                    dst_i32[i] = src[i] << 8;
                }
                return;
            }
            (SampleBuffer::I32(src), WasapiSampleFormat::I32) => {
                let byte_len = frames * dst_ch * 4;
                out.resize(byte_len, 0);
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        src.as_ptr() as *const u8,
                        out.as_mut_ptr(),
                        byte_len,
                    );
                }
                return;
            }
            (SampleBuffer::F32(src), WasapiSampleFormat::F32) => {
                let byte_len = frames * dst_ch * 4;
                out.resize(byte_len, 0);
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        src.as_ptr() as *const u8,
                        out.as_mut_ptr(),
                        byte_len,
                    );
                }
                return;
            }
            _ => {}
        }
    }

    // 需要声道适配、格式转换或 Seek 微淡入时的路径
    out.resize(frames * frame_bytes, 0);
    let get_norm = |f_idx: usize, c_idx: usize| -> f64 {
        let sc = c_idx.min(src_ch - 1);
        let pos = f_idx * src_ch + sc;
        match buf {
            SampleBuffer::I16(v) => v[pos] as f64 / 32768.0,
            SampleBuffer::I24In32(v) => v[pos] as f64 / 8388608.0,
            SampleBuffer::I32(v) => v[pos] as f64 / 2147483648.0,
            SampleBuffer::F32(v) => v[pos] as f64,
        }
    };

    for f in 0..frames {
        let ramp = if *fade_in_left > 0 {
            let done = fade_in_total.saturating_sub(*fade_in_left);
            *fade_in_left -= 1;
            ((done + 1) as f64 / fade_in_total.max(1) as f64).clamp(0.02, 1.0)
        } else {
            1.0
        };

        for c in 0..dst_ch {
            let val = if c < src_ch || src_ch == 1 {
                get_norm(f, c) * ramp
            } else {
                0.0
            };
            let idx = f * dst_ch + c;
            match target_fmt {
                WasapiSampleFormat::I16 => {
                    let s = (val * 32768.0).round().clamp(-32768.0, 32767.0) as i16;
                    unsafe {
                        let p = (out.as_mut_ptr() as *mut i16).add(idx);
                        *p = s;
                    }
                }
                WasapiSampleFormat::I24In32 => {
                    let s = (val * 8388608.0).round().clamp(-8388608.0, 8388607.0) as i32;
                    unsafe {
                        let p = (out.as_mut_ptr() as *mut i32).add(idx);
                        *p = s << 8;
                    }
                }
                WasapiSampleFormat::I32 => {
                    let s = (val * 2147483648.0)
                        .round()
                        .clamp(-2147483648.0, 2147483647.0) as i32;
                    unsafe {
                        let p = (out.as_mut_ptr() as *mut i32).add(idx);
                        *p = s;
                    }
                }
                WasapiSampleFormat::F32 => unsafe {
                    let p = (out.as_mut_ptr() as *mut f32).add(idx);
                    *p = val as f32;
                },
            }
        }
    }
}

#[inline]
fn next_tpdf_u64(rng: &mut u64) -> f64 {
    let mut next = || -> f64 {
        let mut x = *rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *rng = x;
        (x as f64) / (u64::MAX as f64)
    };
    next() - next()
}

unsafe fn apply_gain_tpdf_from_packed(
    src_bytes: &[u8],
    dst_ptr: *mut u8,
    frames: usize,
    dst_ch: usize,
    fmt: WasapiSampleFormat,
    gain: f64,
    rng: &mut u64,
) {
    let count = frames * dst_ch;
    match fmt {
        WasapiSampleFormat::I16 => {
            let src = std::slice::from_raw_parts(src_bytes.as_ptr() as *const i16, count);
            let dst = std::slice::from_raw_parts_mut(dst_ptr as *mut i16, count);
            for i in 0..count {
                let s = (src[i] as f64) * gain + next_tpdf_u64(rng);
                dst[i] = s.round().clamp(-32768.0, 32767.0) as i16;
            }
        }
        WasapiSampleFormat::I24In32 => {
            let src = std::slice::from_raw_parts(src_bytes.as_ptr() as *const i32, count);
            let dst = std::slice::from_raw_parts_mut(dst_ptr as *mut i32, count);
            for i in 0..count {
                let v24 = (src[i] >> 8) as f64 * gain + next_tpdf_u64(rng);
                let c = v24.round().clamp(-8388608.0, 8388607.0) as i32;
                dst[i] = c << 8;
            }
        }
        WasapiSampleFormat::I32 => {
            let src = std::slice::from_raw_parts(src_bytes.as_ptr() as *const i32, count);
            let dst = std::slice::from_raw_parts_mut(dst_ptr as *mut i32, count);
            for i in 0..count {
                let s = (src[i] as f64) * gain;
                dst[i] = s.round().clamp(-2147483648.0, 2147483647.0) as i32;
            }
        }
        WasapiSampleFormat::F32 => {
            let src = std::slice::from_raw_parts(src_bytes.as_ptr() as *const f32, count);
            let dst = std::slice::from_raw_parts_mut(dst_ptr as *mut f32, count);
            for i in 0..count {
                dst[i] = ((src[i] as f64) * gain) as f32;
            }
        }
    }
}

unsafe fn fill_meter_scratch_from_raw(
    raw: &[u8],
    fmt: WasapiSampleFormat,
    meter_scratch: &mut Vec<f32>,
) {
    meter_scratch.clear();
    match fmt {
        WasapiSampleFormat::I16 => {
            let s = std::slice::from_raw_parts(raw.as_ptr() as *const i16, raw.len() / 2);
            meter_scratch.extend(s.iter().map(|&v| v as f32 / 32768.0));
        }
        WasapiSampleFormat::I24In32 | WasapiSampleFormat::I32 => {
            let s = std::slice::from_raw_parts(raw.as_ptr() as *const i32, raw.len() / 4);
            meter_scratch.extend(s.iter().map(|&v| (v as f64 / 2147483648.0) as f32));
        }
        WasapiSampleFormat::F32 => {
            let s = std::slice::from_raw_parts(raw.as_ptr() as *const f32, raw.len() / 4);
            meter_scratch.extend_from_slice(s);
        }
    }
}

/// 保留用于离线打包校验与测试的线性缓冲填充器
#[allow(dead_code)]
pub struct WasapiBufferWriter<'a> {
    base_ptr: *mut u8,
    total_frames: usize,
    written_frames: usize,
    dst_channels: usize,
    out_fmt: WasapiSampleFormat,
    block_align_bytes: usize,
    rng_state: &'a mut u64,
}

#[allow(dead_code)]
impl<'a> WasapiBufferWriter<'a> {
    pub fn remaining_frames(&self) -> usize {
        self.total_frames.saturating_sub(self.written_frames)
    }

    pub fn written_frames(&self) -> usize {
        self.written_frames
    }

    pub fn push_frames(
        &mut self,
        buf: &SampleBuffer,
        src_channels: usize,
        frame_offset: usize,
        frames_to_write: usize,
        gain_opt: Option<f64>,
    ) {
        let take = frames_to_write.min(self.remaining_frames());
        if take == 0 {
            return;
        }
        let dst_ch = self.dst_channels;
        let out_fmt = self.out_fmt;

        unsafe {
            let ptr = self
                .base_ptr
                .add(self.written_frames * self.block_align_bytes);

            if gain_opt.is_none() && src_channels == dst_ch {
                match (buf, out_fmt) {
                    (SampleBuffer::I16(src), WasapiSampleFormat::I16) => {
                        let start = frame_offset * src_channels;
                        let count = take * dst_ch;
                        let dst_slice = std::slice::from_raw_parts_mut(ptr as *mut i16, count);
                        dst_slice.copy_from_slice(&src[start..start + count]);
                    }
                    (SampleBuffer::I24In32(src), WasapiSampleFormat::I24In32) => {
                        let start = frame_offset * src_channels;
                        let count = take * dst_ch;
                        let dst_slice = std::slice::from_raw_parts_mut(ptr as *mut i32, count);
                        for i in 0..count {
                            dst_slice[i] = src[start + i] << 8;
                        }
                    }
                    (SampleBuffer::I32(src), WasapiSampleFormat::I32) => {
                        let start = frame_offset * src_channels;
                        let count = take * dst_ch;
                        let dst_slice = std::slice::from_raw_parts_mut(ptr as *mut i32, count);
                        dst_slice.copy_from_slice(&src[start..start + count]);
                    }
                    (SampleBuffer::F32(src), WasapiSampleFormat::F32) => {
                        let start = frame_offset * src_channels;
                        let count = take * dst_ch;
                        let dst_slice = std::slice::from_raw_parts_mut(ptr as *mut f32, count);
                        dst_slice.copy_from_slice(&src[start..start + count]);
                    }
                    _ => {
                        self.write_converted(
                            ptr,
                            buf,
                            src_channels,
                            dst_ch,
                            frame_offset,
                            take,
                            out_fmt,
                            1.0,
                            false,
                        );
                    }
                }
            } else {
                let gain = gain_opt.unwrap_or(1.0);
                let apply_tpdf = gain_opt.is_some();
                self.write_converted(
                    ptr,
                    buf,
                    src_channels,
                    dst_ch,
                    frame_offset,
                    take,
                    out_fmt,
                    gain,
                    apply_tpdf,
                );
            }
        }
        self.written_frames += take;
    }

    pub fn fill_remaining_silence(&mut self) {
        let rem = self.remaining_frames();
        if rem == 0 {
            return;
        }
        unsafe {
            let ptr = self
                .base_ptr
                .add(self.written_frames * self.block_align_bytes);
            std::ptr::write_bytes(ptr, 0, rem * self.block_align_bytes);
        }
        self.written_frames = self.total_frames;
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn write_converted(
        &mut self,
        ptr: *mut u8,
        buf: &SampleBuffer,
        src_ch: usize,
        dst_ch: usize,
        frame_offset: usize,
        frames: usize,
        out_fmt: WasapiSampleFormat,
        gain: f64,
        apply_tpdf: bool,
    ) {
        let get_f64 = |f_idx: usize, c_idx: usize| -> f64 {
            let sc = c_idx.min(src_ch.saturating_sub(1));
            let pos = (frame_offset + f_idx) * src_ch + sc;
            let raw = match buf {
                SampleBuffer::I16(v) => v[pos] as f64 / 32768.0,
                SampleBuffer::I24In32(v) => v[pos] as f64 / 8388608.0,
                SampleBuffer::I32(v) => v[pos] as f64 / 2147483648.0,
                SampleBuffer::F32(v) => v[pos] as f64,
            };
            raw * gain
        };

        match out_fmt {
            WasapiSampleFormat::I16 => {
                let dst = std::slice::from_raw_parts_mut(ptr as *mut i16, frames * dst_ch);
                for f in 0..frames {
                    for c in 0..dst_ch {
                        let s = if c < src_ch || src_ch == 1 {
                            get_f64(f, c) * 32768.0
                        } else {
                            0.0
                        };
                        let dither = if apply_tpdf {
                            next_tpdf_u64(self.rng_state)
                        } else {
                            0.0
                        };
                        dst[f * dst_ch + c] =
                            (s + dither).round().clamp(-32768.0, 32767.0) as i16;
                    }
                }
            }
            WasapiSampleFormat::I24In32 => {
                let dst = std::slice::from_raw_parts_mut(ptr as *mut i32, frames * dst_ch);
                for f in 0..frames {
                    for c in 0..dst_ch {
                        let s = if c < src_ch || src_ch == 1 {
                            get_f64(f, c) * 8388608.0
                        } else {
                            0.0
                        };
                        let dither = if apply_tpdf {
                            next_tpdf_u64(self.rng_state)
                        } else {
                            0.0
                        };
                        let i24 = (s + dither).round().clamp(-8388608.0, 8388607.0) as i32;
                        dst[f * dst_ch + c] = i24 << 8;
                    }
                }
            }
            WasapiSampleFormat::I32 => {
                let dst = std::slice::from_raw_parts_mut(ptr as *mut i32, frames * dst_ch);
                for f in 0..frames {
                    for c in 0..dst_ch {
                        let s = if c < src_ch || src_ch == 1 {
                            get_f64(f, c) * 2147483648.0
                        } else {
                            0.0
                        };
                        dst[f * dst_ch + c] = s.round().clamp(-2147483648.0, 2147483647.0) as i32;
                    }
                }
            }
            WasapiSampleFormat::F32 => {
                let dst = std::slice::from_raw_parts_mut(ptr as *mut f32, frames * dst_ch);
                for f in 0..frames {
                    for c in 0..dst_ch {
                        let s = if c < src_ch || src_ch == 1 {
                            get_f64(f, c)
                        } else {
                            0.0
                        };
                        dst[f * dst_ch + c] = s as f32;
                    }
                }
            }
        }
    }
}

unsafe fn build_waveformat_extensible(
    sample_rate: u32,
    channels: u16,
    fmt: WasapiSampleFormat,
) -> WAVEFORMATEXTENSIBLE {
    let container_bits = fmt.container_bits();
    let valid_bits = fmt.valid_bits();
    let block_align = channels * (container_bits / 8);
    let avg_bytes_per_sec = sample_rate * block_align as u32;

    let channel_mask = match channels {
        1 => 0x4, // SPEAKER_FRONT_CENTER
        2 => SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT,
        4 => 0x33,
        6 => 0x3F,
        8 => 0x63F,
        _ => SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT,
    };

    let sub_format: GUID = match fmt {
        WasapiSampleFormat::F32 => KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
        _ => KSDATAFORMAT_SUBTYPE_PCM,
    };

    let mut wf: WAVEFORMATEXTENSIBLE = std::mem::zeroed();
    wf.Format.wFormatTag = WAVE_FORMAT_EXTENSIBLE as u16;
    wf.Format.nChannels = channels;
    wf.Format.nSamplesPerSec = sample_rate;
    wf.Format.nAvgBytesPerSec = avg_bytes_per_sec;
    wf.Format.nBlockAlign = block_align;
    wf.Format.wBitsPerSample = container_bits;
    wf.Format.cbSize = 22;
    wf.Samples.wValidBitsPerSample = valid_bits;
    wf.dwChannelMask = channel_mask;
    wf.SubFormat = sub_format;

    let _ = WAVE_FORMAT_PCM;
    wf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_real_host_wasapi_device_enumeration() {
        let devices = list_output_devices().expect("WASAPI 设备枚举不应失败");
        println!("本机检测到的 WASAPI 输出设备数量: {}", devices.len());
        for d in &devices {
            println!(
                " - {} [default={}, hw_vol={}]",
                d.name, d.is_default, d.supports_hardware_volume
            );
        }
        assert!(
            !devices.is_empty(),
            "当前 Windows 主机至少应存在 1 个 Active 音频输出端点"
        );
    }

    #[test]
    fn test_wasapi_buffer_writer_multi_chunk_bit_exact() {
        let mut dma = vec![0x5555_5555_i32; 10 * 2];
        let mut rng = 0x1234_5678_9ABC_DEF0_u64;
        let mut writer = WasapiBufferWriter {
            base_ptr: dma.as_mut_ptr() as *mut u8,
            total_frames: 10,
            written_frames: 0,
            dst_channels: 2,
            out_fmt: WasapiSampleFormat::I24In32,
            block_align_bytes: 8,
            rng_state: &mut rng,
        };

        let chunk1 = SampleBuffer::I24In32(vec![100, -100, 0x123456, -0x123456, 777, -777]);
        let chunk2 = SampleBuffer::I24In32(vec![1, -1, 2, -2, 3, -3, 0x7FFFFF, -0x800000]);

        writer.push_frames(&chunk1, 2, 0, 3, None);
        assert_eq!(writer.written_frames(), 3);
        writer.push_frames(&chunk2, 2, 0, 4, None);
        assert_eq!(writer.written_frames(), 7);
        writer.fill_remaining_silence();
        assert_eq!(writer.written_frames(), 10);

        assert_eq!(dma[0], 100 << 8);
        assert_eq!(dma[2], 0x123456 << 8);
        assert_eq!(dma[12], 0x7FFFFF << 8);
        assert_eq!(dma[13], i32::MIN);
        assert!(dma[14..20].iter().all(|&s| s == 0));
    }

    #[test]
    fn test_pack_sample_buffer_to_wasapi_bytes_bit_exact() {
        let mut out = Vec::new();
        let mut fade = 0usize;

        // 16-bit PCM 直通打包
        let s16 = SampleBuffer::I16(vec![1234, -5678, i16::MAX, i16::MIN]);
        pack_sample_buffer_to_wasapi_bytes(&s16, 2, 2, WasapiSampleFormat::I16, &mut fade, 0, &mut out);
        assert_eq!(out.len(), 8);
        assert_eq!(i16::from_le_bytes([out[0], out[1]]), 1234);
        assert_eq!(i16::from_le_bytes([out[2], out[3]]), -5678);
        assert_eq!(i16::from_le_bytes([out[4], out[5]]), i16::MAX);
        assert_eq!(i16::from_le_bytes([out[6], out[7]]), i16::MIN);

        // 24-in-32 PCM 左移 8 位 Bit-Exact 打包
        let s24 = SampleBuffer::I24In32(vec![0x123456, -0x010203, 0x7FFFFF, -0x800000]);
        pack_sample_buffer_to_wasapi_bytes(
            &s24,
            2,
            2,
            WasapiSampleFormat::I24In32,
            &mut fade,
            0,
            &mut out,
        );
        assert_eq!(out.len(), 16);
        assert_eq!(i32::from_le_bytes(out[0..4].try_into().unwrap()), 0x123456 << 8);
        assert_eq!(
            i32::from_le_bytes(out[4..8].try_into().unwrap()),
            (-0x010203_i32) << 8
        );
        assert_eq!(
            i32::from_le_bytes(out[8..12].try_into().unwrap()),
            0x7FFFFF00_i32
        );
        assert_eq!(
            i32::from_le_bytes(out[12..16].try_into().unwrap()),
            i32::MIN
        );

        // 32-bit PCM 直通打包
        let s32 = SampleBuffer::I32(vec![0x11223344, -0x55667788]);
        pack_sample_buffer_to_wasapi_bytes(&s32, 2, 2, WasapiSampleFormat::I32, &mut fade, 0, &mut out);
        assert_eq!(i32::from_le_bytes(out[0..4].try_into().unwrap()), 0x11223344);
        assert_eq!(
            i32::from_le_bytes(out[4..8].try_into().unwrap()),
            -0x55667788
        );

        // 32-bit Float 直通打包
        let sf32 = SampleBuffer::F32(vec![0.25_f32, -0.75_f32]);
        pack_sample_buffer_to_wasapi_bytes(
            &sf32,
            2,
            2,
            WasapiSampleFormat::F32,
            &mut fade,
            0,
            &mut out,
        );
        assert_eq!(f32::from_le_bytes(out[0..4].try_into().unwrap()), 0.25_f32);
        assert_eq!(f32::from_le_bytes(out[4..8].try_into().unwrap()), -0.75_f32);
    }
}
