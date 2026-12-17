use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use anyhow::{Context, Result, bail};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
    DeleteObject, FF_MODERN, FIXED_PITCH, FW_NORMAL, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS,
    SetBkColor, SetTextColor,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{
    EM_REPLACESEL, EM_SCROLLCARET, EM_SETLIMITTEXT, EM_SETSEL,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY, GetClientRect, GetMessageW,
    GetWindowTextLengthW, IsWindowVisible, LoadIconW, MSG, MoveWindow, PostQuitMessage,
    RegisterClassW, SW_HIDE, SW_SHOW, SendMessageW, SetForegroundWindow, SetWindowTextW,
    ShowWindow, TranslateMessage, WM_APP, WM_CLOSE, WM_CTLCOLORSTATIC, WM_DESTROY, WM_ENDSESSION,
    WM_QUERYENDSESSION, WM_SETFONT, WM_SIZE, WNDCLASSW, WS_CHILD, WS_HSCROLL, WS_OVERLAPPEDWINDOW,
    WS_VISIBLE, WS_VSCROLL,
};

use crate::icon_data;
use crate::logger::{self, LogUpdate};
use crate::worker::{RunMode, UiNotifier, WorkerControl};

pub const WM_APP_STATUS_UPDATE: u32 = WM_APP + 1;
const WM_APP_MENU_EVENT: u32 = WM_APP + 2;
const WM_APP_TRAY_CLICK: u32 = WM_APP + 3;
const WM_APP_LOG_UPDATE: u32 = WM_APP + 4;

const WINDOW_CLASS_NAME: &str = "c7z_log_window";
const LOG_BG_COLOR: u32 = 0x001E_1E1E; // RGB(30, 30, 30)
const LOG_FG_COLOR: u32 = 0x00DC_DCDC; // RGB(220, 220, 220)

struct AppUiState {
    edit_hwnd: HWND,
    font: HFONT,
    bg_brush: HBRUSH,
    control: Arc<WorkerControl>,
    status_notifier: Arc<UiNotifier>,
    log_notifier: Arc<UiNotifier>,
    menu_notifier: Arc<UiNotifier>,
    tray_click_notifier: Arc<UiNotifier>,
    menu_queue: Arc<Mutex<VecDeque<MenuId>>>,
    worker_handle: Option<JoinHandle<()>>,
    tray_icon: Option<TrayIcon>,
    status_item: MenuItem,
    pause_resume_item: MenuItem,
    pause_resume_id: MenuId,
    rescan_id: MenuId,
    export_efu_id: MenuId,
    exit_id: MenuId,
}

impl AppUiState {
    fn refresh_ui(&self) {
        let snap = self.control.snapshot();
        self.status_item.set_text(snap.menu_status_text());
        match snap.run_mode {
            RunMode::Paused => self.pause_resume_item.set_text("再開"),
            RunMode::Running | RunMode::Stopping => self.pause_resume_item.set_text("一時停止"),
        }
        if let Some(tray) = &self.tray_icon {
            let _ = tray.set_tooltip(Some(snap.tooltip_text()));
        }
    }

    fn flush_logs_to_edit(&self) {
        if self.edit_hwnd.is_null() {
            return;
        }
        match logger::take_updates() {
            LogUpdate::None => {}
            LogUpdate::ReplaceAll(text) => {
                let wide = to_wide_null(&text);
                unsafe {
                    SetWindowTextW(self.edit_hwnd, wide.as_ptr());
                    let len = GetWindowTextLengthW(self.edit_hwnd);
                    SendMessageW(self.edit_hwnd, EM_SETSEL, len as WPARAM, len as LPARAM);
                    SendMessageW(self.edit_hwnd, EM_SCROLLCARET, 0, 0);
                }
            }
            LogUpdate::Append(text) => {
                let wide = to_wide_null(&text);
                unsafe {
                    let len = GetWindowTextLengthW(self.edit_hwnd);
                    SendMessageW(self.edit_hwnd, EM_SETSEL, len as WPARAM, len as LPARAM);
                    SendMessageW(self.edit_hwnd, EM_REPLACESEL, 0, wide.as_ptr() as LPARAM);
                    SendMessageW(self.edit_hwnd, EM_SCROLLCARET, 0, 0);
                }
            }
        }
    }

