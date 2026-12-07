//! Общее потокобезопасное состояние между Win32-оверлеем и интерфейсом «Уголка маскота» (egui).

use crate::assets::SkinId;
use crate::cleaner::{list_mounted_drives, DriveSummary, ScanReport};
use crate::config::{load_settings, Settings};
use crate::state_machine::MascotState;
use crate::stomach::StomachStorage;
use crate::system_monitor::SystemStats;
use crate::window_tracker::WindowInfo;
use chrono::Local;
use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_SYNC_SETTINGS: u32 = WM_APP + 1;
pub const WM_CMD_FROM_HUB: u32 = WM_APP + 2;

#[derive(Debug, Clone)]
pub enum HubCommand {
    SelectSkin(SkinId),
    SeatOnWindow(isize, String),
    EnableActiveDock,
    LeaveWindow,
    RefreshOpenWindows,
    RunScenario(usize),
    ToggleVisibility,
    FeedFiles(Vec<String>),
    SetStickyNote(String),
    SayMessage(String),
    #[allow(dead_code)]
    TriggerState(MascotState, u64),
    #[allow(dead_code)]
    UpdateScaleLive(f32),
    StartScan(String),
    ScanFinished {
        target: String,
        is_disk: bool,
        item_count: usize,
        reclaimable_bytes: u64,
        safe_junk_bytes: u64,
    },
}

pub struct SharedState {
    pub settings: Settings,
    pub stomach: StomachStorage,
    pub event_log: VecDeque<String>,
    pub open_windows: Vec<WindowInfo>,
    pub pinned_hwnd: Option<isize>,
    pub pinned_title: String,
    pub latest_stats: SystemStats,
    pub scan_report: ScanReport,
    pub scan_cancel: Arc<AtomicBool>,
    pub cleaner_drives: Vec<DriveSummary>,
    pub main_hwnd: isize,
    pub hub_hwnd: isize,
    pub hub_visible: bool,
    pub hub_tab: usize,
    pub hub_thread_started: bool,
    pub pending_commands: Vec<HubCommand>,
    pub egui_ctx: Option<eframe::egui::Context>,
}

impl SharedState {
    pub fn new() -> Arc<Mutex<Self>> {
        let settings = load_settings();
        let stomach = StomachStorage::new();
        let cleaner_drives = list_mounted_drives();
        Arc::new(Mutex::new(Self {
            settings,
            stomach,
            event_log: VecDeque::with_capacity(100),
            open_windows: Vec::new(),
            pinned_hwnd: None,
            pinned_title: String::new(),
            latest_stats: SystemStats::default(),
            scan_report: ScanReport::default(),
            scan_cancel: Arc::new(AtomicBool::new(false)),
            cleaner_drives,
            main_hwnd: 0,
            hub_hwnd: 0,
            hub_visible: false,
            hub_tab: 0,
            hub_thread_started: false,
            pending_commands: Vec::new(),
            egui_ctx: None,
        }))
    }

    pub fn push_log(&mut self, msg: &str) {
        let line = format!("[{}] {}", Local::now().format("%H:%M:%S"), msg);
        if self.event_log.len() >= 100 {
            self.event_log.pop_front();
        }
        self.event_log.push_back(line);
        if let Some(ctx) = &self.egui_ctx {
            ctx.request_repaint();
        }
    }

    pub fn dock_status_text(&self) -> String {
        if self.pinned_hwnd.is_some() {
            let short = if self.pinned_title.chars().count() > 36 {
                format!("{}...", self.pinned_title.chars().take(34).collect::<String>())
            } else {
                self.pinned_title.clone()
            };
            format!("Сидит на окне: {}", short)
        } else if self.settings.dock_to_active_window {
            "Авто-посадка на активное окно".to_string()
        } else {
            "Свободный режим на экране".to_string()
        }
    }

    pub fn send_command(&mut self, cmd: HubCommand) {
        self.pending_commands.push(cmd);
        self.notify_main(WM_CMD_FROM_HUB);
    }

    pub fn notify_main(&self, msg: u32) {
        if self.main_hwnd != 0 {
            unsafe {
                let _ = PostMessageW(
                    HWND(self.main_hwnd as *mut std::ffi::c_void),
                    msg,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    pub fn request_hub_repaint(&self) {
        if let Some(ctx) = &self.egui_ctx {
            ctx.request_repaint();
        }
    }
}
