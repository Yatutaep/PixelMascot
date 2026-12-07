//! Нативный Win32-оверлей маскота (UpdateLayeredWindow, трей, хоткеи, Drag&Drop, посадка на окна).

use crate::archive_watcher::{check_archive_encryption, is_archive_ext, ArchiveWatcher};
use crate::assets::{icon_ico_bytes, AssetBank, SkinId, NUM_FRAMES};
use crate::bubble::SpeechBubble;
use crate::cleaner::{is_drive_root, start_background_scan};
use crate::config::{data_root, save_settings, Position};
use crate::hotkeys::{HotkeyAction, HotkeyManager};
use crate::hub::ensure_hub_started;
use crate::scenarios::{open_shell_command, run_step};
use crate::shared::{HubCommand, SharedState, WM_CMD_FROM_HUB, WM_SYNC_SETTINGS};
use crate::state_machine::{MascotState, StateMachine};
use crate::stomach::format_size;
use crate::system_monitor::SystemMonitor;
use crate::window_tracker::{WindowInfo, WindowTracker};
use rand::Rng;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW,
    MonitorFromPoint, ReleaseDC, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, Shell_NotifyIconW, HDROP, NIF_ICON, NIF_MESSAGE,
    NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, TrackPopupMenu, TranslateMessage, UpdateLayeredWindow, CS_DBLCLKS, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, HICON, HMENU, HWND_NOTOPMOST, HWND_TOPMOST, IDC_HAND,
    LR_DEFAULTCOLOR, MB_ICONASTERISK, MF_CHECKED, MF_DISABLED, MF_GRAYED, MF_POPUP, MF_SEPARATOR,
    MF_STRING, MSG, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE,
    SW_SHOWNOACTIVATE, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, ULW_ALPHA, WM_APP,
    WM_COMMAND, WM_DESTROY, WM_DROPFILES, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

const TRAY_ICON_ID: u32 = 1;
const WM_TRAYICON: u32 = WM_APP + 10;

// Идентификаторы Win32-таймеров
const TIMER_ANIM: usize = 1;
const TIMER_BEHAVIOR: usize = 2;
const TIMER_SYS_POLL: usize = 3;
const TIMER_ARCHIVE_POLL: usize = 4;
const TIMER_BREAK_COUNTDOWN: usize = 5;
const TIMER_SCENARIO_STEP: usize = 6;

// Идентификаторы команд контекстного меню
const CMD_OPEN_HUB: u32 = 1001;
const CMD_OPEN_STOMACH: u32 = 1002;
const CMD_TOGGLE_VISIBILITY: u32 = 1003;
const CMD_TOGGLE_DOCK_ACTIVE: u32 = 1004;
const CMD_LEAVE_WINDOW: u32 = 1005;
const CMD_EXIT: u32 = 1006;
const CMD_OPEN_CLEANER: u32 = 1007;
const CMD_SCAN_CURRENT_DIR: u32 = 1008;

const CMD_SKIN_BASE: u32 = 1010; // +0..3
const CMD_STATE_BASE: u32 = 1020; // +0..12
const CMD_STATE_AUTO: u32 = 1039;

const CMD_TIMER_5: u32 = 1040;
const CMD_TIMER_15: u32 = 1041;
const CMD_TIMER_25: u32 = 1042;
const CMD_TIMER_CANCEL: u32 = 1043;

const CMD_NOTE_FOCUS: u32 = 1050;
const CMD_NOTE_BREAK: u32 = 1051;
const CMD_NOTE_COMMIT: u32 = 1052;
const CMD_NOTE_CLEAR: u32 = 1053;
const CMD_NOTE_EDIT_HUB: u32 = 1054;

const CMD_TOOL_CALC: u32 = 1060;
const CMD_TOOL_NOTEPAD: u32 = 1061;
const CMD_TOOL_TASKMGR: u32 = 1062;
const CMD_TOOL_TRASH: u32 = 1063;

const CMD_DROP_EAT: u32 = 1070;
const CMD_DROP_LAUNCH: u32 = 1071;
const CMD_DROP_TRASH: u32 = 1072;

const CMD_SCENARIO_BASE: u32 = 2000;
const CMD_WINDOW_BASE: u32 = 3000;

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn enable_dark_menus() {
    unsafe {
        if let Ok(ux) = LoadLibraryW(w!("uxtheme.dll")) {
            if let Some(f) = GetProcAddress(ux, windows::core::PCSTR(135 as *const u8)) {
                let set_mode: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
                set_mode(2); // ForceDark / AllowDark
            }
            if let Some(f) = GetProcAddress(ux, windows::core::PCSTR(136 as *const u8)) {
                let flush: extern "system" fn() = std::mem::transmute(f);
                flush();
            }
        }
    }
}

fn create_hicon_from_ico(ico: &[u8]) -> HICON {
    if ico.len() < 22 || &ico[0..4] != &[0, 0, 1, 0] {
        return HICON::default();
    }
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let mut best_off = 0usize;
    let mut best_len = 0usize;
    let mut best_score = i32::MAX;
    let mut best_dim = 32i32;

    for i in 0..count {
        let entry_off = 6 + i * 16;
        if entry_off + 16 > ico.len() {
            break;
        }
        let w = if ico[entry_off] == 0 { 256 } else { ico[entry_off] as i32 };
        let bytes_len = u32::from_le_bytes([
            ico[entry_off + 8],
            ico[entry_off + 9],
            ico[entry_off + 10],
            ico[entry_off + 11],
        ]) as usize;
        let data_off = u32::from_le_bytes([
            ico[entry_off + 12],
            ico[entry_off + 13],
            ico[entry_off + 14],
            ico[entry_off + 15],
        ]) as usize;
        if data_off + bytes_len <= ico.len() && bytes_len > 0 {
            let score = (w - 32).abs();
            if score < best_score {
                best_score = score;
                best_off = data_off;
                best_len = bytes_len;
                best_dim = w.clamp(16, 64);
            }
        }
    }

    if best_len > 0 {
        unsafe {
            if let Ok(icon) = CreateIconFromResourceEx(
                &ico[best_off..best_off + best_len],
                true,
                0x0003_0000,
                best_dim,
                best_dim,
                LR_DEFAULTCOLOR,
            ) {
                return icon;
            }
        }
    }
    HICON::default()
}

fn work_area_for_point(x: i32, y: i32) -> RECT {
    unsafe {
        let mon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            return mi.rcWork;
        }
        RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN),
            bottom: GetSystemMetrics(SM_CYSCREEN),
        }
    }
}

fn virtual_screen_bounds() -> RECT {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if vw > 0 && vh > 0 {
            RECT {
                left: vx,
                top: vy,
                right: vx + vw,
                bottom: vy + vh,
            }
        } else {
            RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXSCREEN),
                bottom: GetSystemMetrics(SM_CYSCREEN),
            }
        }
    }
}

fn truncate_title(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        format!("{}...", s.chars().take(max_chars.saturating_sub(3)).collect::<String>())
    }
}

