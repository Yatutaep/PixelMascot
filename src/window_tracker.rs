//! Отслеживание открытых окон ОС через Win32 API и DWMWA_EXTENDED_FRAME_BOUNDS.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
};

const IGNORED_CLASSES: &[&str] = &[
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Progman",
    "WorkerW",
    "Windows.UI.Core.CoreWindow",
    "NotifyIconOverflowWindow",
];

#[derive(Debug, Clone)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    #[allow(dead_code)]
    pub pid: u32,
    pub process_name: String,
    pub exe_path: String,
}

impl WindowInfo {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

pub struct WindowTracker {
    own_pid: u32,
    proc_cache: HashMap<u32, (String, String)>,
}

impl WindowTracker {
    pub fn new() -> Self {
        Self {
            own_pid: std::process::id(),
            proc_cache: HashMap::new(),
        }
    }

    fn get_proc_info(&mut self, pid: u32) -> (String, String) {
        if pid == 0 {
            return (String::new(), String::new());
        }
        if let Some(cached) = self.proc_cache.get(&pid) {
            return cached.clone();
        }
        let mut exe = String::new();
        let mut name = String::new();
        unsafe {
            if let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                let mut buf = vec![0u16; 512];
                let mut size = buf.len() as u32;
                if QueryFullProcessImageNameW(
                    handle,
                    PROCESS_NAME_WIN32,
                    PWSTR(buf.as_mut_ptr()),
                    &mut size,
                )
                .is_ok()
                {
                    exe = String::from_utf16_lossy(&buf[..size as usize]);
                    name = Path::new(&exe)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_string();
                }
                let _ = CloseHandle(handle);
            }
        }
        if self.proc_cache.len() > 256 {
            self.proc_cache.clear();
        }
        self.proc_cache.insert(pid, (name.clone(), exe.clone()));
        (name, exe)
    }

    fn is_cloaked(hwnd: HWND) -> bool {
        let mut cloaked: u32 = 0;
        let hr = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                &mut cloaked as *mut u32 as *mut c_void,
                std::mem::size_of::<u32>() as u32,
            )
        };
        hr.is_ok() && cloaked != 0
    }

    fn get_visible_rect(hwnd: HWND) -> Option<RECT> {
        let mut rect = RECT::default();
        let hr = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut rect as *mut RECT as *mut c_void,
                std::mem::size_of::<RECT>() as u32,
            )
        };
        if hr.is_ok() && (rect.right - rect.left) > 0 {
            return Some(rect);
        }
        if unsafe { GetWindowRect(hwnd, &mut rect).is_ok() } {
            Some(rect)
        } else {
            None
        }
    }

    fn physical_to_logical(hwnd: HWND, rect: RECT) -> (i32, i32, i32, i32) {
        let mut dpr = 1.0f32;
        unsafe {
            let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut dpi_x = 0u32;
            let mut dpi_y = 0u32;
            if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok() && dpi_x > 0 {
                dpr = dpi_x as f32 / 96.0;
            }
        }
        (
            (rect.left as f32 / dpr).round() as i32,
            (rect.top as f32 / dpr).round() as i32,
            (rect.right as f32 / dpr).round() as i32,
            (rect.bottom as f32 / dpr).round() as i32,
        )
    }

    pub fn inspect_hwnd(&mut self, hwnd: HWND, require_title: bool, with_proc: bool) -> Option<WindowInfo> {
        if hwnd.0.is_null() {
            return None;
        }
        unsafe {
            if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == self.own_pid {
                return None;
            }

            let mut cls_buf = [0u16; 128];
            let cls_len = GetClassNameW(hwnd, &mut cls_buf) as usize;
            let cls_name = String::from_utf16_lossy(&cls_buf[..cls_len]);
            if IGNORED_CLASSES.contains(&cls_name.as_str()) {
                return None;
            }
            if Self::is_cloaked(hwnd) {
                return None;
            }

            let tlen = GetWindowTextLengthW(hwnd);
            let title = if tlen > 0 {
                let mut tbuf = vec![0u16; (tlen + 1) as usize];
                let copied = GetWindowTextW(hwnd, &mut tbuf) as usize;
                String::from_utf16_lossy(&tbuf[..copied]).trim().to_string()
            } else {
                String::new()
            };
            if require_title && title.is_empty() {
                return None;
            }

            let rect = Self::get_visible_rect(hwnd)?;
            let (left, top, right, bottom) = Self::physical_to_logical(hwnd, rect);
            if (right - left) < 180 || (bottom - top) < 80 {
                return None;
            }

            let (process_name, exe_path) = if with_proc {
                self.get_proc_info(pid)
            } else {
                (String::new(), String::new())
            };

            Some(WindowInfo {
                hwnd: hwnd.0 as isize,
                title: if title.is_empty() {
                    format!("Окно #{:?}", hwnd.0)
                } else {
                    title
                },
                left,
                top,
                right,
                bottom,
                pid,
                process_name,
                exe_path,
            })
        }
    }

    pub fn get_active_window(&mut self, with_proc: bool) -> Option<WindowInfo> {
        let hwnd = unsafe { GetForegroundWindow() };
        self.inspect_hwnd(hwnd, false, with_proc)
    }

    pub fn get_window_by_hwnd(&mut self, hwnd_val: isize) -> Option<WindowInfo> {
        if hwnd_val == 0 {
            return None;
        }
        self.inspect_hwnd(HWND(hwnd_val as *mut c_void), false, false)
    }

    pub fn is_window_alive(hwnd_val: isize) -> bool {
        if hwnd_val == 0 {
            return false;
        }
        unsafe { IsWindow(HWND(hwnd_val as *mut c_void)).as_bool() }
    }

    pub fn list_open_windows(&mut self) -> Vec<WindowInfo> {
        struct EnumCtx<'a> {
            tracker: &'a mut WindowTracker,
            out: Vec<WindowInfo>,
        }
        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let ctx = &mut *(lparam.0 as *mut EnumCtx);
            if let Some(info) = ctx.tracker.inspect_hwnd(hwnd, true, false) {
                ctx.out.push(info);
            }
            BOOL(1)
        }
        let mut ctx = EnumCtx {
            tracker: self,
            out: Vec::new(),
        };
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut EnumCtx as isize));
        }
        ctx.out
    }
}
