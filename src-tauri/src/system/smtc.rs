use crate::audio::controller::{AudioController, PlaybackStatus, PlayerCommand};
use crate::library::db::TrackRecord;
use std::path::PathBuf;
use tauri::WebviewWindow;
use windows::core::HSTRING;
use windows::Foundation::TypedEventHandler;
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
    SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
};
use windows::Storage::Streams::RandomAccessStreamReference;
use windows::Storage::StorageFile;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;

/// Windows 系统媒体传输控制 (SMTC) 桥接器
#[derive(Clone)]
pub struct SmtcBridge {
    inner: Option<SystemMediaTransportControls>,
    covers_dir: PathBuf,
}

unsafe impl Send for SmtcBridge {}
unsafe impl Sync for SmtcBridge {}

impl SmtcBridge {
    pub fn init(window: &WebviewWindow, controller: AudioController, covers_dir: PathBuf) -> Self {
        let smtc = match Self::try_init(window, controller) {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::warn!("SMTC 初始化已降级忽略: {e}");
                None
            }
        };
        Self {
            inner: smtc,
            covers_dir,
        }
    }

    fn try_init(
        window: &WebviewWindow,
        controller: AudioController,
    ) -> Result<SystemMediaTransportControls, String> {
        let raw_hwnd = window
            .hwnd()
            .map_err(|e| format!("获取主窗口 HWND 失败: {e}"))?;
        let hwnd = HWND(raw_hwnd.0);

        let interop: ISystemMediaTransportControlsInterop = windows::core::factory::<
            SystemMediaTransportControls,
            ISystemMediaTransportControlsInterop,
        >()
        .map_err(|e| format!("获取 SMTC Interop 工厂失败: {e}"))?;

        let smtc: SystemMediaTransportControls = unsafe {
            interop
                .GetForWindow(hwnd)
                .map_err(|e| format!("GetForWindow 获取 SMTC 失败: {e}"))?
        };

        smtc.SetIsEnabled(true)
            .map_err(|e| format!("启用 SMTC 失败: {e}"))?;
        let _ = smtc.SetIsPlayEnabled(true);
        let _ = smtc.SetIsPauseEnabled(true);
        let _ = smtc.SetIsNextEnabled(true);
        let _ = smtc.SetIsPreviousEnabled(true);
        let _ = smtc.SetIsStopEnabled(true);
        let _ = smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed);

        let handler = TypedEventHandler::<
            SystemMediaTransportControls,
            SystemMediaTransportControlsButtonPressedEventArgs,
        >::new(move |_sender, args| {
            if let Some(args) = args {
                if let Ok(btn) = args.Button() {
                    match btn {
                        SystemMediaTransportControlsButton::Play => {
                            controller.send(PlayerCommand::Resume);
                        }
                        SystemMediaTransportControlsButton::Pause => {
                            controller.send(PlayerCommand::Pause);
                        }
                        SystemMediaTransportControlsButton::Next => {
                            controller.send(PlayerCommand::Next);
                        }
                        SystemMediaTransportControlsButton::Previous => {
                            controller.send(PlayerCommand::Prev);
                        }
                        SystemMediaTransportControlsButton::Stop => {
                            controller.send(PlayerCommand::Pause);
                        }
                        _ => {}
                    }
                }
            }
            Ok(())
        });

        let _ = smtc.ButtonPressed(&handler);
        Ok(smtc)
    }

    pub fn update(&self, status: PlaybackStatus, track: Option<&TrackRecord>) {
        let Some(ref smtc) = self.inner else {
            return;
        };

        let winrt_status = match status {
            PlaybackStatus::Playing => MediaPlaybackStatus::Playing,
            PlaybackStatus::Paused => MediaPlaybackStatus::Paused,
            PlaybackStatus::Stopped => MediaPlaybackStatus::Stopped,
        };
        let _ = smtc.SetPlaybackStatus(winrt_status);

        if let Some(t) = track {
            if let Ok(updater) = smtc.DisplayUpdater() {
                let _ = updater.SetType(MediaPlaybackType::Music);
                if let Ok(music) = updater.MusicProperties() {
                    let _ = music.SetTitle(&HSTRING::from(&t.title));
                    let _ = music.SetArtist(&HSTRING::from(&t.artist));
                    let _ = music.SetAlbumTitle(&HSTRING::from(&t.album));
                }
                if let Some(ref hash) = t.cover_hash {
                    let thumb_path = self.covers_dir.join(format!("{hash}_thumb.jpg"));
                    if thumb_path.is_file() {
                        if let Some(p_str) = thumb_path.to_str() {
                            if let Ok(op) = StorageFile::GetFileFromPathAsync(&HSTRING::from(p_str))
                            {
                                if let Ok(file) = op.get() {
                                    if let Ok(stream_ref) =
                                        RandomAccessStreamReference::CreateFromFile(&file)
                                    {
                                        let _ = updater.SetThumbnail(&stream_ref);
                                    }
                                }
                            }
                        }
                    }
                } else {
                    let _ = updater.SetThumbnail(None);
                }
                let _ = updater.Update();
            }
        }
    }
}