struct DibSurface {
    mem_dc: HDC,
    bmp: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl DibSurface {
    fn new() -> Self {
        unsafe {
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(screen_dc);
            ReleaseDC(None, screen_dc);
            Self {
                mem_dc,
                bmp: HBITMAP::default(),
                old_obj: HGDIOBJ::default(),
                bits: std::ptr::null_mut(),
                width: 0,
                height: 0,
            }
        }
    }

    fn ensure_size(&mut self, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        if self.width == w && self.height == h && !self.bits.is_null() {
            return true;
        }
        unsafe {
            if !self.old_obj.0.is_null() {
                SelectObject(self.mem_dc, self.old_obj);
                self.old_obj = HGDIOBJ::default();
            }
            if !self.bmp.0.is_null() {
                let _ = DeleteObject(self.bmp);
                self.bmp = HBITMAP::default();
                self.bits = std::ptr::null_mut();
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut ptr: *mut c_void = std::ptr::null_mut();
            if let Ok(bmp) = CreateDIBSection(self.mem_dc, &bmi, DIB_RGB_COLORS, &mut ptr, None, 0)
            {
                self.old_obj = SelectObject(self.mem_dc, bmp);
                self.bmp = bmp;
                self.bits = ptr as *mut u8;
                self.width = w;
                self.height = h;
                return !self.bits.is_null();
            }
        }
        false
    }
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        unsafe {
            if !self.old_obj.0.is_null() {
                SelectObject(self.mem_dc, self.old_obj);
            }
            if !self.bmp.0.is_null() {
                let _ = DeleteObject(self.bmp);
            }
            if !self.mem_dc.0.is_null() {
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

pub struct OverlayApp {
    hwnd: HWND,
    shared: Arc<Mutex<SharedState>>,
    assets: AssetBank,
    state_machine: StateMachine,
    hotkeys: HotkeyManager,
    win_tracker: WindowTracker,
    sys_monitor: SystemMonitor,
    archive_watcher: ArchiveWatcher,
    bubble: SpeechBubble,
    surface: DibSurface,
    tray_icon: HICON,
    wm_taskbar_created: u32,

    // Положение, анимация, прозрачность
    pos_x: i32,
    pos_y: i32,
    frame_idx: usize,
    flipped: bool,
    visible: bool,
    opacity_mult: f32,
    fade_target: Option<f32>,
    hide_after_fade: bool,

    // Мышь, перетаскивание, поглаживание
    dragging: bool,
    drag_moved: bool,
    drag_start_cursor: POINT,
    drag_start_pos: (i32, i32),
    hover_tracking: bool,
    last_hover_pt: Option<POINT>,
    pet_distance: f32,
    pet_window_start: Instant,
    last_pet_at: Instant,
    last_interaction: Instant,

    // Автономная ходьба
    walk_vx: i32,
    walk_until: Option<Instant>,
    next_walk_at: Instant,

    // Посадка на окна и тряска
    dock_x_offset: f32, // доля ширины окна (0.1..0.9)
    last_dock_hwnd: isize,
    win_move_hist: VecDeque<(Instant, i32, i32)>,
    last_shake_at: Instant,

    // Контекстные реакции
    last_context_key: String,
    last_context_at: Instant,
    last_reminder_at: Instant,
    last_stats_push: Instant,

    // Перерыв и отложенные сценарии/дропы
    break_ends_at: Option<Instant>,
    pending_steps: VecDeque<String>,
    pending_step_total: usize,
    pending_drop_paths: Vec<String>,
    menu_windows: Vec<WindowInfo>,
}

impl OverlayApp {
    fn new(hwnd: HWND, hinstance: HINSTANCE, shared: Arc<Mutex<SharedState>>) -> Self {
        let mut rng = rand::thread_rng();
        let (start_x, start_y, poll_ms, rustarch_path, arch_en, random_on_open, sticky, is_light) = {
            let mut st = shared.lock().unwrap();
            st.main_hwnd = hwnd.0 as isize;
            if st.settings.random_skin_on_open {
                let picked = SkinId::ALL[rng.gen_range(0..SkinId::ALL.len())];
                st.settings.skin = picked.key().to_string();
                save_settings(&st.settings);
                st.push_log(&format!("Выпал стартовый скин (25%): {}", picked.display_name()));
            }
            (
                st.settings.position.x,
                st.settings.position.y,
                st.settings.resource_poll_ms,
                st.settings.rustarch_path.clone(),
                st.settings.archive_watch_enabled,
                st.settings.random_skin_on_open,
                st.settings.sticky_note.clone(),
                st.settings.theme == "light",
            )
        };
        let _ = random_on_open;

        let assets = AssetBank::load_embedded();
        let mut sm = StateMachine::new();
        sm.trigger_transient(MascotState::Portal, 950);

        let tray_icon = create_hicon_from_ico(icon_ico_bytes());
        let wm_taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };

        let mut app = Self {
            hwnd,
            shared,
            assets,
            state_machine: sm,
            hotkeys: HotkeyManager::new(),
            win_tracker: WindowTracker::new(),
            sys_monitor: SystemMonitor::new(),
            archive_watcher: ArchiveWatcher::new(rustarch_path, arch_en),
            bubble: SpeechBubble::create(hinstance),
            surface: DibSurface::new(),
            tray_icon,
            wm_taskbar_created,
            pos_x: start_x,
            pos_y: start_y,
            frame_idx: 0,
            flipped: false,
            visible: true,
            opacity_mult: 0.05,
            fade_target: Some(1.0),
            hide_after_fade: false,
            dragging: false,
            drag_moved: false,
            drag_start_cursor: POINT::default(),
            drag_start_pos: (start_x, start_y),
            hover_tracking: false,
            last_hover_pt: None,
            pet_distance: 0.0,
            pet_window_start: Instant::now(),
            last_pet_at: Instant::now() - Duration::from_secs(10),
            last_interaction: Instant::now(),
            walk_vx: 3,
            walk_until: None,
            next_walk_at: Instant::now() + Duration::from_secs(6),
            dock_x_offset: 0.72,
            last_dock_hwnd: 0,
            win_move_hist: VecDeque::with_capacity(24),
            last_shake_at: Instant::now() - Duration::from_secs(10),
            last_context_key: String::new(),
            last_context_at: Instant::now() - Duration::from_secs(20),
            last_reminder_at: Instant::now(),
            last_stats_push: Instant::now(),
            break_ends_at: None,
            pending_steps: VecDeque::new(),
            pending_step_total: 0,
            pending_drop_paths: Vec::new(),
            menu_windows: Vec::new(),
        };

        app.bubble.light_theme = is_light;
        app.clamp_position();
        app.add_tray_icon();
        app.sync_hotkeys();
        app.apply_topmost();
        app.render_frame();
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            DragAcceptFiles(hwnd, true);
        }
        if !sticky.trim().is_empty() {
            let (ax, ay) = app.bubble_anchor();
            app.bubble.set_sticky_note(&sticky, ax, ay);
        } else {
            let (ax, ay) = app.bubble_anchor();
            app.bubble.show_message("Привет! Я тут ✨", ax, ay, 2400);
        }
        app.arm_timers(poll_ms);
        app
    }

    fn current_scale(&self) -> f32 {
        self.shared.lock().unwrap().settings.scale.clamp(0.35, 1.80)
    }

    fn clamp_position(&mut self) {
        let scale = self.current_scale();
        let (fw, fh) = AssetBank::frame_size(scale);
        let bounds = virtual_screen_bounds();
        let head = AssetBank::head_pad(scale);
        let min_x = bounds.left - fw / 3;
        let max_x = (bounds.right - (fw * 2) / 3).max(min_x);
        let min_y = bounds.top - head;
        let max_y = (bounds.bottom - fh / 2).max(min_y);
        self.pos_x = self.pos_x.clamp(min_x, max_x);
        self.pos_y = self.pos_y.clamp(min_y, max_y);
    }

    fn bubble_anchor(&self) -> (i32, i32) {
        let scale = self.current_scale();
        let (fw, _) = AssetBank::frame_size(scale);
        let head = AssetBank::head_pad(scale);
        (self.pos_x + fw / 2, self.pos_y + head / 2)
    }

    fn arm_timers(&self, poll_ms: u64) {
        unsafe {
            SetTimer(self.hwnd, TIMER_ANIM, self.state_machine.current.interval_ms() as u32, None);
            SetTimer(self.hwnd, TIMER_BEHAVIOR, 45, None);
            SetTimer(self.hwnd, TIMER_SYS_POLL, poll_ms.clamp(500, 15000) as u32, None);
            SetTimer(self.hwnd, TIMER_ARCHIVE_POLL, 1200, None);
            SetTimer(self.hwnd, TIMER_BREAK_COUNTDOWN, 1000, None);
        }
    }

    fn rearm_anim_timer(&self) {
        unsafe {
            SetTimer(self.hwnd, TIMER_ANIM, self.state_machine.current.interval_ms() as u32, None);
        }
    }

    fn add_tray_icon(&self) {
        let tip_str = {
            let st = self.shared.lock().unwrap();
            let skin = SkinId::from_str(&st.settings.skin);
            format!("PixelMascot • {}", skin.display_name())
        };
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAYICON,
            hIcon: self.tray_icon,
            ..Default::default()
        };
        let wide: Vec<u16> = tip_str.encode_utf16().take(127).collect();
        for (i, &c) in wide.iter().enumerate() {
            nid.szTip[i] = c;
        }
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }

    fn update_tray_tooltip(&self) {
        let tip_str = {
            let st = self.shared.lock().unwrap();
            let skin = SkinId::from_str(&st.settings.skin);
            format!(
                "PixelMascot ({}) | CPU {:.0}% RAM {:.0}%",
                skin.display_name(),
                st.latest_stats.cpu_percent,
                st.latest_stats.ram_percent
            )
        };
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_TIP,
            ..Default::default()
        };
        let wide: Vec<u16> = tip_str.encode_utf16().take(127).collect();
        for (i, &c) in wide.iter().enumerate() {
            nid.szTip[i] = c;
        }
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn remove_tray_icon(&self) {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    fn apply_topmost(&self) {
        let on_top = self.shared.lock().unwrap().settings.always_on_top;
        let insert_after = if on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                insert_after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    fn sync_hotkeys(&mut self) {
        let bindings = {
            let st = self.shared.lock().unwrap();
            let mut list = vec![
                (st.settings.hotkey.clone(), HotkeyAction::ToggleMascot),
                (st.settings.hotkey_sit_active.clone(), HotkeyAction::ToggleSitActive),
                (st.settings.hotkey_hub.clone(), HotkeyAction::OpenHub),
            ];
            for (idx, sc) in st.settings.scenarios.iter().enumerate() {
                if !sc.hotkey.trim().is_empty() {
                    list.push((sc.hotkey.clone(), HotkeyAction::RunScenario(idx)));
                }
            }
            list
        };
        self.hotkeys.sync_bindings(self.hwnd, bindings);
    }

    fn render_frame(&mut self) {
        let (skin, scale, base_opacity) = {
            let st = self.shared.lock().unwrap();
            (
                SkinId::from_str(&st.settings.skin),
                st.settings.scale.clamp(0.35, 1.80),
                st.settings.opacity.clamp(0.25, 1.0),
            )
        };
        let state = self.state_machine.current;
        let Some(frame) = self
            .assets
            .get_scaled_frame(skin, state, self.frame_idx, scale, self.flipped)
        else {
            return;
        };

        if !self.surface.ensure_size(frame.width, frame.height) {
            return;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(
                frame.bgra.as_ptr(),
                self.surface.bits,
                frame.bgra.len(),
            );
            let pt_dst = POINT {
                x: self.pos_x,
                y: self.pos_y,
            };
            let pt_src = POINT { x: 0, y: 0 };
            let sz = SIZE {
                cx: frame.width,
                cy: frame.height,
            };
            let alpha = ((base_opacity * self.opacity_mult).clamp(0.0, 1.0) * 255.0).round() as u8;
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let screen_dc = GetDC(None);
            let _ = UpdateLayeredWindow(
                self.hwnd,
                screen_dc,
                Some(&pt_dst),
                Some(&sz),
                self.surface.mem_dc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            ReleaseDC(None, screen_dc);
        }
        let (ax, ay) = self.bubble_anchor();
        self.bubble.reposition(ax, ay);
    }

    fn set_visibility(&mut self, show: bool) {
        if show && !self.visible {
            let rolled_name = {
                let mut st = self.shared.lock().unwrap();
                if st.settings.random_skin_on_open {
                    let mut rng = rand::thread_rng();
                    let picked = SkinId::ALL[rng.gen_range(0..SkinId::ALL.len())];
                    st.settings.skin = picked.key().to_string();
                    save_settings(&st.settings);
                    st.push_log(&format!(
                        "Выпал скин при открытии (25%): {}",
                        picked.display_name()
                    ));
                    st.request_hub_repaint();
                    Some(picked.display_name())
                } else {
                    None
                }
            };
            self.visible = true;
            self.hide_after_fade = false;
            self.opacity_mult = 0.05;
            self.fade_target = Some(1.0);
            self.state_machine.set_sleeping(false);
            self.state_machine.trigger_transient(MascotState::Portal, 950);
            self.rearm_anim_timer();
            self.render_frame();
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            let (ax, ay) = self.bubble_anchor();
            if let Some(name) = rolled_name {
                self.bubble.show_message(&format!("Скин: {}! ✨", name), ax, ay, 2400);
            } else {
                self.bubble.show_message("Вернулся! ✨", ax, ay, 1800);
            }
            self.update_tray_tooltip();
        } else if !show && self.visible {
            self.state_machine.trigger_transient(MascotState::Portal, 450);
            self.rearm_anim_timer();
            self.fade_target = Some(0.0);
            self.hide_after_fade = true;
            self.bubble.hide();
        }
    }

    fn toggle_visibility(&mut self) {
        if self.visible && !self.hide_after_fade {
            self.set_visibility(false);
        } else {
            self.set_visibility(true);
        }
    }

    fn say(&mut self, text: &str, duration_ms: u64) {
        if self.visible {
            let (ax, ay) = self.bubble_anchor();
            self.bubble.show_message(text, ax, ay, duration_ms);
        }
    }

    fn is_docked(&self) -> bool {
        let st = self.shared.lock().unwrap();
        st.pinned_hwnd.is_some() || st.settings.dock_to_active_window
    }

    fn sit_y_for_window(&self, win: &WindowInfo) -> i32 {
        let scale = self.current_scale();
        let baseline = AssetBank::baseline_offset(scale);
        let head = AssetBank::head_pad(scale);
        let cx = (win.left + win.right) / 2;
        let work = work_area_for_point(cx, win.top);
        let min_y = work.top - head + 2;
        let target_y = win.top - baseline;
        if win.top <= work.top + 12 {
            min_y
        } else {
            target_y.max(min_y)
        }
    }

    fn seat_on_window(&mut self, hwnd_val: isize, title: String) {
        {
            let mut st = self.shared.lock().unwrap();
            st.pinned_hwnd = Some(hwnd_val);
            st.pinned_title = title.clone();
            st.push_log(&format!("Сел на окно: {}", truncate_title(&title, 48)));
            st.request_hub_repaint();
        }
        self.last_dock_hwnd = hwnd_val;
        self.win_move_hist.clear();
        self.state_machine.set_walking(false);
        self.state_machine.set_sitting(true);
        self.rearm_anim_timer();
        if let Some(win) = self.win_tracker.get_window_by_hwnd(hwnd_val) {
            self.snap_onto_window(&win);
        }
        self.say(&format!("Сижу на: {}", truncate_title(&title, 28)), 2200);
    }

    fn enable_active_dock(&mut self) {
        {
            let mut st = self.shared.lock().unwrap();
            st.pinned_hwnd = None;
            st.pinned_title.clear();
            st.settings.dock_to_active_window = true;
            save_settings(&st.settings);
            st.push_log("Включена авто-посадка на активное окно");
            st.request_hub_repaint();
        }
        self.win_move_hist.clear();
        self.state_machine.set_walking(false);
        self.state_machine.set_sitting(true);
        self.rearm_anim_timer();
        self.say("Авто-посадка на активное окно!", 2000);
    }

    fn leave_window(&mut self, note: Option<&str>) {
        let was_docked = {
            let mut st = self.shared.lock().unwrap();
            let had = st.pinned_hwnd.is_some() || st.settings.dock_to_active_window;
            st.pinned_hwnd = None;
            st.pinned_title.clear();
            st.settings.dock_to_active_window = false;
            save_settings(&st.settings);
            if let Some(msg) = note {
                st.push_log(msg);
            } else if had {
                st.push_log("Слез с окна в свободный режим");
            }
            st.request_hub_repaint();
            had
        };
        self.last_dock_hwnd = 0;
        self.win_move_hist.clear();
        self.state_machine.set_sitting(false);
        self.rearm_anim_timer();
        if was_docked {
            self.say(note.unwrap_or("Свободный режим!"), 1800);
        }
    }

    fn toggle_active_dock(&mut self) {
        if self.is_docked() {
            self.leave_window(Some("Отцепился от окна (хоткей)"));
        } else {
            self.enable_active_dock();
        }
    }

    fn snap_onto_window(&mut self, win: &WindowInfo) {
        let scale = self.current_scale();
        let (fw, _) = AssetBank::frame_size(scale);
        let avail_w = (win.width() - fw).max(1);
        let target_x = win.left + ((avail_w as f32 * self.dock_x_offset).round() as i32);
        let target_y = self.sit_y_for_window(win);
        if (self.pos_x - target_x).abs() > 1 || (self.pos_y - target_y).abs() > 1 {
            self.pos_x = target_x;
            self.pos_y = target_y;
            self.clamp_position();
            self.render_frame();
        }
    }

    fn select_skin(&mut self, skin: SkinId) {
        {
            let mut st = self.shared.lock().unwrap();
            st.settings.skin = skin.key().to_string();
            save_settings(&st.settings);
            st.push_log(&format!("Выбран скин: {}", skin.display_name()));
            st.request_hub_repaint();
        }
        self.state_machine.trigger_transient(MascotState::Happy, 1200);
        self.rearm_anim_timer();
        self.render_frame();
        self.update_tray_tooltip();
        self.say(&format!("Скин: {} ✨", skin.display_name()), 1800);
    }

    fn run_scenario(&mut self, idx: usize) {
        let scenario = {
            let st = self.shared.lock().unwrap();
            st.settings.scenarios.get(idx).cloned()
        };
        let Some(sc) = scenario else {
            return;
        };
        let steps = sc.normalized_steps();
        if steps.is_empty() {
            self.say("У сценария пока нет шагов", 2000);
            return;
        }
        self.pending_steps.clear();
        for s in steps {
            self.pending_steps.push_back(s.value);
        }
        self.pending_step_total = self.pending_steps.len();
        {
            let mut st = self.shared.lock().unwrap();
            st.push_log(&format!(
                "Запуск сценария «{}» ({} шагов по порядку)",
                sc.name, self.pending_step_total
            ));
        }
        self.state_machine.trigger_transient(MascotState::Action, 1600);
        self.rearm_anim_timer();
        self.say(&format!("Запускаю «{}»...", truncate_title(&sc.name, 22)), 2000);
        self.execute_next_scenario_step();
    }

    fn execute_next_scenario_step(&mut self) {
        let Some(target) = self.pending_steps.pop_front() else {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_SCENARIO_STEP);
            }
            return;
        };
        let step_num = self.pending_step_total.saturating_sub(self.pending_steps.len());
        let res = run_step(&target);
        {
            let mut st = self.shared.lock().unwrap();
            match res {
                Ok(msg) => st.push_log(&format!("[{}/{}] {}", step_num, self.pending_step_total, msg)),
                Err(err) => st.push_log(&format!("[{}/{}] Ошибка: {}", step_num, self.pending_step_total, err)),
            }
        }
        if !self.pending_steps.is_empty() {
            unsafe {
                SetTimer(self.hwnd, TIMER_SCENARIO_STEP, 250, None);
            }
        } else {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_SCENARIO_STEP);
            }
        }
    }

    fn feed_files(&mut self, paths: Vec<String>) {
        if paths.is_empty() {
            return;
        }
        let skin_key = self.shared.lock().unwrap().settings.skin.clone();
        let mut ok_count = 0usize;
        let mut last_name = String::new();
        {
            let mut st = self.shared.lock().unwrap();
            for p in &paths {
                match st.stomach.eat_path(p, &skin_key) {
                    Ok(item) => {
                        ok_count += 1;
                        last_name = item.name.clone();
                        st.push_log(&format!(
                            "Съел в желудок: {} ({})",
                            item.name,
                            format_size(item.size_bytes)
                        ));
                    }
                    Err(e) => {
                        st.push_log(&format!("Не смог съесть {}: {}", p, e));
                    }
                }
            }
            st.request_hub_repaint();
        }
        if ok_count > 0 {
            self.state_machine.trigger_transient(MascotState::Eat, 2100);
            self.rearm_anim_timer();
            let msg = if ok_count == 1 {
                format!("Ням! Съел «{}» 🍖", truncate_title(&last_name, 22))
            } else {
                format!("Ням! Съел {} файлов 🍖", ok_count)
            };
            self.say(&msg, 2400);
        }
    }

    fn start_folder_or_disk_scan(&mut self, target: PathBuf, open_hub_tab: bool) {
        let cancel_arc = {
            let st = self.shared.lock().unwrap();
            Arc::clone(&st.scan_cancel)
        };
        let is_disk = is_drive_root(&target);
        let short_name = target
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| target.to_str().unwrap_or("диск"))
            .to_string();

        self.state_machine.trigger_transient(MascotState::Curious, 2800);
        self.rearm_anim_timer();
        if is_disk {
            self.say(&format!("🔍 Проверяю диск {}...", truncate_title(&short_name, 16)), 2600);
        } else {
            self.say(&format!("🧹 Проверяю папку «{}»...", truncate_title(&short_name, 18)), 2600);
        }
        start_background_scan(target, Arc::clone(&self.shared), cancel_arc);
        if open_hub_tab {
            self.open_hub(4);
        }
    }