    fn scroll_log_to_bottom(&self) {
        if self.edit_hwnd.is_null() {
            return;
        }
        unsafe {
            let len = GetWindowTextLengthW(self.edit_hwnd);
            SendMessageW(self.edit_hwnd, EM_SETSEL, len as WPARAM, len as LPARAM);
            SendMessageW(self.edit_hwnd, EM_SCROLLCARET, 0, 0);
        }
    }

    fn shutdown_gracefully(&mut self) {
        self.status_notifier.clear_hwnd();
        self.log_notifier.clear_hwnd();
        self.menu_notifier.clear_hwnd();
        self.tray_click_notifier.clear_hwnd();
        self.control.request_stop();

        if let Some(handle) = self.worker_handle.take() {
            logger::info("ワーカースレッドの終了を待機しています...");
            if let Err(err) = handle.join() {
                logger::error(format!("ワーカースレッドの join に失敗しました: {err:?}"));
            }
        }

        if self.tray_icon.take().is_some() {
            logger::info("トレイアイコンを破棄しました");
        }
    }

    fn release_gdi_resources(&mut self) {
        if !self.font.is_null() {
            unsafe {
                DeleteObject(self.font);
            }
            self.font = std::ptr::null_mut();
        }
        if !self.bg_brush.is_null() {
            unsafe {
                DeleteObject(self.bg_brush);
            }
            self.bg_brush = std::ptr::null_mut();
        }
    }
}

