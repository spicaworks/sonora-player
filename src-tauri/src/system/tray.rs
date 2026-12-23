use crate::audio::controller::{AudioController, PlayerCommand};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

pub fn setup_tray(
    app: &AppHandle,
    controller: AudioController,
    quitting_flag: Arc<AtomicBool>,
) -> tauri::Result<()> {
    let toggle_item = MenuItem::with_id(app, "tray_toggle", "播放 / 暂停", true, None::<&str>)?;
    let prev_item = MenuItem::with_id(app, "tray_prev", "上一首", true, None::<&str>)?;
    let next_item = MenuItem::with_id(app, "tray_next", "下一首", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let show_item = MenuItem::with_id(app, "tray_show", "显示 Sonora 主窗口", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "tray_quit", "彻底退出", true, None::<&str>)?;

    let menu = Menu::with_items(
        app,
        &[
            &toggle_item,
            &prev_item,
            &next_item,
            &sep,
            &show_item,
            &quit_item,
        ],
    )?;

    let mut builder = TrayIconBuilder::with_id("sonora-tray")
        .menu(&menu)
        .tooltip("Sonora — 高音质本地播放器")
        .show_menu_on_left_click(false);

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    builder
        .on_menu_event(move |app_handle, event| match event.id().as_ref() {
            "tray_toggle" => controller.send(PlayerCommand::TogglePlay),
            "tray_prev" => controller.send(PlayerCommand::Prev),
            "tray_next" => controller.send(PlayerCommand::Next),
            "tray_show" => show_main_window(app_handle),
            "tray_quit" => {
                quitting_flag.store(true, Ordering::SeqCst);
                controller.send(PlayerCommand::Shutdown);
                app_handle.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;

    Ok(())
}

pub fn show_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}