    fn handle_dropped_files(&mut self, paths: Vec<String>) {
        if paths.is_empty() {
            return;
        }
        self.last_interaction = Instant::now();
        self.state_machine.set_sleeping(false);

        let mut dirs: Vec<PathBuf> = Vec::new();
        let mut files: Vec<String> = Vec::new();
        for p in paths {
            let path = Path::new(&p);
            if path.is_dir() {
                dirs.push(path.to_path_buf());
            } else {
                files.push(p);
            }
        }

        if let Some(first_dir) = dirs.into_iter().next() {
            self.start_folder_or_disk_scan(first_dir, true);
        }
        if files.is_empty() {
            return;
        }
        let paths = files;

        // Инспекция архивов на отсутствие пароля даже при обычном перетаскивании
        let mut unenc_warning: Option<String> = None;
        for p in &paths {
            let path = Path::new(p);
            if is_archive_ext(path) && check_archive_encryption(path) == Some(false) {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("archive")
                    .to_string();
                unenc_warning = Some(name);
            }
        }
        if let Some(ref arch_name) = unenc_warning {
            let mut st = self.shared.lock().unwrap();
            st.push_log(&format!(
                "ВНИМАНИЕ: архив «{}» без пароля!",
                arch_name
            ));
        }

        let mode = self.shared.lock().unwrap().settings.drop_mode.clone();
        match mode.as_str() {
            "eat" => {
                self.feed_files(paths);
                if let Some(arch) = unenc_warning {
                    self.say(&format!("⚠ Архив «{}» без пароля!", truncate_title(&arch, 20)), 3500);
                }
            }
            "ask" => {
                self.pending_drop_paths = paths;
                self.show_drop_action_menu();
            }
            "launch" => {
                self.state_machine.trigger_transient(MascotState::Action, 1600);
                self.rearm_anim_timer();
                let mut st = self.shared.lock().unwrap();
                for p in &paths {
                    match run_step(p) {
                        Ok(msg) => st.push_log(&msg),
                        Err(e) => st.push_log(&format!("Ошибка запуска: {}", e)),
                    }
                }
                drop(st);
                self.say("Запустил! 🚀", 1800);
            }
            "trash" => {
                let mut moved = 0usize;
                for p in &paths {
                    if trash::delete(p).is_ok() {
                        moved += 1;
                    }
                }
                {
                    let mut st = self.shared.lock().unwrap();
                    st.push_log(&format!("Отправлено в корзину Windows: {} шт.", moved));
                }
                self.state_machine.trigger_transient(MascotState::Happy, 1600);
                self.rearm_anim_timer();
                self.say(&format!("В корзину: {} файл(ов) 🗑", moved), 2200);
            }
            _ => {
                // log_only
                let first_name = Path::new(&paths[0])
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("файл")
                    .to_string();
                {
                    let mut st = self.shared.lock().unwrap();
                    for p in &paths {
                        st.push_log(&format!("Получен файл: {}", p));
                    }
                }
                self.state_machine.trigger_transient(MascotState::Curious, 1800);
                self.rearm_anim_timer();
                if let Some(arch) = unenc_warning {
                    self.say(&format!("⚠ «{}» без пароля!", truncate_title(&arch, 20)), 3400);
                } else {
                    self.say(&format!("Вижу: {} 📄", truncate_title(&first_name, 22)), 2200);
                }
            }
        }
    }