thread_local! {
    static UI_STATE: RefCell<Option<AppUiState>> = const { RefCell::new(None) };
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn build_tray_icon_image() -> Result<Icon> {
    let rgba = icon_data::build_icon_rgba();
    Icon::from_rgba(rgba, icon_data::ICON_SIZE, icon_data::ICON_SIZE)
        .context("トレイアイコンの生成に失敗しました")
}

/// 初期非表示のログウィンドウ（兼 `WM_QUERYENDSESSION` / `WM_ENDSESSION` 受信ウィンドウ）と
/// 内部の読み取り専用 EDIT コントロールを作成する。
fn create_log_window() -> Result<(HWND, HWND, HFONT, HBRUSH)> {
    let class_name = to_wide_null(WINDOW_CLASS_NAME);
    let window_name = to_wide_null("c7z - ログ");

    let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
    // build.rs で埋め込んだリソース ID = 1 のアイコンをウィンドウアイコンにも適用する
    let app_icon = unsafe { LoadIconW(hinstance, std::ptr::without_provenance(1)) };

    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: app_icon,
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
    };

    let atom = unsafe { RegisterClassW(&wc) };
    if atom == 0 {
        bail!(
            "RegisterClassW に失敗しました: {}",
            std::io::Error::last_os_error()
        );
    }

    // WS_VISIBLE を付けずに作成することで、起動時はウィンドウを閉じた状態で常駐する
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            window_name.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            780,
            480,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null(),
        )
    };

    if hwnd.is_null() {
        bail!(
            "CreateWindowExW に失敗しました: {}",
            std::io::Error::last_os_error()
        );
    }

    let mut rect: RECT = unsafe { std::mem::zeroed() };
    unsafe {
        GetClientRect(hwnd, &mut rect);
    }
    let width = (rect.right - rect.left).max(0);
    let height = (rect.bottom - rect.top).max(0);

    let edit_class = to_wide_null("EDIT");
    let empty_text = to_wide_null("");
    let edit_style = WS_CHILD
        | WS_VISIBLE
        | WS_VSCROLL
        | WS_HSCROLL
        | (ES_MULTILINE as u32)
        | (ES_READONLY as u32)
        | (ES_AUTOVSCROLL as u32)
        | (ES_AUTOHSCROLL as u32);

    let edit_hwnd = unsafe {
        CreateWindowExW(
            0,
            edit_class.as_ptr(),
            empty_text.as_ptr(),
            edit_style,
            0,
            0,
            width,
            height,
            hwnd,
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null(),
        )
    };

    if edit_hwnd.is_null() {
        unsafe {
            DestroyWindow(hwnd);
        }
        bail!(
            "ログ用 EDIT コントロールの作成に失敗しました: {}",
            std::io::Error::last_os_error()
        );
    }

    let font_face = to_wide_null("Consolas");
    let font = unsafe {
        CreateFontW(
            -14,
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            u32::from(DEFAULT_CHARSET),
            u32::from(OUT_DEFAULT_PRECIS),
            u32::from(CLIP_DEFAULT_PRECIS),
            u32::from(CLEARTYPE_QUALITY),
            (FIXED_PITCH | FF_MODERN) as u32,
            font_face.as_ptr(),
        )
    };
    let bg_brush = unsafe { CreateSolidBrush(LOG_BG_COLOR) };

    unsafe {
        // EDIT コントロールの文字数上限を最大化する
        SendMessageW(edit_hwnd, EM_SETLIMITTEXT, 0, 0);
        if !font.is_null() {
            SendMessageW(edit_hwnd, WM_SETFONT, font as WPARAM, 1);
        }
    }

    Ok((hwnd, edit_hwnd, font, bg_brush))
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SIZE => {
            let width = (lparam & 0xFFFF) as i32;
            let height = ((lparam >> 16) & 0xFFFF) as i32;
            UI_STATE.with(|cell| {
                if let Some(state) = cell.borrow().as_ref()
                    && !state.edit_hwnd.is_null()
                {
                    unsafe {
                        MoveWindow(state.edit_hwnd, 0, 0, width, height, 1);
                    }
                }
            });
            0
        }
        WM_CTLCOLORSTATIC => {
            let hdc = wparam as HDC;
            let mut result: Option<LRESULT> = None;
            UI_STATE.with(|cell| {
                if let Some(state) = cell.borrow().as_ref()
                    && !state.bg_brush.is_null()
                {
                    unsafe {
                        SetTextColor(hdc, LOG_FG_COLOR);
                        SetBkColor(hdc, LOG_BG_COLOR);
                    }
                    result = Some(state.bg_brush as LRESULT);
                }
            });
            result.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) })
        }
        WM_APP_STATUS_UPDATE => {
            UI_STATE.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    state.refresh_ui();
                }
            });
            0
        }
        WM_APP_LOG_UPDATE => {
            UI_STATE.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    state.flush_logs_to_edit();
                }
            });
            0
        }
        WM_APP_TRAY_CLICK => {
            let visible = unsafe { IsWindowVisible(hwnd) != 0 };
            if visible {
                unsafe {
                    ShowWindow(hwnd, SW_HIDE);
                }
            } else {
                UI_STATE.with(|cell| {
                    if let Some(state) = cell.borrow().as_ref() {
                        state.flush_logs_to_edit();
                        state.scroll_log_to_bottom();
                    }
                });
                unsafe {
                    ShowWindow(hwnd, SW_SHOW);
                    SetForegroundWindow(hwnd);
                }
            }
            0
        }
        WM_APP_MENU_EVENT => {
            let mut should_exit = false;
            UI_STATE.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let Some(state) = borrow.as_mut() else {
                    return;
                };
                let events: Vec<MenuId> = {
                    let mut q = state.menu_queue.lock().unwrap_or_else(|e| e.into_inner());
                    q.drain(..).collect()
                };
                for id in events {
                    if id == state.pause_resume_id {
                        state.control.toggle_pause();
                        state.refresh_ui();
                    } else if id == state.rescan_id {
                        state.control.request_rescan();
                        state.refresh_ui();
                    } else if id == state.export_efu_id {
                        state.control.request_efu_export();
                        state.refresh_ui();
                    } else if id == state.exit_id {
                        state.shutdown_gracefully();
                        should_exit = true;
                        break;
                    }
                }
            });
            if should_exit {
                unsafe {
                    DestroyWindow(hwnd);
                }
            }
            0
        }
        WM_QUERYENDSESSION => {
            logger::info("WM_QUERYENDSESSION を受信しました。安全終了を開始します");
            UI_STATE.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    state.control.request_stop();
                }
            });
            1
        }
        WM_ENDSESSION => {
            if wparam != 0 {
                logger::info("WM_ENDSESSION を受信しました。ワーカー完了を待機して終了します");
                UI_STATE.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        state.shutdown_gracefully();
                    }
                });
                unsafe {
                    PostQuitMessage(0);
                }
            }
            0
        }
        WM_CLOSE => {
            // ウィンドウの「×」ボタンではアプリを終了せず非表示に戻して常駐を継続する
            unsafe {
                ShowWindow(hwnd, SW_HIDE);
            }
            0
        }
        WM_DESTROY => {
            UI_STATE.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    state.release_gdi_resources();
                }
            });
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// タスクトレイアイコン・ログウィンドウ・Win32 メッセージループをメインスレッドで実行する。
pub fn run_tray_loop(
    control: Arc<WorkerControl>,
    status_notifier: Arc<UiNotifier>,
    worker_handle: JoinHandle<()>,
) -> Result<()> {
    let (hwnd, edit_hwnd, font, bg_brush) = create_log_window()?;
    status_notifier.set_hwnd(hwnd);

    let log_notifier = Arc::new(UiNotifier::new(WM_APP_LOG_UPDATE));
    log_notifier.set_hwnd(hwnd);

    let menu_queue: Arc<Mutex<VecDeque<MenuId>>> = Arc::new(Mutex::new(VecDeque::new()));
    let menu_notifier = Arc::new(UiNotifier::new(WM_APP_MENU_EVENT));
    menu_notifier.set_hwnd(hwnd);

    let queue_cb = Arc::clone(&menu_queue);
    let menu_notifier_cb = Arc::clone(&menu_notifier);
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        if let Ok(mut q) = queue_cb.lock() {
            q.push_back(event.id);
        }
        menu_notifier_cb.notify();
    }));

    let tray_click_notifier = Arc::new(UiNotifier::new(WM_APP_TRAY_CLICK));
    tray_click_notifier.set_hwnd(hwnd);
    let tray_click_cb = Arc::clone(&tray_click_notifier);
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            tray_click_cb.notify();
        }
    }));

    let tray_menu = Menu::new();
    let status_item = MenuItem::new("状態: 起動中...", false, None);
    let pause_resume_item = MenuItem::new("一時停止", true, None);
    let rescan_item = MenuItem::new("再スキャン", true, None);
    let export_efu_item = MenuItem::new("EFU を今すぐ出力", true, None);
    let exit_item = MenuItem::new("終了", true, None);

    let pause_resume_id = pause_resume_item.id().clone();
    let rescan_id = rescan_item.id().clone();
    let export_efu_id = export_efu_item.id().clone();
    let exit_id = exit_item.id().clone();

    tray_menu
        .append_items(&[
            &status_item,
            &PredefinedMenuItem::separator(),
            &pause_resume_item,
            &rescan_item,
            &export_efu_item,
            &PredefinedMenuItem::separator(),
            &exit_item,
        ])
        .context("トレイメニュー項目の構築に失敗しました")?;

    let icon = build_tray_icon_image()?;
    let tray_icon = TrayIconBuilder::new()
        .with_menu(Box::new(tray_menu))
        .with_tooltip("c7z: 起動中...")
        .with_icon(icon)
        .build()
        .context("タスクトレイアイコンの作成に失敗しました")?;

    let ui_state = AppUiState {
        edit_hwnd,
        font,
        bg_brush,
        control,
        status_notifier,
        log_notifier: Arc::clone(&log_notifier),
        menu_notifier,
        tray_click_notifier,
        menu_queue,
        worker_handle: Some(worker_handle),
        tray_icon: Some(tray_icon),
        status_item,
        pause_resume_item,
        pause_resume_id,
        rescan_id,
        export_efu_id,
        exit_id,
    };
    ui_state.refresh_ui();

    UI_STATE.with(|cell| {
        *cell.borrow_mut() = Some(ui_state);
    });

    // 起動直後から記録済みのログを含めて UI 通知を有効化する
    logger::set_notifier(log_notifier);

    // メッセージループ開始
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // ループ終了後の念のための後始末
    UI_STATE.with(|cell| {
        if let Some(mut state) = cell.borrow_mut().take() {
            state.shutdown_gracefully();
            state.release_gdi_resources();
        }
    });

    Ok(())
}