    fn show_drop_action_menu(&self) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let _ = AppendMenuW(menu, MF_STRING, CMD_DROP_EAT as usize, PCWSTR(to_wide("🍖 Съесть в желудок").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, CMD_DROP_LAUNCH as usize, PCWSTR(to_wide("🚀 Открыть / Запустить").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, CMD_DROP_TRASH as usize, PCWSTR(to_wide("🗑 Отправить в корзину").as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, 0, PCWSTR(to_wide("✖ Отмена").as_ptr()));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON, pt.x, pt.y, 0, self.hwnd, None);
            let _ = PostMessageW(self.hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
        }
    }

    fn on_anim_tick(&mut self) {
        let changed = self.state_machine.evaluate();
        if changed {
            self.frame_idx = 0;
            self.rearm_anim_timer();
        } else {
            self.frame_idx = (self.frame_idx + 1) % NUM_FRAMES;
        }
        if self.visible {
            self.render_frame();
        }
    }

    fn on_behavior_tick(&mut self) {
        let now = Instant::now();

        // Плавное появление / исчезновение
        if let Some(target) = self.fade_target {
            let diff = target - self.opacity_mult;
            if diff.abs() <= 0.14 {
                self.opacity_mult = target;
                self.fade_target = None;
                if self.hide_after_fade && self.opacity_mult <= 0.01 {
                    self.visible = false;
                    self.hide_after_fade = false;
                    unsafe {
                        let _ = ShowWindow(self.hwnd, SW_HIDE);
                    }
                }
            } else {
                self.opacity_mult += diff.signum() * 0.14;
            }
            if self.visible {
                self.render_frame();
            }
        }

        // Обновление баббла
        let (ax, ay) = self.bubble_anchor();
        self.bubble.tick(ax, ay);

        if !self.visible {
            return;
        }

        let (pinned_hwnd, dock_active, walk_en, cpu_panic_flag) = {
            let st = self.shared.lock().unwrap();
            (
                st.pinned_hwnd,
                st.settings.dock_to_active_window,
                st.settings.walk_enabled,
                self.state_machine.cpu_panic,
            )
        };

        // 1) Посадка на выбранное окно или активное окно
        if !self.dragging && (pinned_hwnd.is_some() || dock_active) {
            let target_win = if let Some(ph) = pinned_hwnd {
                if WindowTracker::is_window_alive(ph) {
                    self.win_tracker.get_window_by_hwnd(ph)
                } else {
                    self.leave_window(Some("Закрепленное окно закрыто — перешел в свободный режим"));
                    None
                }
            } else {
                let w = self.win_tracker.get_active_window(false);
                w.filter(|info| {
                    info.hwnd != self.hwnd.0 as isize
                        && !info.title.contains("Уголок Пиксельного Маскота")
                })
            };

            if let Some(win) = target_win {
                self.state_machine.set_walking(false);
                self.state_machine.set_sitting(true);

                // Детектор тряски окна (Scold)
                if self.last_dock_hwnd != win.hwnd {
                    self.last_dock_hwnd = win.hwnd;
                    self.win_move_hist.clear();
                } else {
                    if let Some(&(_, lx, ly)) = self.win_move_hist.back() {
                        if lx != win.left || ly != win.top {
                            self.win_move_hist.push_back((now, win.left, win.top));
                        }
                    } else {
                        self.win_move_hist.push_back((now, win.left, win.top));
                    }
                    while let Some(&(t, _, _)) = self.win_move_hist.front() {
                        if now.duration_since(t) > Duration::from_millis(650) {
                            self.win_move_hist.pop_front();
                        } else {
                            break;
                        }
                    }
                    if self.win_move_hist.len() >= 4 && self.last_shake_at.elapsed() > Duration::from_secs(4) {
                        let mut total_dist = 0i32;
                        let mut prev: Option<(i32, i32)> = None;
                        for &(_, wx, wy) in &self.win_move_hist {
                            if let Some((px, py)) = prev {
                                total_dist += (wx - px).abs() + (wy - py).abs();
                            }
                            prev = Some((wx, wy));
                        }
                        if total_dist > 260 {
                            self.last_shake_at = now;
                            self.win_move_hist.clear();
                            self.state_machine.trigger_transient(MascotState::Scold, 2600);
                            self.rearm_anim_timer();
                            self.say("Эй, хватит трясти окно! 😠", 2400);
                        }
                    }
                }
                self.snap_onto_window(&win);
            }
        } else {
            if self.state_machine.is_sitting {
                self.state_machine.set_sitting(false);
            }
        }

        // 2) Засыпание от бездействия (90 сек без движения, не при CPU panic и не при посадке)
        let should_sleep = !self.dragging
            && !self.is_docked()
            && !cpu_panic_flag
            && self.state_machine.manual_override.is_none()
            && self.last_interaction.elapsed() > Duration::from_secs(90);

        if should_sleep && !self.state_machine.is_sleeping {
            self.state_machine.set_sleeping(true);
            self.rearm_anim_timer();
        } else if !should_sleep && self.state_machine.is_sleeping {
            self.state_machine.set_sleeping(false);
            self.rearm_anim_timer();
        }

        // 3) Автономная прогулка по экрану
        let can_walk = !self.dragging
            && !self.is_docked()
            && walk_en
            && !self.state_machine.is_sleeping
            && !cpu_panic_flag
            && self.state_machine.manual_override.is_none();

        if can_walk {
            if let Some(until) = self.walk_until {
                if now >= until {
                    self.walk_until = None;
                    self.state_machine.set_walking(false);
                    let mut rng = rand::thread_rng();
                    self.next_walk_at = now + Duration::from_secs(rng.gen_range(8..18));
                } else {
                    let scale = self.current_scale();
                    let (fw, _) = AssetBank::frame_size(scale);
                    let work = work_area_for_point(self.pos_x + fw / 2, self.pos_y);
                    self.pos_x += self.walk_vx;
                    if self.pos_x <= work.left + 8 {
                        self.pos_x = work.left + 8;
                        self.walk_vx = self.walk_vx.abs().max(2);
                    } else if self.pos_x + fw >= work.right - 8 {
                        self.pos_x = work.right - fw - 8;
                        self.walk_vx = -(self.walk_vx.abs().max(2));
                    }
                    self.flipped = self.walk_vx < 0;
                    self.render_frame();
                }
            } else if now >= self.next_walk_at {
                let mut rng = rand::thread_rng();
                self.walk_vx = if rng.gen_bool(0.5) { 3 } else { -3 };
                self.flipped = self.walk_vx < 0;
                self.walk_until = Some(now + Duration::from_millis(rng.gen_range(2200..4400)));
                self.state_machine.set_walking(true);
            }
        } else if self.walk_until.is_some() || self.state_machine.is_walking {
            self.walk_until = None;
            self.state_machine.set_walking(false);
        }

        // Периодическое обновление экрана статуса в Hub раз в ~3 сек
        if self.last_stats_push.elapsed() >= Duration::from_secs(3) {
            self.last_stats_push = now;
            let st = self.shared.lock().unwrap();
            if st.hub_visible {
                st.request_hub_repaint();
            }
        }
    }

    fn on_system_poll(&mut self) {
        let (cpu_thr, ram_thr, disk_thr, rem_en, rem_min, rem_list) = {
            let st = self.shared.lock().unwrap();
            (
                st.settings.cpu_panic_threshold,
                st.settings.ram_tired_threshold,
                st.settings.disk_tired_threshold,
                st.settings.reminder_enabled,
                st.settings.reminder_interval_min,
                st.settings.reminders.clone(),
            )
        };

        let (stats, cpu_p, ram_h, disk_t) = self.sys_monitor.poll(cpu_thr, ram_thr, disk_thr);
        let prev_panic = self.state_machine.cpu_panic;
        self.state_machine.set_system_flags(cpu_p, ram_h, disk_t);
        if !prev_panic && cpu_p {
            self.rearm_anim_timer();
            self.say(&format!("🔥 CPU {:.0}%! Горю!", stats.cpu_percent), 2800);
        }

        {
            let mut st = self.shared.lock().unwrap();
            st.latest_stats = stats;
        }
        self.update_tray_tooltip();

        // Напоминания (раз в N минут)
        if rem_en && rem_min > 0 && !rem_list.is_empty() {
            let interval = Duration::from_secs(rem_min as u64 * 60);
            if self.last_reminder_at.elapsed() >= interval {
                self.last_reminder_at = Instant::now();
                let mut rng = rand::thread_rng();
                let msg = &rem_list[rng.gen_range(0..rem_list.len())];
                self.say(&format!("💬 {}", msg), 4500);
                let mut st = self.shared.lock().unwrap();
                st.push_log(&format!("Напоминание: {}", msg));
            }
        }
    }

    fn on_archive_and_context_poll(&mut self) {
        let (arch_en, rustarch_path, ctx_en) = {
            let st = self.shared.lock().unwrap();
            (
                st.settings.archive_watch_enabled,
                st.settings.rustarch_path.clone(),
                st.settings.context_reactions_enabled,
            )
        };
        self.archive_watcher.enabled = arch_en;
        self.archive_watcher.rustarch_path = rustarch_path;

        let active_win = self.win_tracker.get_active_window(true);

        // 1) Активное окно архиватора (RustArch / WinRAR / Проводник Windows)
        if arch_en {
            if let Some((arch_name, title)) = self.archive_watcher.inspect_active_window(active_win.as_ref()) {
                let mut st = self.shared.lock().unwrap();
                st.push_log(&format!("Обнаружен архиватор {}: {}", arch_name, truncate_title(&title, 44)));
            }

            let archive_events = self.archive_watcher.poll();
            for (path_str, encrypted, source) in archive_events {
                let name = Path::new(&path_str)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&path_str)
                    .to_string();
                if !encrypted {
                    {
                        let mut st = self.shared.lock().unwrap();
                        st.push_log(&format!(
                            "⚠ Архив «{}» ({}) БЕЗ ПАРОЛЯ!",
                            name, source
                        ));
                    }
                    self.state_machine.trigger_transient(MascotState::Guard, 4200);
                    self.rearm_anim_timer();
                    self.say(
                        &format!("⚠ {} — архив «{}» без пароля!", source, truncate_title(&name, 20)),
                        4200,
                    );
                } else {
                    let mut st = self.shared.lock().unwrap();
                    st.push_log(&format!("Архив «{}» ({}) защищен паролем ✔", name, source));
                }
            }
        }

        // 2) Реакции на окна установщиков и паролей
        if ctx_en {
            if let Some(ref win) = active_win {
                if win.hwnd == self.hwnd.0 as isize || win.title.contains("Уголок Пиксельного Маскота") {
                    return;
                }
                let tl = win.title.to_lowercase();
                let key = format!("{}:{}", win.hwnd, tl);
                if key != self.last_context_key && self.last_context_at.elapsed() > Duration::from_secs(12) {
                    if ["password", "пароль", "sign in", "login", "войти", "авториз"]
                        .iter()
                        .any(|k| tl.contains(k))
                    {
                        self.last_context_key = key;
                        self.last_context_at = Instant::now();
                        self.state_machine.trigger_transient(MascotState::Guard, 3200);
                        self.rearm_anim_timer();
                        self.say("🛡 Охраняю пароль! Не подглядываю.", 2800);
                    } else if ["setup", "install", "установ", "wizard", "installer"]
                        .iter()
                        .any(|k| tl.contains(k))
                    {
                        self.last_context_key = key;
                        self.last_context_at = Instant::now();
                        self.state_machine.trigger_transient(MascotState::Curious, 3200);
                        self.rearm_anim_timer();
                        self.say("👀 Ого, что устанавливаем?", 2800);
                    }
                }
            }
        }
    }

    fn on_break_timer_tick(&mut self) {
        if let Some(ends) = self.break_ends_at {
            if Instant::now() >= ends {
                self.break_ends_at = None;
                unsafe {
                    let _ = MessageBeep(MB_ICONASTERISK);
                }
                self.state_machine.trigger_transient(MascotState::Happy, 4500);
                self.rearm_anim_timer();
                self.say("⏰ Время вышло! Пора на перерыв! 🎉", 5000);
                let mut st = self.shared.lock().unwrap();
                st.push_log("Таймер перерыва сработал!");
            }
        }
    }

    fn handle_hub_commands(&mut self) {
        let cmds: Vec<HubCommand> = {
            let mut st = self.shared.lock().unwrap();
            std::mem::take(&mut st.pending_commands)
        };
        for cmd in cmds {
            match cmd {
                HubCommand::SelectSkin(skin) => self.select_skin(skin),
                HubCommand::SeatOnWindow(hwnd, title) => self.seat_on_window(hwnd, title),
                HubCommand::EnableActiveDock => self.enable_active_dock(),
                HubCommand::LeaveWindow => self.leave_window(None),
                HubCommand::RefreshOpenWindows => {
                    let wins = self.win_tracker.list_open_windows();
                    let mut st = self.shared.lock().unwrap();
                    st.open_windows = wins;
                    st.request_hub_repaint();
                }
                HubCommand::RunScenario(idx) => self.run_scenario(idx),
                HubCommand::ToggleVisibility => self.toggle_visibility(),
                HubCommand::FeedFiles(paths) => self.feed_files(paths),
                HubCommand::SetStickyNote(note) => {
                    let (ax, ay) = self.bubble_anchor();
                    self.bubble.set_sticky_note(&note, ax, ay);
                }
                HubCommand::SayMessage(msg) => self.say(&msg, 2600),
                HubCommand::TriggerState(st, ms) => {
                    if ms == 0 {
                        self.state_machine.set_manual_override(Some(st));
                    } else {
                        self.state_machine.trigger_transient(st, ms);
                    }
                    self.rearm_anim_timer();
                    self.render_frame();
                }
                HubCommand::UpdateScaleLive(_) => {
                    self.clamp_position();
                    self.render_frame();
                }
                HubCommand::StartScan(path_str) => {
                    self.start_folder_or_disk_scan(PathBuf::from(path_str), false);
                }
                HubCommand::ScanFinished {
                    target,
                    is_disk,
                    item_count,
                    reclaimable_bytes,
                    safe_junk_bytes,
                } => {
                    let short = truncate_title(&target, 18);
                    if item_count == 0 {
                        self.state_machine.trigger_transient(MascotState::Happy, 2400);
                        self.say(&format!("✨ {} — чисто!", short), 3000);
                    } else if safe_junk_bytes > 0 {
                        self.state_machine.trigger_transient(MascotState::Happy, 2600);
                        self.say(
                            &format!(
                                "🧹 {}: мусор {} (всего {})",
                                short,
                                format_size(safe_junk_bytes),
                                format_size(reclaimable_bytes)
                            ),
                            3600,
                        );
                    } else {
                        self.state_machine.trigger_transient(MascotState::Curious, 2600);
                        self.say(
                            &format!(
                                "{} {} — можно освободить {}",
                                if is_disk { "💾" } else { "📂" },
                                short,
                                format_size(reclaimable_bytes)
                            ),
                            3400,
                        );
                    }
                    self.rearm_anim_timer();
                }
            }
        }
    }

    fn sync_from_settings(&mut self) {
        let (poll_ms, sticky, dock_active, arch_en, rustarch_path, is_light) = {
            let st = self.shared.lock().unwrap();
            (
                st.settings.resource_poll_ms,
                st.settings.sticky_note.clone(),
                st.settings.dock_to_active_window,
                st.settings.archive_watch_enabled,
                st.settings.rustarch_path.clone(),
                st.settings.theme == "light",
            )
        };
        self.archive_watcher.enabled = arch_en;
        self.archive_watcher.rustarch_path = rustarch_path;
        self.apply_topmost();
        self.sync_hotkeys();
        self.clamp_position();
        let (ax, ay) = self.bubble_anchor();
        self.bubble.set_light_theme(is_light, ax, ay);
        self.bubble.set_sticky_note(&sticky, ax, ay);
        if !dock_active && self.shared.lock().unwrap().pinned_hwnd.is_none() {
            self.state_machine.set_sitting(false);
        }
        unsafe {
            SetTimer(self.hwnd, TIMER_SYS_POLL, poll_ms.clamp(500, 15000) as u32, None);
        }
        self.render_frame();
        self.update_tray_tooltip();
    }

    fn open_hub(&mut self, tab: usize) {
        let wins = self.win_tracker.list_open_windows();
        self.shared.lock().unwrap().open_windows = wins;
        ensure_hub_started(Arc::clone(&self.shared), tab);
    }

    fn build_context_menu(&mut self) -> Option<HMENU> {
        let windows = self.win_tracker.list_open_windows();
        self.menu_windows = windows;

        let (skin_key, scenarios, pinned_hwnd, dock_active, stats) = {
            let st = self.shared.lock().unwrap();
            (
                st.settings.skin.clone(),
                st.settings.scenarios.clone(),
                st.pinned_hwnd,
                st.settings.dock_to_active_window,
                st.latest_stats,
            )
        };

        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return None;
            };

            let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_HUB as usize, PCWSTR(to_wide("✨ Открыть Уголок маскота").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_STOMACH as usize, PCWSTR(to_wide("🍖 Открыть Желудок").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_CLEANER as usize, PCWSTR(to_wide("🧹 Очистка и проверка диска").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, CMD_SCAN_CURRENT_DIR as usize, PCWSTR(to_wide("📍 Проверить папку рядом с .exe").as_ptr()));
            let vis_label = if self.visible && !self.hide_after_fade {
                "👻 Скрыть маскота"
            } else {
                "👁 Показать маскота"
            };
            let _ = AppendMenuW(menu, MF_STRING, CMD_TOGGLE_VISIBILITY as usize, PCWSTR(to_wide(vis_label).as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

            // Подменю: Посадить на окно
            if let Ok(sub_win) = CreatePopupMenu() {
                let active_flags = if dock_active { MF_STRING | MF_CHECKED } else { MF_STRING };
                let _ = AppendMenuW(sub_win, active_flags, CMD_TOGGLE_DOCK_ACTIVE as usize, PCWSTR(to_wide("⚡ На любое активное окно").as_ptr()));
                if pinned_hwnd.is_some() || dock_active {
                    let _ = AppendMenuW(sub_win, MF_STRING, CMD_LEAVE_WINDOW as usize, PCWSTR(to_wide("🚶 Слезть с окна").as_ptr()));
                }
                let _ = AppendMenuW(sub_win, MF_SEPARATOR, 0, None);
                if self.menu_windows.is_empty() {
                    let _ = AppendMenuW(sub_win, MF_STRING | MF_GRAYED | MF_DISABLED, 0, PCWSTR(to_wide("Нет открытых окон").as_ptr()));
                } else {
                    for (idx, w) in self.menu_windows.iter().take(18).enumerate() {
                        let flag = if pinned_hwnd == Some(w.hwnd) { MF_STRING | MF_CHECKED } else { MF_STRING };
                        let label = truncate_title(&w.title, 42);
                        let _ = AppendMenuW(sub_win, flag, (CMD_WINDOW_BASE + idx as u32) as usize, PCWSTR(to_wide(&label).as_ptr()));
                    }
                }
                let _ = AppendMenuW(menu, MF_POPUP, sub_win.0 as usize, PCWSTR(to_wide("🪟 Посадить на окно").as_ptr()));
            }

            // Подменю: Скины
            if let Ok(sub_skin) = CreatePopupMenu() {
                for (idx, skin) in SkinId::ALL.iter().enumerate() {
                    let flag = if skin.key() == skin_key { MF_STRING | MF_CHECKED } else { MF_STRING };
                    let _ = AppendMenuW(sub_skin, flag, (CMD_SKIN_BASE + idx as u32) as usize, PCWSTR(to_wide(skin.display_name()).as_ptr()));
                }
                let _ = AppendMenuW(menu, MF_POPUP, sub_skin.0 as usize, PCWSTR(to_wide("🎭 Скины").as_ptr()));
            }

            // Подменю: Сценарии
            if let Ok(sub_sc) = CreatePopupMenu() {
                if scenarios.is_empty() {
                    let _ = AppendMenuW(sub_sc, MF_STRING | MF_GRAYED | MF_DISABLED, 0, PCWSTR(to_wide("Нет сценариев (создай в Уголке)").as_ptr()));
                } else {
                    for (idx, sc) in scenarios.iter().enumerate() {
                        let lbl = if sc.hotkey.trim().is_empty() {
                            sc.name.clone()
                        } else {
                            format!("{} [{}]", sc.name, sc.hotkey)
                        };
                        let _ = AppendMenuW(sub_sc, MF_STRING, (CMD_SCENARIO_BASE + idx as u32) as usize, PCWSTR(to_wide(&lbl).as_ptr()));
                    }
                }
                let _ = AppendMenuW(menu, MF_POPUP, sub_sc.0 as usize, PCWSTR(to_wide("⚡ Сценарии").as_ptr()));
            }

            // Подменю: Анимации (проверка)
            if let Ok(sub_anim) = CreatePopupMenu() {
                let auto_flag = if self.state_machine.manual_override.is_none() {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                };
                let _ = AppendMenuW(sub_anim, auto_flag, CMD_STATE_AUTO as usize, PCWSTR(to_wide("🔄 Авто-режим").as_ptr()));
                let _ = AppendMenuW(sub_anim, MF_SEPARATOR, 0, None);
                for (idx, st) in MascotState::ALL.iter().enumerate() {
                    let flag = if self.state_machine.manual_override == Some(*st) {
                        MF_STRING | MF_CHECKED
                    } else {
                        MF_STRING
                    };
                    let _ = AppendMenuW(sub_anim, flag, (CMD_STATE_BASE + idx as u32) as usize, PCWSTR(to_wide(st.title()).as_ptr()));
                }
                let _ = AppendMenuW(menu, MF_POPUP, sub_anim.0 as usize, PCWSTR(to_wide("🎬 Анимации").as_ptr()));
            }

            // Подменю: Таймер перерыва
            if let Ok(sub_tmr) = CreatePopupMenu() {
                let _ = AppendMenuW(sub_tmr, MF_STRING, CMD_TIMER_5 as usize, PCWSTR(to_wide("⏱ 5 минут").as_ptr()));
                let _ = AppendMenuW(sub_tmr, MF_STRING, CMD_TIMER_15 as usize, PCWSTR(to_wide("⏱ 15 минут").as_ptr()));
                let _ = AppendMenuW(sub_tmr, MF_STRING, CMD_TIMER_25 as usize, PCWSTR(to_wide("🍅 25 минут (Pomodoro)").as_ptr()));
                if self.break_ends_at.is_some() {
                    let _ = AppendMenuW(sub_tmr, MF_SEPARATOR, 0, None);
                    let _ = AppendMenuW(sub_tmr, MF_STRING, CMD_TIMER_CANCEL as usize, PCWSTR(to_wide("✖ Отменить таймер").as_ptr()));
                }
                let _ = AppendMenuW(menu, MF_POPUP, sub_tmr.0 as usize, PCWSTR(to_wide("⏰ Таймер перерыва").as_ptr()));
            }

            // Подменю: Записка
            if let Ok(sub_note) = CreatePopupMenu() {
                let _ = AppendMenuW(sub_note, MF_STRING, CMD_NOTE_FOCUS as usize, PCWSTR(to_wide("📌 Фокус!").as_ptr()));
                let _ = AppendMenuW(sub_note, MF_STRING, CMD_NOTE_BREAK as usize, PCWSTR(to_wide("📌 Не забудь перерыв").as_ptr()));
                let _ = AppendMenuW(sub_note, MF_STRING, CMD_NOTE_COMMIT as usize, PCWSTR(to_wide("📌 Сделать коммит").as_ptr()));
                let _ = AppendMenuW(sub_note, MF_SEPARATOR, 0, None);
                let _ = AppendMenuW(sub_note, MF_STRING, CMD_NOTE_EDIT_HUB as usize, PCWSTR(to_wide("✏ Свой текст в Уголке...").as_ptr()));
                let _ = AppendMenuW(sub_note, MF_STRING, CMD_NOTE_CLEAR as usize, PCWSTR(to_wide("✖ Убрать записку").as_ptr()));
                let _ = AppendMenuW(menu, MF_POPUP, sub_note.0 as usize, PCWSTR(to_wide("📌 Записка над головой").as_ptr()));
            }

            // Подменю: Утилиты Windows
            if let Ok(sub_tools) = CreatePopupMenu() {
                let _ = AppendMenuW(sub_tools, MF_STRING, CMD_TOOL_CALC as usize, PCWSTR(to_wide("🧮 Калькулятор маскота").as_ptr()));
                let _ = AppendMenuW(sub_tools, MF_STRING, CMD_TOOL_NOTEPAD as usize, PCWSTR(to_wide("📝 Блокнот").as_ptr()));
                let _ = AppendMenuW(sub_tools, MF_STRING, CMD_TOOL_TASKMGR as usize, PCWSTR(to_wide("📊 Диспетчер задач").as_ptr()));
                let _ = AppendMenuW(sub_tools, MF_STRING, CMD_TOOL_TRASH as usize, PCWSTR(to_wide("🗑 Корзина Windows").as_ptr()));
                let _ = AppendMenuW(menu, MF_POPUP, sub_tools.0 as usize, PCWSTR(to_wide("🧰 Быстрые утилиты").as_ptr()));
            }

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let sys_line = format!(
                "💻 CPU {:.0}%  |  RAM {:.0}%  |  Диск {:.0}%",
                stats.cpu_percent, stats.ram_percent, stats.disk_percent
            );
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED | MF_DISABLED, 0, PCWSTR(to_wide(&sys_line).as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT as usize, PCWSTR(to_wide("🚪 Выход").as_ptr()));

            Some(menu)
        }
    }

    fn handle_command(&mut self, id: u32) {
        match id {
            CMD_OPEN_HUB => self.open_hub(0),
            CMD_OPEN_STOMACH => self.open_hub(2),
            CMD_OPEN_CLEANER => self.open_hub(4),
            CMD_SCAN_CURRENT_DIR => {
                let dir = data_root();
                self.start_folder_or_disk_scan(dir, true);
            }
            CMD_TOGGLE_VISIBILITY => self.toggle_visibility(),
            CMD_TOGGLE_DOCK_ACTIVE => self.toggle_active_dock(),
            CMD_LEAVE_WINDOW => self.leave_window(None),
            CMD_EXIT => unsafe {
                PostMessageW(self.hwnd, WM_DESTROY, WPARAM(0), LPARAM(0)).ok();
            },
            CMD_STATE_AUTO => {
                self.state_machine.set_manual_override(None);
                self.rearm_anim_timer();
                self.render_frame();
            }
            CMD_TIMER_5 | CMD_TIMER_15 | CMD_TIMER_25 => {
                let mins = match id {
                    CMD_TIMER_5 => 5,
                    CMD_TIMER_15 => 15,
                    _ => 25,
                };
                self.break_ends_at = Some(Instant::now() + Duration::from_secs(mins * 60));
                self.say(&format!("⏰ Таймер на {} мин запущен!", mins), 2200);
                self.shared
                    .lock()
                    .unwrap()
                    .push_log(&format!("Запущен таймер перерыва на {} мин", mins));
            }
            CMD_TIMER_CANCEL => {
                self.break_ends_at = None;
                self.say("Таймер отменен", 1600);
            }
            CMD_NOTE_FOCUS | CMD_NOTE_BREAK | CMD_NOTE_COMMIT | CMD_NOTE_CLEAR => {
                let text = match id {
                    CMD_NOTE_FOCUS => "Фокус!",
                    CMD_NOTE_BREAK => "Не забудь перерыв",
                    CMD_NOTE_COMMIT => "Сделать коммит",
                    _ => "",
                };
                {
                    let mut st = self.shared.lock().unwrap();
                    st.settings.sticky_note = text.to_string();
                    save_settings(&st.settings);
                }
                let (ax, ay) = self.bubble_anchor();
                self.bubble.set_sticky_note(text, ax, ay);
            }
            CMD_NOTE_EDIT_HUB => self.open_hub(3),
            CMD_TOOL_CALC => self.open_hub(5),
            CMD_TOOL_NOTEPAD => {
                let _ = open_shell_command("notepad.exe", None);
            }
            CMD_TOOL_TASKMGR => {
                let _ = open_shell_command("taskmgr.exe", None);
            }
            CMD_TOOL_TRASH => {
                let _ = open_shell_command("explorer.exe", Some("shell:RecycleBinFolder"));
            }
            CMD_DROP_EAT => {
                let paths = std::mem::take(&mut self.pending_drop_paths);
                self.feed_files(paths);
            }
            CMD_DROP_LAUNCH => {
                let paths = std::mem::take(&mut self.pending_drop_paths);
                self.state_machine.trigger_transient(MascotState::Action, 1600);
                self.rearm_anim_timer();
                for p in paths {
                    let _ = run_step(&p);
                }
            }
            CMD_DROP_TRASH => {
                let paths = std::mem::take(&mut self.pending_drop_paths);
                let mut moved = 0usize;
                for p in paths {
                    if trash::delete(&p).is_ok() {
                        moved += 1;
                    }
                }
                self.say(&format!("В корзину: {} шт.", moved), 2000);
            }
            id if (CMD_SKIN_BASE..CMD_SKIN_BASE + SkinId::ALL.len() as u32).contains(&id) => {
                let idx = (id - CMD_SKIN_BASE) as usize;
                self.select_skin(SkinId::ALL[idx]);
            }
            id if (CMD_STATE_BASE..CMD_STATE_BASE + MascotState::ALL.len() as u32).contains(&id) => {
                let idx = (id - CMD_STATE_BASE) as usize;
                let state = MascotState::ALL[idx];
                self.state_machine.set_manual_override(Some(state));
                self.rearm_anim_timer();
                self.render_frame();
                self.say(&format!("Анимация: {}", state.title()), 1600);
            }
            id if id >= CMD_SCENARIO_BASE && id < CMD_WINDOW_BASE => {
                self.run_scenario((id - CMD_SCENARIO_BASE) as usize);
            }
            id if id >= CMD_WINDOW_BASE => {
                let idx = (id - CMD_WINDOW_BASE) as usize;
                if let Some(w) = self.menu_windows.get(idx).cloned() {
                    self.seat_on_window(w.hwnd, w.title);
                }
            }
            _ => {}
        }
    }
}

fn display_context_menu(hwnd: HWND, cell: &RefCell<OverlayApp>) {
    let menu_opt = if let Ok(mut app) = cell.try_borrow_mut() {
        app.build_context_menu()
    } else {
        None
    };
    let Some(menu) = menu_opt else {
        return;
    };
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<OverlayApp>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let cell = &*ptr;

    if let Ok(app_ref) = cell.try_borrow() {
        let tbc = app_ref.wm_taskbar_created;
        drop(app_ref);
        if tbc != 0 && msg == tbc {
            if let Ok(app) = cell.try_borrow_mut() {
                app.add_tray_icon();
            }
            return LRESULT(0);
        }
    }

    match msg {
        WM_TIMER => {
            if let Ok(mut app) = cell.try_borrow_mut() {
                match wparam.0 {
                    TIMER_ANIM => app.on_anim_tick(),
                    TIMER_BEHAVIOR => app.on_behavior_tick(),
                    TIMER_SYS_POLL => app.on_system_poll(),
                    TIMER_ARCHIVE_POLL => app.on_archive_and_context_poll(),
                    TIMER_BREAK_COUNTDOWN => app.on_break_timer_tick(),
                    TIMER_SCENARIO_STEP => app.execute_next_scenario_step(),
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Ok(mut app) = cell.try_borrow_mut() {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                app.dragging = true;
                app.drag_moved = false;
                app.drag_start_cursor = pt;
                app.drag_start_pos = (app.pos_x, app.pos_y);
                app.last_interaction = Instant::now();
                app.state_machine.set_sleeping(false);
                app.walk_until = None;
                app.state_machine.set_walking(false);
                SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Ok(mut app) = cell.try_borrow_mut() {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);

                if app.dragging {
                    let dx = pt.x - app.drag_start_cursor.x;
                    let dy = pt.y - app.drag_start_cursor.y;
                    if dx.abs() > 3 || dy.abs() > 3 {
                        app.drag_moved = true;
                    }
                    if app.is_docked() && dy.abs() > 28 {
                        app.leave_window(Some("Спрыгнул с окна по твоему движению!"));
                    }
                    app.pos_x = app.drag_start_pos.0 + dx;
                    app.pos_y = app.drag_start_pos.1 + dy;
                    app.clamp_position();
                    app.render_frame();
                } else {
                    if !app.hover_tracking {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                        app.hover_tracking = true;
                    }
                    let now = Instant::now();
                    if now.duration_since(app.pet_window_start) > Duration::from_millis(900) {
                        app.pet_window_start = now;
                        app.pet_distance = 0.0;
                    }
                    if let Some(prev) = app.last_hover_pt {
                        let d = (((pt.x - prev.x).pow(2) + (pt.y - prev.y).pow(2)) as f32).sqrt();
                        app.pet_distance += d;
                        if app.pet_distance > 145.0 && app.last_pet_at.elapsed() > Duration::from_secs(3) {
                            app.pet_distance = 0.0;
                            app.last_pet_at = now;
                            app.last_interaction = now;
                            app.state_machine.set_sleeping(false);
                            app.state_machine.trigger_transient(MascotState::Happy, 1800);
                            app.rearm_anim_timer();
                            app.say("Мурр, приятно! ♥", 2000);
                            app.shared.lock().unwrap().push_log("Погладили маскота");
                        }
                    }
                    app.last_hover_pt = Some(pt);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Ok(mut app) = cell.try_borrow_mut() {
                app.hover_tracking = false;
                app.last_hover_pt = None;
                app.pet_distance = 0.0;
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Ok(mut app) = cell.try_borrow_mut() {
                if app.dragging {
                    let _ = ReleaseCapture();
                    app.dragging = false;
                    if app.drag_moved {
                        let mut st = app.shared.lock().unwrap();
                        st.settings.position = Position {
                            x: app.pos_x,
                            y: app.pos_y,
                        };
                        save_settings(&st.settings);
                    } else {
                        app.state_machine.trigger_transient(MascotState::Happy, 1100);
                        app.rearm_anim_timer();
                        app.say("Я тут! Двойной клик откроет Уголок ✨", 2000);
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            if let Ok(mut app) = cell.try_borrow_mut() {
                if app.dragging {
                    let _ = ReleaseCapture();
                    app.dragging = false;
                }
                app.open_hub(0);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            display_context_menu(hwnd, cell);
            LRESULT(0)
        }
        WM_TRAYICON => {
            let ev = (lparam.0 as u32) & 0xFFFF;
            match ev {
                WM_RBUTTONUP => {
                    display_context_menu(hwnd, cell);
                }
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                    if let Ok(mut app) = cell.try_borrow_mut() {
                        if !app.visible {
                            app.set_visibility(true);
                        }
                        app.open_hub(0);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd_id = (wparam.0 & 0xFFFF) as u32;
            if let Ok(mut app) = cell.try_borrow_mut() {
                app.handle_command(cmd_id);
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            let hk_id = wparam.0 as i32;
            if let Ok(mut app) = cell.try_borrow_mut() {
                if let Some(action) = app.hotkeys.action_for_id(hk_id) {
                    match action {
                        HotkeyAction::ToggleMascot => app.toggle_visibility(),
                        HotkeyAction::ToggleSitActive => app.toggle_active_dock(),
                        HotkeyAction::OpenHub => app.open_hub(0),
                        HotkeyAction::RunScenario(idx) => app.run_scenario(idx),
                    }
                }
            }
            LRESULT(0)
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut c_void);
            let count = DragQueryFileW(hdrop, u32::MAX, None);
            let mut paths = Vec::with_capacity(count as usize);
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, None);
                if len > 0 {
                    let mut buf = vec![0u16; len as usize + 1];
                    let written = DragQueryFileW(hdrop, i, Some(&mut buf));
                    if written > 0 {
                        let s = String::from_utf16_lossy(&buf[..written as usize]);
                        paths.push(s);
                    }
                }
            }
            DragFinish(hdrop);
            if let Ok(mut app) = cell.try_borrow_mut() {
                app.handle_dropped_files(paths);
            }
            LRESULT(0)
        }
        WM_SYNC_SETTINGS => {
            if let Ok(mut app) = cell.try_borrow_mut() {
                app.sync_from_settings();
            }
            LRESULT(0)
        }
        WM_CMD_FROM_HUB => {
            if let Ok(mut app) = cell.try_borrow_mut() {
                app.handle_hub_commands();
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut RefCell<OverlayApp>;
            if !ptr.is_null() {
                let boxed = Box::from_raw(ptr);
                if let Ok(mut app) = boxed.try_borrow_mut() {
                    app.hotkeys.unregister_all(hwnd);
                    app.remove_tray_icon();
                    if !app.tray_icon.0.is_null() {
                        let _ = DestroyIcon(app.tray_icon);
                    }
                }
                drop(boxed);
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run(shared: Arc<Mutex<SharedState>>, initial_scan: Option<PathBuf>) {
    enable_dark_menus();

    unsafe {
        let hmod = GetModuleHandleW(None).unwrap_or_default();
        let hinstance = HINSTANCE(hmod.0);
        let class_name = w!("PixelMascotOverlayClass");

        let cursor = LoadCursorW(None, IDC_HAND).unwrap_or_default();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinstance,
            hCursor: cursor,
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            w!("PixelMascot"),
            WS_POPUP,
            100,
            100,
            200,
            200,
            None,
            None,
            hinstance,
            None,
        )
        .expect("Failed to create PixelMascot overlay window");

        let app = Box::new(RefCell::new(OverlayApp::new(hwnd, hinstance, shared)));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(app) as isize);

        if let Some(scan_path) = initial_scan {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<OverlayApp>;
            if !ptr.is_null() {
                if let Ok(mut guard) = (*ptr).try_borrow_mut() {
                    guard.start_folder_or_disk_scan(scan_path, true);
                }
            }
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
