//! Кастомное безрамочное окно интерфейса «Уголок Пиксельного Маскота» на egui / eframe.

use crate::assets::{cutout_bytes, ui_font_bytes, SkinId};
use crate::calculator::{evaluate_expression, format_number, CalcHistoryEntry};
use crate::cleaner::{
    desktop_reports_dir, execute_clean, export_cleanup_lists, list_mounted_drives, CleanCategory,
};
use crate::config::{data_root, save_settings, Scenario, ScenarioStep};
use crate::scenarios::open_shell_command;
use crate::shared::{HubCommand, SharedState, WM_SYNC_SETTINGS};
use crate::stomach::format_size;
use eframe::egui::{
    self, Color32, FontData, FontDefinitions, FontFamily, RichText, Rounding, Stroke, Vec2,
};
use image::ImageFormat;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, EnumThreadWindows, GetWindowTextW, IsIconic, IsWindow, IsWindowVisible,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWLP_WNDPROC, HWND_TOP,
    SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE, SW_SHOW, WM_CLOSE, WNDPROC,
};
use winit::platform::windows::EventLoopBuilderExtWindows;

#[derive(Clone, Copy, PartialEq)]
struct HubPalette {
    is_light: bool,
    bg_main: Color32,
    bg_card: Color32,
    bg_dark: Color32,
    bg_btn_soft: Color32,
    bg_btn_hover: Color32,
    border_soft: Color32,
    border_dark: Color32,
    border_btn: Color32,
    accent: Color32,
    accent_fg: Color32,
    text_main: Color32,
    text_muted: Color32,
    gold: Color32,
    mint: Color32,
    blue_info: Color32,
    pink_warn: Color32,
    danger_bg: Color32,
    danger_border: Color32,
    danger_fg: Color32,
    selected_skin_bg: Color32,
}

impl HubPalette {
    fn from_theme(theme: &str) -> Self {
        if theme == "light" {
            Self {
                is_light: true,
                bg_main: Color32::from_rgb(245, 244, 240),
                bg_card: Color32::from_rgb(255, 255, 255),
                bg_dark: Color32::from_rgb(235, 232, 226),
                bg_btn_soft: Color32::from_rgb(228, 224, 216),
                bg_btn_hover: Color32::from_rgb(214, 208, 198),
                border_soft: Color32::from_rgb(210, 204, 194),
                border_dark: Color32::from_rgb(202, 196, 186),
                border_btn: Color32::from_rgb(190, 182, 172),
                accent: Color32::from_rgb(229, 90, 48),
                accent_fg: Color32::from_rgb(255, 255, 255),
                text_main: Color32::from_rgb(27, 24, 35),
                text_muted: Color32::from_rgb(98, 90, 110),
                gold: Color32::from_rgb(176, 102, 0),
                mint: Color32::from_rgb(14, 132, 86),
                blue_info: Color32::from_rgb(35, 104, 184),
                pink_warn: Color32::from_rgb(184, 52, 82),
                danger_bg: Color32::from_rgb(253, 235, 239),
                danger_border: Color32::from_rgb(217, 79, 109),
                danger_fg: Color32::from_rgb(142, 29, 53),
                selected_skin_bg: Color32::from_rgb(253, 238, 232),
            }
        } else {
            Self {
                is_light: false,
                bg_main: Color32::from_rgb(19, 17, 26),
                bg_card: Color32::from_rgb(30, 26, 41),
                bg_dark: Color32::from_rgb(12, 10, 18),
                bg_btn_soft: Color32::from_rgb(42, 37, 56),
                bg_btn_hover: Color32::from_rgb(56, 48, 74),
                border_soft: Color32::from_rgb(56, 50, 75),
                border_dark: Color32::from_rgb(54, 48, 72),
                border_btn: Color32::from_rgb(68, 61, 90),
                accent: Color32::from_rgb(242, 108, 66),
                accent_fg: Color32::from_rgb(22, 18, 28),
                text_main: Color32::from_rgb(255, 244, 224),
                text_muted: Color32::from_rgb(180, 168, 196),
                gold: Color32::from_rgb(255, 184, 77),
                mint: Color32::from_rgb(91, 228, 168),
                blue_info: Color32::from_rgb(160, 200, 255),
                pink_warn: Color32::from_rgb(255, 130, 150),
                danger_bg: Color32::from_rgb(74, 36, 51),
                danger_border: Color32::from_rgb(168, 68, 99),
                danger_fg: Color32::from_rgb(255, 214, 224),
                selected_skin_bg: Color32::from_rgb(54, 38, 42),
            }
        }
    }
}

fn find_hub_hwnd_on_current_thread() -> isize {
    struct Search {
        exact: isize,
    }
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Search);
        let mut buf = [0u16; 128];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len > 0 {
            let title = String::from_utf16_lossy(&buf[..len as usize]);
            if title == "Уголок Пиксельного Маскота" {
                ctx.exact = hwnd.0 as isize;
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut s = Search { exact: 0 };
    unsafe {
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(enum_cb),
            LPARAM(&mut s as *mut Search as isize),
        );
    }
    s.exact
}

static ORIG_HUB_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static SUBCLASSED_HUB_HWND: AtomicIsize = AtomicIsize::new(0);
static HUB_SHARED_CELL: OnceLock<Arc<Mutex<SharedState>>> = OnceLock::new();

unsafe extern "system" fn hub_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CLOSE {
        let _ = ShowWindow(hwnd, SW_HIDE);
        if let Some(sh) = HUB_SHARED_CELL.get() {
            if let Ok(mut st) = sh.lock() {
                st.hub_visible = false;
            }
        }
        return LRESULT(0);
    }
    let orig = ORIG_HUB_WNDPROC.load(Ordering::Relaxed);
    if orig != 0 {
        let f: WNDPROC = std::mem::transmute(orig);
        return CallWindowProcW(f, hwnd, msg, wparam, lparam);
    }
    LRESULT(0)
}

fn ensure_hub_subclassed(hwnd_val: isize, shared: &Arc<Mutex<SharedState>>) {
    if hwnd_val == 0 || SUBCLASSED_HUB_HWND.load(Ordering::Relaxed) == hwnd_val {
        return;
    }
    let _ = HUB_SHARED_CELL.set(Arc::clone(shared));
    unsafe {
        let hwnd = HWND(hwnd_val as *mut c_void);
        if IsWindow(hwnd).as_bool() {
            let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, hub_subclass_proc as *const () as isize);
            if prev != 0 {
                ORIG_HUB_WNDPROC.store(prev, Ordering::Relaxed);
                SUBCLASSED_HUB_HWND.store(hwnd_val, Ordering::Relaxed);
            }
        }
    }
}

fn show_hub_win32(hwnd_val: isize) {
    if hwnd_val == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(hwnd_val as *mut c_void);
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
    }
}

fn hide_hub_win32(hwnd_val: isize) {
    if hwnd_val == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(hwnd_val as *mut c_void);
        if IsWindow(hwnd).as_bool() && IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

pub fn ensure_hub_started(shared: Arc<Mutex<SharedState>>, tab: usize) {
    let (need_spawn, hub_hwnd, ctx_opt) = {
        let mut st = shared.lock().unwrap();
        st.hub_tab = tab;
        st.hub_visible = true;
        let spawn = if !st.hub_thread_started {
            st.hub_thread_started = true;
            true
        } else {
            false
        };
        (spawn, st.hub_hwnd, st.egui_ctx.clone())
    };

    if !need_spawn {
        show_hub_win32(hub_hwnd);
        if let Some(ctx) = ctx_opt {
            ctx.request_repaint();
        }
        return;
    }

    std::thread::spawn(move || {
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_title("Уголок Пиксельного Маскота")
                .with_decorations(false)
                .with_transparent(true)
                .with_inner_size([840.0, 610.0])
                .with_resizable(false),
            event_loop_builder: Some(Box::new(|builder| {
                builder.with_any_thread(true);
            })),
            ..Default::default()
        };

        let shared_ref = Arc::clone(&shared);
        let shared_cleanup = Arc::clone(&shared);
        let _ = eframe::run_native(
            "PixelMascotHub",
            options,
            Box::new(move |cc| {
                let init_theme = {
                    let st = shared_ref.lock().unwrap();
                    st.settings.theme.clone()
                };
                setup_fonts(&cc.egui_ctx);
                apply_theme_visuals(&cc.egui_ctx, &HubPalette::from_theme(&init_theme));
                let found_hwnd = find_hub_hwnd_on_current_thread();
                ensure_hub_subclassed(found_hwnd, &shared_ref);
                {
                    let mut st = shared_ref.lock().unwrap();
                    st.egui_ctx = Some(cc.egui_ctx.clone());
                    if found_hwnd != 0 {
                        st.hub_hwnd = found_hwnd;
                    }
                }
                Ok(Box::new(MascotHubApp::new(cc, shared_ref, init_theme)))
            }),
        );
        if let Ok(mut st) = shared_cleanup.lock() {
            st.hub_thread_started = false;
            st.hub_hwnd = 0;
            st.egui_ctx = None;
            st.hub_visible = false;
        };
    });
}

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    // Вшитый красивый округлый шрифт Nunito (полная поддержка кириллицы)
    fonts.font_data.insert(
        "nunito".to_owned(),
        FontData::from_static(ui_font_bytes()),
    );
    if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
        fam.insert(0, "nunito".to_owned());
    }

    // Резерв для редких символов и системных эмодзи Windows
    if let Ok(emoji_bytes) = std::fs::read(r"C:\Windows\Fonts\seguiemj.ttf") {
        fonts.font_data.insert("seguiemj".to_owned(), FontData::from_owned(emoji_bytes));
        if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
            let pos = fam.len().min(1);
            fam.insert(pos, "seguiemj".to_owned());
        }
    }
    if let Ok(segoe_bytes) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        fonts.font_data.insert("segoeui".to_owned(), FontData::from_owned(segoe_bytes));
        if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
            let pos = fam.len().min(2);
            fam.insert(pos, "segoeui".to_owned());
        }
    }

    // Моноширинный шрифт для калькулятора и хоткеев
    let mono_path = [
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
    ]
    .into_iter()
    .find(|p| std::path::Path::new(p).exists());
    if let Some(mp) = mono_path {
        if let Ok(bytes) = std::fs::read(mp) {
            fonts.font_data.insert("calc_mono".to_owned(), FontData::from_owned(bytes));
            if let Some(fam) = fonts.families.get_mut(&FontFamily::Monospace) {
                fam.insert(0, "calc_mono".to_owned());
            }
        }
    }

    ctx.set_fonts(fonts);
}

fn apply_theme_visuals(ctx: &egui::Context, p: &HubPalette) {
    let mut visuals = if p.is_light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    visuals.window_fill = p.bg_main;
    visuals.panel_fill = p.bg_main;
    visuals.extreme_bg_color = p.bg_dark;
    visuals.faint_bg_color = p.bg_card;
    visuals.widgets.noninteractive.bg_fill = p.bg_card;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text_main);
    visuals.widgets.inactive.bg_fill = p.bg_btn_soft;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text_main);
    visuals.widgets.hovered.bg_fill = p.bg_btn_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.active.bg_fill = p.accent;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.accent_fg);
    visuals.selection.bg_fill = p.accent;
    visuals.selection.stroke = Stroke::new(1.0, p.accent_fg);
    ctx.set_visuals(visuals);
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CaptureTarget {
    MainToggle,
    SitActive,
    OpenHub,
    Scenario(usize),
}

struct MascotHubApp {
    shared: Arc<Mutex<SharedState>>,
    textures: HashMap<SkinId, egui::TextureHandle>,
    selected_win_hwnd: Option<isize>,
    selected_stomach_id: Option<String>,
    selected_scenario_idx: usize,
    sticky_draft: String,
    reminders_draft: String,
    capturing: Option<CaptureTarget>,
    was_visible: bool,
    cleaner_filter: usize,
    confirm_perm_delete: bool,
    applied_theme: String,
    // Калькулятор
    calc_expr: String,
    calc_result: String,
    calc_error: Option<String>,
    calc_history: Vec<CalcHistoryEntry>,
    calc_focus_next: bool,
    last_tab: usize,
}

impl MascotHubApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        shared: Arc<Mutex<SharedState>>,
        init_theme: String,
    ) -> Self {
        let mut textures = HashMap::new();
        for &skin in SkinId::ALL {
            if let Ok(img) = image::load_from_memory_with_format(cutout_bytes(skin), ImageFormat::Png)
            {
                let rgba = img.to_rgba8();
                let color_img = egui::ColorImage::from_rgba_unmultiplied(
                    [rgba.width() as usize, rgba.height() as usize],
                    rgba.as_raw(),
                );
                let handle = cc.egui_ctx.load_texture(
                    format!("skin_{}", skin.key()),
                    color_img,
                    egui::TextureOptions::NEAREST,
                );
                textures.insert(skin, handle);
            }
        }

        let (sticky_draft, reminders_draft, tab) = {
            let st = shared.lock().unwrap();
            (
                st.settings.sticky_note.clone(),
                st.settings.reminders.join("\n"),
                st.hub_tab,
            )
        };

        Self {
            shared,
            textures,
            selected_win_hwnd: None,
            selected_stomach_id: None,
            selected_scenario_idx: 0,
            sticky_draft,
            reminders_draft,
            capturing: None,
            was_visible: true,
            cleaner_filter: 0,
            confirm_perm_delete: false,
            applied_theme: init_theme,
            calc_expr: String::new(),
            calc_result: "0".to_string(),
            calc_error: None,
            calc_history: Vec::new(),
            calc_focus_next: tab == 5,
            last_tab: tab,
        }
    }

    fn key_to_combo(ctx: &egui::Context) -> Option<String> {
        ctx.input(|i| {
            for ev in &i.events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = ev
                {
                    let key_name = match key {
                        egui::Key::A => "A",
                        egui::Key::B => "B",
                        egui::Key::C => "C",
                        egui::Key::D => "D",
                        egui::Key::E => "E",
                        egui::Key::F => "F",
                        egui::Key::G => "G",
                        egui::Key::H => "H",
                        egui::Key::I => "I",
                        egui::Key::J => "J",
                        egui::Key::K => "K",
                        egui::Key::L => "L",
                        egui::Key::M => "M",
                        egui::Key::N => "N",
                        egui::Key::O => "O",
                        egui::Key::P => "P",
                        egui::Key::Q => "Q",
                        egui::Key::R => "R",
                        egui::Key::S => "S",
                        egui::Key::T => "T",
                        egui::Key::U => "U",
                        egui::Key::V => "V",
                        egui::Key::W => "W",
                        egui::Key::X => "X",
                        egui::Key::Y => "Y",
                        egui::Key::Z => "Z",
                        egui::Key::Num0 => "0",
                        egui::Key::Num1 => "1",
                        egui::Key::Num2 => "2",
                        egui::Key::Num3 => "3",
                        egui::Key::Num4 => "4",
                        egui::Key::Num5 => "5",
                        egui::Key::Num6 => "6",
                        egui::Key::Num7 => "7",
                        egui::Key::Num8 => "8",
                        egui::Key::Num9 => "9",
                        egui::Key::F1 => "F1",
                        egui::Key::F2 => "F2",
                        egui::Key::F3 => "F3",
                        egui::Key::F4 => "F4",
                        egui::Key::F5 => "F5",
                        egui::Key::F6 => "F6",
                        egui::Key::F7 => "F7",
                        egui::Key::F8 => "F8",
                        egui::Key::F9 => "F9",
                        egui::Key::F10 => "F10",
                        egui::Key::F11 => "F11",
                        egui::Key::F12 => "F12",
                        egui::Key::Space => "Space",
                        egui::Key::Enter => "Enter",
                        egui::Key::Tab => "Tab",
                        egui::Key::ArrowUp => "Up",
                        egui::Key::ArrowDown => "Down",
                        egui::Key::ArrowLeft => "Left",
                        egui::Key::ArrowRight => "Right",
                        _ => continue,
                    };
                    let mut parts = Vec::new();
                    if modifiers.ctrl {
                        parts.push("Ctrl");
                    }
                    if modifiers.shift {
                        parts.push("Shift");
                    }
                    if modifiers.alt {
                        parts.push("Alt");
                    }
                    parts.push(key_name);
                    return Some(parts.join("+"));
                }
            }
            None
        })
    }
}

fn card_frame(p: &HubPalette) -> egui::Frame {
    egui::Frame::none()
        .fill(p.bg_card)
        .stroke(Stroke::new(1.0, p.border_soft))
        .rounding(Rounding::same(11.0))
        .inner_margin(egui::Margin::same(10.0))
}

fn list_frame(p: &HubPalette) -> egui::Frame {
    egui::Frame::none()
        .fill(p.bg_dark)
        .stroke(Stroke::new(1.0, p.border_dark))
        .rounding(Rounding::same(10.0))
        .inner_margin(egui::Margin::same(6.0))
}

fn accent_btn<'a>(p: &HubPalette, label: &'a str) -> egui::Button<'a> {
    egui::Button::new(RichText::new(label).color(p.accent_fg).strong())
        .fill(p.accent)
        .rounding(Rounding::same(8.0))
}

fn soft_btn<'a>(p: &HubPalette, label: &'a str) -> egui::Button<'a> {
    egui::Button::new(RichText::new(label).color(p.text_main))
        .fill(p.bg_btn_soft)
        .stroke(Stroke::new(1.0, p.border_btn))
        .rounding(Rounding::same(8.0))
}

fn danger_btn<'a>(p: &HubPalette, label: &'a str) -> egui::Button<'a> {
    egui::Button::new(RichText::new(label).color(p.danger_fg))
        .fill(p.danger_bg)
        .stroke(Stroke::new(1.0, p.danger_border))
        .rounding(Rounding::same(8.0))
}

impl eframe::App for MascotHubApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let (hub_hwnd, hub_visible, theme_str) = {
            let mut st = self.shared.lock().unwrap();
            if st.hub_hwnd == 0 {
                let h = find_hub_hwnd_on_current_thread();
                if h != 0 {
                    st.hub_hwnd = h;
                }
            }
            (st.hub_hwnd, st.hub_visible, st.settings.theme.clone())
        };
        ensure_hub_subclassed(hub_hwnd, &self.shared);

        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            hide_hub_win32(hub_hwnd);
            if let Ok(mut st) = self.shared.lock() {
                st.hub_visible = false;
            }
            self.was_visible = false;
            return;
        }

        if !hub_visible {
            hide_hub_win32(hub_hwnd);
            self.was_visible = false;
            return;
        } else if !self.was_visible {
            show_hub_win32(hub_hwnd);
            self.was_visible = true;
            if let Ok(mut st) = self.shared.lock() {
                self.sticky_draft = st.settings.sticky_note.clone();
                self.reminders_draft = st.settings.reminders.join("\n");
                if st.hub_tab == 5 {
                    self.calc_focus_next = true;
                }
                st.send_command(HubCommand::RefreshOpenWindows);
            }
        }

        let p = HubPalette::from_theme(&theme_str);
        if self.applied_theme != theme_str {
            self.applied_theme = theme_str.clone();
            apply_theme_visuals(ctx, &p);
        }

        // Захват горячих клавиш, если включен режим записи комбинации
        if let Some(target) = self.capturing.clone() {
            if let Some(combo) = Self::key_to_combo(ctx) {
                let mut st = self.shared.lock().unwrap();
                match target {
                    CaptureTarget::MainToggle => st.settings.hotkey = combo,
                    CaptureTarget::SitActive => st.settings.hotkey_sit_active = combo,
                    CaptureTarget::OpenHub => st.settings.hotkey_hub = combo,
                    CaptureTarget::Scenario(idx) => {
                        if let Some(sc) = st.settings.scenarios.get_mut(idx) {
                            sc.hotkey = combo;
                        }
                    }
                }
                self.capturing = None;
            }
        }

        let outer_frame = egui::Frame::none()
            .fill(p.bg_main)
            .stroke(Stroke::new(2.0, p.accent))
            .rounding(Rounding::same(16.0))
            .inner_margin(egui::Margin::same(14.0));

        egui::CentralPanel::default().frame(outer_frame).show(ctx, |ui| {
            let (skin_now, stomach_count, dock_text, active_tab) = {
                let st = self.shared.lock().unwrap();
                let (cnt, _, _, _) = st.stomach.summary();
                (
                    SkinId::from_str(&st.settings.skin),
                    cnt,
                    st.dock_status_text(),
                    st.hub_tab,
                )
            };

            if self.last_tab != active_tab {
                self.last_tab = active_tab;
                if active_tab == 5 {
                    self.calc_focus_next = true;
                }
            }

            // ---- Кастомная шапка с перетаскиванием окна и быстрым тумблером темы ----
            ui.horizontal(|ui| {
                if let Some(tex) = self.textures.get(&skin_now) {
                    let sz = tex.size_vec2();
                    let scale = (36.0 / sz.y).min(36.0 / sz.x);
                    ui.image(egui::load::SizedTexture::new(tex.id(), sz * scale));
                }
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Уголок Пиксельного Маскота")
                            .size(16.0)
                            .strong()
                            .color(p.text_main),
                    );
                    ui.label(
                        RichText::new(format!(
                            "{}  •  В желудке: {} шт.  •  {}",
                            skin_now.display_name(),
                            stomach_count,
                            dock_text
                        ))
                        .size(11.5)
                        .color(p.text_muted),
                    );
                });

                let avail_w = (ui.available_width() - 285.0).max(16.0);
                let drag_rect = ui.allocate_response(Vec2::new(avail_w, 36.0), egui::Sense::drag());
                if drag_rect.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }

                let theme_btn_lbl = if p.is_light { "🌙 Тёмная" } else { "☀ Светлая" };
                if ui.add(soft_btn(&p, theme_btn_lbl)).clicked() {
                    let next_theme = if p.is_light { "dark" } else { "light" };
                    {
                        let mut st = self.shared.lock().unwrap();
                        st.settings.theme = next_theme.to_string();
                        save_settings(&st.settings);
                        st.notify_main(WM_SYNC_SETTINGS);
                    }
                    let next_pal = HubPalette::from_theme(next_theme);
                    self.applied_theme = next_theme.to_string();
                    apply_theme_visuals(ctx, &next_pal);
                }
                if ui.add(soft_btn(&p, "👻 Скрыть/Показать")).clicked() {
                    self.shared.lock().unwrap().send_command(HubCommand::ToggleVisibility);
                }
                if ui.add_sized([28.0, 28.0], danger_btn(&p, "✕")).clicked() {
                    hide_hub_win32(hub_hwnd);
                    self.shared.lock().unwrap().hub_visible = false;
                    self.was_visible = false;
                }
            });

            ui.add_space(10.0);

            // ---- Тело окна: левая навигация + правая панель ----
            let avail_h = ui.available_height() - 42.0;
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(172.0, avail_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let nav_items = [
                            (0, "🎭 Образ и размер"),
                            (1, "🪟 Посадить на окно"),
                            (2, "🍔 Желудок (файлы)"),
                            (3, "⚡ Сценарии"),
                            (4, "🧹 Очистка и диск"),
                            (5, "🧮 Калькулятор"),
                            (6, "⚙ Система и лог"),
                        ];
                        for (idx, title) in nav_items {
                            let selected = active_tab == idx;
                            let btn = egui::Button::new(
                                RichText::new(title)
                                    .color(if selected { p.accent_fg } else { p.text_main })
                                    .strong(),
                            )
                            .fill(if selected { p.accent } else { Color32::TRANSPARENT })
                            .min_size(Vec2::new(166.0, 32.0))
                            .rounding(Rounding::same(9.0));

                            if ui.add(btn).clicked() {
                                let mut st = self.shared.lock().unwrap();
                                st.hub_tab = idx;
                                if idx == 1 {
                                    st.send_command(HubCommand::RefreshOpenWindows);
                                } else if idx == 4 {
                                    st.cleaner_drives = list_mounted_drives();
                                }
                            }
                        }

                        ui.add_space(10.0);
                        card_frame(&p).show(ui, |ui| {
                            ui.label(RichText::new("📌 Стикер маскота").color(p.gold).strong().size(12.0));
                            ui.add_space(4.0);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.sticky_draft)
                                    .hint_text("Текст заметки...")
                                    .desired_width(142.0),
                            );
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                if ui.add(accent_btn(&p, "📌")).clicked() {
                                    let txt = self.sticky_draft.clone();
                                    self.shared
                                        .lock()
                                        .unwrap()
                                        .send_command(HubCommand::SetStickyNote(txt));
                                }
                                if ui.add(soft_btn(&p, "Убрать")).clicked() {
                                    self.sticky_draft.clear();
                                    self.shared
                                        .lock()
                                        .unwrap()
                                        .send_command(HubCommand::SetStickyNote(String::new()));
                                }
                            });
                        });
                    },
                );

                ui.add_space(8.0);

                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), avail_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| match active_tab {
                        0 => self.draw_appearance_tab(ui, &p),
                        1 => self.draw_windows_tab(ui, &p),
                        2 => self.draw_stomach_tab(ui, &p),
                        3 => self.draw_scenarios_tab(ui, &p),
                        4 => self.draw_cleaner_tab(ui, &p),
                        5 => self.draw_calculator_tab(ui, ctx, &p),
                        _ => self.draw_system_tab(ui, ctx, &p),
                    },
                );
            });

            // ---- Нижняя панель сохранения ----
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(accent_btn(&p, "Сохранить и закрыть")).clicked() {
                    self.apply_and_save();
                    hide_hub_win32(hub_hwnd);
                    self.shared.lock().unwrap().hub_visible = false;
                    self.was_visible = false;
                }
                if ui.add(soft_btn(&p, "Применить")).clicked() {
                    self.apply_and_save();
                }
            });
        });
    }
}

impl MascotHubApp {
    fn apply_and_save(&self) {
        let mut st = self.shared.lock().unwrap();
        let lines: Vec<String> = self
            .reminders_draft
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        if !lines.is_empty() {
            st.settings.reminders = lines;
        }
        for sc in &mut st.settings.scenarios {
            sc.steps.retain(|s| !s.value.trim().is_empty());
        }
        save_settings(&st.settings);
        st.notify_main(WM_SYNC_SETTINGS);
    }

    fn draw_appearance_tab(&mut self, ui: &mut egui::Ui, p: &HubPalette) {
        ui.label(RichText::new("Выбери коллекцию (скин)").size(14.0).strong().color(p.gold));
        ui.add_space(6.0);

        let current_skin = SkinId::from_str(&self.shared.lock().unwrap().settings.skin);
        ui.horizontal(|ui| {
            for &skin in SkinId::ALL {
                let selected = skin == current_skin;
                let frame = egui::Frame::none()
                    .fill(if selected { p.selected_skin_bg } else { p.bg_card })
                    .stroke(Stroke::new(2.0, if selected { p.accent } else { p.border_soft }))
                    .rounding(Rounding::same(11.0))
                    .inner_margin(egui::Margin::same(8.0));

                let resp = frame.show(ui, |ui| {
                    ui.set_width(136.0);
                    ui.vertical_centered(|ui| {
                        if let Some(tex) = self.textures.get(&skin) {
                            let sz = tex.size_vec2();
                            let sc = (44.0 / sz.y).min(54.0 / sz.x);
                            ui.image(egui::load::SizedTexture::new(tex.id(), sz * sc));
                        }
                        ui.add_space(3.0);
                        ui.label(RichText::new(skin.display_name()).size(11.5).strong());
                    });
                });

                if resp.response.interact(egui::Sense::click()).clicked() {
                    self.shared.lock().unwrap().send_command(HubCommand::SelectSkin(skin));
                }
            }
        });

        ui.add_space(8.0);
        let mut st = self.shared.lock().unwrap();
        let mut live_scale_changed = false;

        card_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Размер маскота:");
                if ui
                    .add(egui::Slider::new(&mut st.settings.scale, 0.35..=1.80).fixed_decimals(2))
                    .changed()
                {
                    live_scale_changed = true;
                }
                ui.label(format!("{:.2}x", st.settings.scale));
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Быстро:").color(p.text_muted));
                for (txt, val) in [
                    ("Кроха 0.45x", 0.45f32),
                    ("Компакт 0.62x", 0.62),
                    ("Средний 0.80x", 0.80),
                    ("Большой 1.0x", 1.00),
                ] {
                    if ui.add(soft_btn(p, txt)).clicked() {
                        st.settings.scale = val;
                        live_scale_changed = true;
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("Прозрачность:");
                ui.add(egui::Slider::new(&mut st.settings.opacity, 0.30..=1.0).fixed_decimals(2));
                ui.label(format!("{:.0}%", st.settings.opacity * 100.0));
            });
        });

        if live_scale_changed {
            let sc = st.settings.scale;
            st.send_command(HubCommand::UpdateScaleLive(sc));
        }

        ui.add_space(8.0);
        card_frame(p).show(ui, |ui| {
            ui.checkbox(&mut st.settings.always_on_top, "Всегда поверх окон (Always on Top)");
            ui.checkbox(&mut st.settings.walk_enabled, "Самостоятельно прогуливаться в свободном режиме");
            ui.checkbox(
                &mut st.settings.random_skin_on_open,
                "🎲 Случайный скин при каждом открытии (по 25%)",
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("При перетаскивании файла:");
                let modes = [
                    ("eat", "🍔 Сразу съедать файл в желудок (можно вернуть!)"),
                    ("ask", "❓ Спрашивать действие (меню при сбросе)"),
                    ("launch", "🚀 Сразу открывать / запускать"),
                    ("trash", "🗑 Сразу отправлять в Корзину"),
                    ("log_only", "📝 Только вывод пути в журнал"),
                ];
                let current_label = modes
                    .iter()
                    .find(|(k, _)| *k == st.settings.drop_mode)
                    .map(|(_, l)| *l)
                    .unwrap_or(modes[0].1);
                egui::ComboBox::from_id_salt("drop_mode_cb")
                    .selected_text(current_label)
                    .width(340.0)
                    .show_ui(ui, |ui| {
                        for (k, label) in modes {
                            ui.selectable_value(&mut st.settings.drop_mode, k.to_string(), label);
                        }
                    });
            });
        });
    }

    fn draw_windows_tab(&mut self, ui: &mut egui::Ui, p: &HubPalette) {
        ui.label(RichText::new("Посадить маскота на открытое окно").size(14.0).strong().color(p.gold));
        ui.add_space(6.0);

        let (dock_status, wins, pinned) = {
            let st = self.shared.lock().unwrap();
            (st.dock_status_text(), st.open_windows.clone(), st.pinned_hwnd)
        };

        card_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(dock_status).color(p.mint).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(soft_btn(p, "🔄 Обновить список")).clicked() {
                        self.shared.lock().unwrap().send_command(HubCommand::RefreshOpenWindows);
                    }
                });
            });
        });

        ui.add_space(6.0);
        list_frame(p).show(ui, |ui| {
            egui::ScrollArea::vertical().max_height(315.0).show(ui, |ui| {
                if wins.is_empty() {
                    ui.label(RichText::new("Открытых окон пока нет.").color(p.text_muted));
                }
                for winfo in &wins {
                    let is_sel = self.selected_win_hwnd == Some(winfo.hwnd);
                    let icon = if pinned == Some(winfo.hwnd) { "🪑" } else { "🪟" };
                    let label = format!("{} {}  ({}×{})", icon, winfo.title, winfo.width(), winfo.height());
                    let resp = ui.selectable_label(is_sel, label);
                    if resp.clicked() {
                        self.selected_win_hwnd = Some(winfo.hwnd);
                    }
                    if resp.double_clicked() {
                        self.shared.lock().unwrap().send_command(HubCommand::SeatOnWindow(
                            winfo.hwnd,
                            winfo.title.clone(),
                        ));
                    }
                }
            });
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.add(accent_btn(p, "🪑 Посадить на окно")).clicked() {
                if let Some(hwnd) = self.selected_win_hwnd {
                    let title = wins
                        .iter()
                        .find(|w| w.hwnd == hwnd)
                        .map(|w| w.title.clone())
                        .unwrap_or_default();
                    self.shared
                        .lock()
                        .unwrap()
                        .send_command(HubCommand::SeatOnWindow(hwnd, title));
                }
            }
            if ui.add(soft_btn(p, "⚡ Авто (активное)")).clicked() {
                self.shared.lock().unwrap().send_command(HubCommand::EnableActiveDock);
            }
            if ui.add(soft_btn(p, "🚶 Слезть с окна")).clicked() {
                self.shared.lock().unwrap().send_command(HubCommand::LeaveWindow);
            }
        });
    }

    fn draw_stomach_tab(&mut self, ui: &mut egui::Ui, p: &HubPalette) {
        ui.label(RichText::new("Желудок маскота (хранилище съеденных файлов)").size(14.0).strong().color(p.gold));
        ui.add_space(6.0);

        let (count, total_bytes, satiety, status_txt, items) = {
            let st = self.shared.lock().unwrap();
            let (c, tb, sat, st_txt) = st.stomach.summary();
            (c, tb, sat, st_txt, st.stomach.items.clone())
        };

        card_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(status_txt).color(p.gold).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{} шт. • {}", count, format_size(total_bytes)))
                            .color(p.text_muted),
                    );
                });
            });
            ui.add_space(4.0);
            ui.add(
                egui::ProgressBar::new(satiety as f32 / 100.0)
                    .text(format!("Сытость: {}%", satiety))
                    .fill(p.accent),
            );
        });

        ui.add_space(6.0);
        list_frame(p).show(ui, |ui| {
            egui::ScrollArea::vertical().max_height(255.0).show(ui, |ui| {
                if items.is_empty() {
                    ui.label(
                        RichText::new("Желудок пуст — перетащи файл на маскота или нажми «Покормить»!")
                            .color(p.text_muted),
                    );
                }
                for it in &items {
                    let sel = self.selected_stomach_id.as_deref() == Some(it.id.as_str());
                    let icon = if it.is_dir { "📁" } else { "📄" };
                    let txt = format!(
                        "{} {} ({}) • {}\n   из: {}",
                        icon,
                        it.name,
                        format_size(it.size_bytes),
                        it.eaten_at,
                        it.original_path
                    );
                    if ui.selectable_label(sel, txt).clicked() {
                        self.selected_stomach_id = Some(it.id.clone());
                    }
                }
            });
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.add(accent_btn(p, "🍽 Покормить файлом...")).clicked() {
                if let Some(files) = rfd::FileDialog::new().pick_files() {
                    let paths: Vec<String> = files
                        .into_iter()
                        .map(|p| p.to_string_lossy().to_string())
                        .collect();
                    self.shared.lock().unwrap().send_command(HubCommand::FeedFiles(paths));
                }
            }
            if ui.add(soft_btn(p, "👁 Открыть файл")).clicked() {
                if let Some(id) = &self.selected_stomach_id {
                    let st = self.shared.lock().unwrap();
                    let _ = st.stomach.open_item(id);
                }
            }
            if ui.add(soft_btn(p, "👅 Выплюнуть обратно")).clicked() {
                if let Some(id) = self.selected_stomach_id.clone() {
                    let mut st = self.shared.lock().unwrap();
                    match st.stomach.spit_out(&id) {
                        Ok(msg) => {
                            st.push_log(&format!("[Желудок] {}", msg));
                            st.send_command(HubCommand::SayMessage("Выплюнул файл обратно!".to_string()));
                        }
                        Err(e) => st.push_log(&format!("[Желудок] {}", e)),
                    }
                    self.selected_stomach_id = None;
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.add(danger_btn(p, "🗑 Переварить (в Корзину)")).clicked() {
                if let Some(id) = self.selected_stomach_id.clone() {
                    let mut st = self.shared.lock().unwrap();
                    match st.stomach.digest(&id) {
                        Ok(msg) => {
                            st.push_log(&format!("[Желудок] {}", msg));
                            st.send_command(HubCommand::SayMessage("Хрум! Отправлено в Корзину.".to_string()));
                        }
                        Err(e) => st.push_log(&format!("[Желудок] {}", e)),
                    }
                    self.selected_stomach_id = None;
                }
            }
            if ui.add(danger_btn(p, "🧹 Переварить всё")).clicked() {
                let mut st = self.shared.lock().unwrap();
                let msg = st.stomach.digest_all();
                st.push_log(&format!("[Желудок] {}", msg));
                st.send_command(HubCommand::SayMessage(msg));
                self.selected_stomach_id = None;
            }
        });
    }

    fn draw_scenarios_tab(&mut self, ui: &mut egui::Ui, p: &HubPalette) {
        ui.label(RichText::new("Сценарии запуска (строго в порядке добавления)").size(14.0).strong().color(p.gold));
        ui.add_space(6.0);

        let mut st = self.shared.lock().unwrap();

        ui.horizontal(|ui| {
            list_frame(p).show(ui, |ui| {
                ui.set_width(505.0);
                ui.set_height(100.0);
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if st.settings.scenarios.is_empty() {
                        ui.label(RichText::new("Пока сценариев нет — нажми «➕ Новый».").color(p.text_muted));
                    }
                    for (idx, sc) in st.settings.scenarios.iter().enumerate() {
                        let hk = sc.hotkey.trim();
                        let n_steps = sc.steps.iter().filter(|s| !s.value.trim().is_empty()).count();
                        let label = if hk.is_empty() {
                            format!("⚡ {} ({} шаг.)", sc.name, n_steps)
                        } else {
                            format!("⚡ {} ({} шаг.)   [{}]", sc.name, n_steps, hk)
                        };
                        if ui.selectable_label(self.selected_scenario_idx == idx, label).clicked() {
                            self.selected_scenario_idx = idx;
                        }
                    }
                });
            });

            ui.vertical(|ui| {
                if ui.add_sized([110.0, 28.0], soft_btn(p, "➕ Новый")).clicked() {
                    let n = st.settings.scenarios.len() + 1;
                    st.settings.scenarios.push(Scenario {
                        name: format!("Сценарий {}", n),
                        hotkey: String::new(),
                        steps: vec![ScenarioStep { value: String::new() }],
                        exe_path: String::new(),
                        url: String::new(),
                    });
                    self.selected_scenario_idx = st.settings.scenarios.len() - 1;
                }
                if ui.add_sized([110.0, 28.0], danger_btn(p, "🗑 Удалить")).clicked() {
                    if self.selected_scenario_idx < st.settings.scenarios.len() {
                        st.settings.scenarios.remove(self.selected_scenario_idx);
                        if self.selected_scenario_idx >= st.settings.scenarios.len() && self.selected_scenario_idx > 0 {
                            self.selected_scenario_idx -= 1;
                        }
                    }
                }
                if ui.add_sized([110.0, 28.0], accent_btn(p, "▶ Запустить")).clicked() {
                    if self.selected_scenario_idx < st.settings.scenarios.len() {
                        save_settings(&st.settings);
                        let idx = self.selected_scenario_idx;
                        st.send_command(HubCommand::RunScenario(idx));
                    }
                }
            });
        });

        ui.add_space(8.0);

        if self.selected_scenario_idx < st.settings.scenarios.len() {
            let idx = self.selected_scenario_idx;
            let sc = &mut st.settings.scenarios[idx];
            if sc.steps.is_empty() {
                sc.steps.push(ScenarioStep { value: String::new() });
            }

            card_frame(p).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Название:");
                    ui.add(egui::TextEdit::singleline(&mut sc.name).desired_width(220.0));
                    ui.label("Хоткей:");
                    let is_cap = self.capturing == Some(CaptureTarget::Scenario(idx));
                    let cap_lbl = if is_cap {
                        "🎙 Нажмите клавиши...".to_string()
                    } else if sc.hotkey.trim().is_empty() {
                        "Задать клавиши".to_string()
                    } else {
                        sc.hotkey.clone()
                    };
                    if ui.add(soft_btn(p, &cap_lbl)).clicked() {
                        self.capturing = if is_cap {
                            None
                        } else {
                            Some(CaptureTarget::Scenario(idx))
                        };
                    }
                    if ui.add(soft_btn(p, "✕")).clicked() {
                        sc.hotkey.clear();
                        if is_cap {
                            self.capturing = None;
                        }
                    }
                });

                ui.add_space(6.0);
                ui.label(
                    RichText::new("Что запускать (1 → 2 → 3 ... нажмите + чтобы добавить ещё, ✕ чтобы убрать):")
                        .size(11.5)
                        .color(p.text_muted),
                );
                ui.add_space(4.0);

                let mut insert_after: Option<usize> = None;
                let mut remove_at: Option<usize> = None;

                egui::ScrollArea::vertical().max_height(215.0).show(ui, |ui| {
                    let len = sc.steps.len();
                    for s_idx in 0..len {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("{}.", s_idx + 1)).color(p.gold).strong());
                            ui.add(
                                egui::TextEdit::singleline(&mut sc.steps[s_idx].value)
                                    .hint_text("Ссылка (https://...) или путь к .exe (Steam, Spotify...)")
                                    .desired_width(430.0),
                            );
                            if ui.add_sized([32.0, 26.0], soft_btn(p, "📁")).clicked() {
                                if let Some(p_file) = rfd::FileDialog::new()
                                    .add_filter("Программы", &["exe", "bat", "cmd", "lnk"])
                                    .pick_file()
                                {
                                    sc.steps[s_idx].value = p_file.to_string_lossy().to_string();
                                }
                            }
                            if ui.add_sized([32.0, 26.0], danger_btn(p, "✕")).clicked() {
                                remove_at = Some(s_idx);
                            }
                            if ui.add_sized([32.0, 26.0], accent_btn(p, "+")).clicked() {
                                insert_after = Some(s_idx);
                            }
                        });
                    }
                });

                if let Some(pos) = remove_at {
                    if sc.steps.len() <= 1 {
                        sc.steps[0].value.clear();
                    } else {
                        sc.steps.remove(pos);
                    }
                }
                if let Some(pos) = insert_after {
                    sc.steps.insert(pos + 1, ScenarioStep { value: String::new() });
                }
            });
        }
    }

    fn eval_calc_now(&mut self, record_history: bool) {
        let expr = self.calc_expr.trim().to_string();
        if expr.is_empty() {
            self.calc_result = "0".to_string();
            self.calc_error = None;
            return;
        }
        match evaluate_expression(&expr) {
            Ok(val) => {
                let formatted = format_number(val);
                self.calc_result = formatted.clone();
                self.calc_error = None;
                if record_history {
                    if self
                        .calc_history
                        .first()
                        .map(|h| h.expr == expr && h.result == formatted)
                        != Some(true)
                    {
                        self.calc_history.insert(
                            0,
                            CalcHistoryEntry {
                                expr,
                                result: formatted,
                            },
                        );
                        self.calc_history.truncate(20);
                    }
                }
            }
            Err(err) => {
                self.calc_error = Some(err);
            }
        }
    }

    fn draw_calculator_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, p: &HubPalette) {
        ui.label(
            RichText::new("Калькулятор маскота (выражения с клавиатуры или кнопками)")
                .size(14.0)
                .strong()
                .color(p.gold),
        );
        ui.add_space(6.0);

        card_frame(p).show(ui, |ui| {
            let expr_id = ui.make_persistent_id("mascot_calc_input");
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.calc_expr)
                    .id(expr_id)
                    .hint_text("Например: (2500 + 380) * 1.15 или sqrt(144) + 2^5")
                    .font(egui::FontId::monospace(20.0))
                    .desired_width(600.0),
            );
            if self.calc_focus_next {
                resp.request_focus();
                self.calc_focus_next = false;
            }
            if resp.changed() {
                self.eval_calc_now(false);
            }
            let pressed_enter =
                ui.input(|i| i.key_pressed(egui::Key::Enter)) && (resp.has_focus() || !self.calc_expr.trim().is_empty());
            if pressed_enter {
                self.eval_calc_now(true);
                resp.request_focus();
            }

            ui.add_space(6.0);
            list_frame(p).show(ui, |ui| {
                ui.set_min_width(595.0);
                ui.horizontal(|ui| {
                    if let Some(ref err) = self.calc_error {
                        ui.label(RichText::new(format!("⚠ {}", err)).size(15.0).color(p.pink_warn));
                    } else {
                        ui.label(
                            RichText::new(format!("= {}", self.calc_result))
                                .size(28.0)
                                .strong()
                                .color(p.mint),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(accent_btn(p, "💬 Сказать")).clicked() {
                            self.eval_calc_now(true);
                            if self.calc_error.is_none() {
                                let msg = if self.calc_expr.trim().is_empty() {
                                    format!("🧮 = {}", self.calc_result)
                                } else {
                                    format!("🧮 {} = {}", self.calc_expr.trim(), self.calc_result)
                                };
                                self.shared
                                    .lock()
                                    .unwrap()
                                    .send_command(HubCommand::SayMessage(msg));
                            }
                        }
                        if ui.add(soft_btn(p, "📋 Копировать")).clicked() {
                            ctx.copy_text(self.calc_result.clone());
                        }
                    });
                });
            });
        });

        ui.add_space(6.0);

        ui.horizontal(|ui| {
            // Левая часть: клавиатура калькулятора
            card_frame(p).show(ui, |ui| {
                ui.label(RichText::new("Клавиши:").size(11.5).color(p.text_muted));
                let rows: [&[&str]; 5] = [
                    &["C", "(", ")", "⌫", "÷"],
                    &["7", "8", "9", "×", "sqrt("],
                    &["4", "5", "6", "−", "^"],
                    &["1", "2", "3", "+", "%"],
                    &["0", ".", "pi", "=", "sin("],
                ];
                for row in rows {
                    ui.horizontal(|ui| {
                        for &key in row {
                            let sz = Vec2::new(56.0, 34.0);
                            let btn = match key {
                                "=" => accent_btn(p, key),
                                "C" => danger_btn(p, key),
                                _ => soft_btn(p, key),
                            };
                            if ui.add_sized(sz, btn).clicked() {
                                match key {
                                    "C" => {
                                        self.calc_expr.clear();
                                        self.calc_result = "0".to_string();
                                        self.calc_error = None;
                                    }
                                    "⌫" => {
                                        self.calc_expr.pop();
                                        self.eval_calc_now(false);
                                    }
                                    "=" => {
                                        self.eval_calc_now(true);
                                    }
                                    _ => {
                                        self.calc_expr.push_str(key);
                                        self.eval_calc_now(false);
                                    }
                                }
                            }
                        }
                    });
                }
            });

            ui.add_space(6.0);

            // Правая часть: история вычислений
            card_frame(p).show(ui, |ui| {
                ui.set_min_width(275.0);
                ui.set_min_height(210.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("История вычислений:").color(p.gold).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(soft_btn(p, "Очистить")).clicked() {
                            self.calc_history.clear();
                        }
                    });
                });
                ui.label(
                    RichText::new("Поддерживаются +, -, *, /, %, ^, sqrt, sin, cos, tg, ln, log, pi, e")
                        .size(10.5)
                        .color(p.text_muted),
                );
                ui.add_space(4.0);
                list_frame(p).show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(145.0).show(ui, |ui| {
                        if self.calc_history.is_empty() {
                            ui.label(RichText::new("Нажмите Enter или = для записи").color(p.text_muted));
                        }
                        let hist_snap = self.calc_history.clone();
                        for h in hist_snap {
                            let lbl = format!("{} = {}", h.expr, h.result);
                            if ui.selectable_label(false, lbl).clicked() {
                                self.calc_expr = h.expr;
                                self.eval_calc_now(false);
                            }
                        }
                    });
                });
            });
        });
    }

    fn draw_system_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, p: &HubPalette) {
        ui.label(RichText::new("Тема, хоткеи, мониторинг ПК и журнал").size(14.0).strong().color(p.gold));
        ui.add_space(6.0);

        let mut st = self.shared.lock().unwrap();
        let logs: Vec<String> = st.event_log.iter().cloned().collect();

        egui::ScrollArea::vertical().max_height(430.0).show(ui, |ui| {
            card_frame(p).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("🎨 Тема интерфейса и табличек:").strong());
                    let prev_theme = st.settings.theme.clone();
                    ui.radio_value(&mut st.settings.theme, "dark".to_string(), "🌙 Тёмная (чёрная)");
                    ui.radio_value(&mut st.settings.theme, "light".to_string(), "☀ Светлая (белая)");
                    if st.settings.theme != prev_theme {
                        let np = HubPalette::from_theme(&st.settings.theme);
                        self.applied_theme = st.settings.theme.clone();
                        apply_theme_visuals(ctx, &np);
                        save_settings(&st.settings);
                        st.notify_main(WM_SYNC_SETTINGS);
                    }
                });
                ui.add_space(4.0);

                let hk_rows = [
                    ("Хоткей (показать/скрыть):", CaptureTarget::MainToggle, st.settings.hotkey.clone()),
                    ("Хоткей (на активное окно):", CaptureTarget::SitActive, st.settings.hotkey_sit_active.clone()),
                    ("Хоткей (открыть уголок):", CaptureTarget::OpenHub, st.settings.hotkey_hub.clone()),
                ];
                for (lbl, target, current_val) in hk_rows {
                    ui.horizontal(|ui| {
                        ui.label(lbl);
                        let is_cap = self.capturing.as_ref() == Some(&target);
                        let text = if is_cap {
                            "🎙 Нажмите клавиши..."
                        } else if current_val.is_empty() {
                            "Не задано"
                        } else {
                            &current_val
                        };
                        if ui.add(soft_btn(p, text)).clicked() {
                            self.capturing = if is_cap { None } else { Some(target) };
                        }
                    });
                }

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("Пороги:");
                    ui.label("CPU %");
                    ui.add(egui::DragValue::new(&mut st.settings.cpu_panic_threshold).range(10.0..=100.0));
                    ui.label("RAM %");
                    ui.add(egui::DragValue::new(&mut st.settings.ram_tired_threshold).range(20.0..=100.0));
                    ui.label("Диск %");
                    ui.add(egui::DragValue::new(&mut st.settings.disk_tired_threshold).range(20.0..=100.0));
                });
                ui.horizontal(|ui| {
                    ui.label("Опрос системы (мс):");
                    ui.add(egui::DragValue::new(&mut st.settings.resource_poll_ms).range(500..=15000).speed(100.0));
                });

                ui.checkbox(
                    &mut st.settings.context_reactions_enabled,
                    "Реакция на установщики (Curious) и окна паролей (Guard)",
                );
                ui.checkbox(
                    &mut st.settings.archive_watch_enabled,
                    "🔍 Видеть архивы без пароля (RustArch, WinRAR, архиватор Windows)",
                );
                ui.horizontal(|ui| {
                    ui.label("Путь к RustArch.exe:");
                    ui.add(egui::TextEdit::singleline(&mut st.settings.rustarch_path).desired_width(370.0));
                    if ui.add_sized([32.0, 26.0], soft_btn(p, "📁")).clicked() {
                        if let Some(file_p) = rfd::FileDialog::new().add_filter("EXE", &["exe"]).pick_file() {
                            st.settings.rustarch_path = file_p.to_string_lossy().to_string();
                        }
                    }
                });
                ui.checkbox(&mut st.settings.reminder_enabled, "Периодические напоминания (Sticky Notes)");
                ui.horizontal(|ui| {
                    ui.label("Интервал (мин):");
                    ui.add(egui::DragValue::new(&mut st.settings.reminder_interval_min).range(1..=240));
                });
                ui.label("Фразы напоминаний (по одной на строку):");
                ui.add(
                    egui::TextEdit::multiline(&mut self.reminders_draft)
                        .desired_rows(3)
                        .desired_width(580.0),
                );
            });

            ui.add_space(6.0);
            ui.label(RichText::new("Последние события:").color(p.text_muted));
            list_frame(p).show(ui, |ui| {
                ui.set_min_width(600.0);
                if logs.is_empty() {
                    ui.label(RichText::new("Событий пока нет.").color(p.text_muted));
                } else {
                    for line in logs.iter().rev().take(25) {
                        ui.label(RichText::new(line).size(11.5));
                    }
                }
            });
        });
    }

    fn draw_cleaner_tab(&mut self, ui: &mut egui::Ui, p: &HubPalette) {
        ui.label(
            RichText::new("Очистка папок и проверка дисков")
                .size(14.0)
                .strong()
                .color(p.gold),
        );
        ui.label(
            RichText::new("Совет: перетащи любую папку или диск (C:\\, D:\\) прямо на маскота, либо выбери ниже:")
                .size(11.5)
                .color(p.text_muted),
        );
        ui.add_space(6.0);

        let (drives, is_scanning, cancel_arc) = {
            let st = self.shared.lock().unwrap();
            (
                st.cleaner_drives.clone(),
                st.scan_report.is_scanning,
                Arc::clone(&st.scan_cancel),
            )
        };

        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for d in &drives {
                    let lbl = format!(
                        "💾 {} ({:.0}% • своб. {})",
                        d.mount.trim_end_matches('\\'),
                        d.used_pct,
                        format_size(d.free_bytes)
                    );
                    let tip = format!(
                        "{}\nЗанято {} из {}",
                        d.name,
                        format_size(d.used_bytes),
                        format_size(d.total_bytes)
                    );
                    if ui
                        .add_enabled(!is_scanning, soft_btn(p, &lbl))
                        .on_hover_text(tip)
                        .clicked()
                    {
                        self.confirm_perm_delete = false;
                        self.shared
                            .lock()
                            .unwrap()
                            .send_command(HubCommand::StartScan(d.mount.clone()));
                    }
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(!is_scanning, accent_btn(p, "📂 Проверить папку...")).clicked() {
                    if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                        self.confirm_perm_delete = false;
                        self.shared
                            .lock()
                            .unwrap()
                            .send_command(HubCommand::StartScan(folder.to_string_lossy().to_string()));
                    }
                }
                if ui
                    .add_enabled(!is_scanning, soft_btn(p, "📍 Папка с маскотом"))
                    .clicked()
                {
                    self.confirm_perm_delete = false;
                    let dir = data_root().to_string_lossy().to_string();
                    self.shared
                        .lock()
                        .unwrap()
                        .send_command(HubCommand::StartScan(dir));
                }
                if is_scanning {
                    if ui.add(danger_btn(p, "✖ Стоп")).clicked() {
                        cancel_arc.store(true, Ordering::Relaxed);
                    }
                } else if ui.add(soft_btn(p, "🔄 Обновить диски")).clicked() {
                    self.shared.lock().unwrap().cleaner_drives = list_mounted_drives();
                }
                if ui.add(soft_btn(p, "📂 Папка списков")).clicked() {
                    let base = desktop_reports_dir();
                    let _ = std::fs::create_dir_all(&base);
                    let _ = open_shell_command("explorer.exe", Some(&base.to_string_lossy()));
                }
            });
            let mut auto_exp = self.shared.lock().unwrap().settings.auto_export_clean_lists;
            if ui
                .checkbox(
                    &mut auto_exp,
                    "📄 Авто-создавать на Рабочем столе папку со списками («Можно удалять» / «Нежелательно» для ИИ)",
                )
                .changed()
            {
                let mut st = self.shared.lock().unwrap();
                st.settings.auto_export_clean_lists = auto_exp;
                save_settings(&st.settings);
            }
        });

        ui.add_space(6.0);

        let report_snap = {
            let st = self.shared.lock().unwrap();
            st.scan_report.clone()
        };

        if report_snap.is_scanning {
            egui::Frame::none()
                .fill(p.bg_card)
                .stroke(Stroke::new(1.0, p.accent))
                .rounding(Rounding::same(10.0))
                .inner_margin(egui::Margin::same(10.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            RichText::new(format!("Анализирую: {}", report_snap.target_path))
                                .color(p.gold)
                                .strong(),
                        );
                    });
                    ui.label(format!(
                        "Проверено: {} файлов • {} папок • объём {}",
                        report_snap.files_scanned,
                        report_snap.dirs_scanned,
                        format_size(report_snap.scanned_bytes)
                    ));
                });
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(120));
            return;
        }

        if !report_snap.has_results {
            list_frame(p).show(ui, |ui| {
                ui.set_min_width(600.0);
                ui.label(
                    RichText::new("Пока ничего не просканировано.")
                        .color(p.text_main)
                        .strong(),
                );
                ui.label(
                    RichText::new(
                        "Нажми на любой диск выше, выбери папку или просто перетащи папку/диск из Проводника на маскота.",
                    )
                    .color(p.text_muted),
                );
            });
            return;
        }

        card_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("📍 {}", report_snap.target_path))
                        .color(p.gold)
                        .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} ф. • {}",
                            report_snap.files_scanned,
                            format_size(report_snap.scanned_bytes)
                        ))
                        .size(11.5)
                        .color(p.text_muted),
                    );
                });
            });
            ui.label(RichText::new(&report_snap.health_verdict).size(12.0));

            if report_snap.disk_total_bytes > 0 {
                let frac = (report_snap.disk_used_bytes as f32
                    / report_snap.disk_total_bytes as f32)
                    .clamp(0.0, 1.0);
                ui.add(
                    egui::ProgressBar::new(frac)
                        .text(format!(
                            "Занято {} из {} (свободно {})",
                            format_size(report_snap.disk_used_bytes),
                            format_size(report_snap.disk_total_bytes),
                            format_size(report_snap.disk_free_bytes)
                        ))
                        .fill(if frac > 0.88 { p.danger_border } else { p.accent }),
                );
            }

            if !report_snap.top_folders.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Топ папок:").size(11.0).color(p.text_muted));
                    for (name, sz) in &report_snap.top_folders {
                        ui.label(
                            RichText::new(format!("📁 {}: {}", name, format_size(*sz)))
                                .size(11.0)
                                .color(p.mint),
                        );
                    }
                });
            }

            if !report_snap.last_action_note.is_empty() {
                ui.label(
                    RichText::new(&report_snap.last_action_note)
                        .size(11.5)
                        .color(p.mint)
                        .strong(),
                );
            }
        });

        ui.add_space(5.0);

        ui.horizontal(|ui| {
            let filters = [
                (0usize, "Все"),
                (1, "Мусор / Temp"),
                (2, "Кэш / Установщики"),
                (3, "Крупные"),
            ];
            for (f_idx, f_lbl) in filters {
                let sel = self.cleaner_filter == f_idx;
                let btn = egui::Button::new(
                    RichText::new(f_lbl).size(11.5).color(if sel { p.accent_fg } else { p.text_main }),
                )
                .fill(if sel { p.gold } else { p.bg_card })
                .rounding(Rounding::same(8.0));
                if ui.add(btn).clicked() {
                    self.cleaner_filter = f_idx;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(soft_btn(p, "☐ Снять")).clicked() {
                    let mut st = self.shared.lock().unwrap();
                    for it in &mut st.scan_report.items {
                        it.selected = false;
                    }
                    self.confirm_perm_delete = false;
                }
                if ui.add(soft_btn(p, "☑ Весь мусор")).clicked() {
                    let mut st = self.shared.lock().unwrap();
                    for it in &mut st.scan_report.items {
                        it.selected = it.category == CleanCategory::SafeJunk;
                    }
                    self.confirm_perm_delete = false;
                }
            });
        });

        ui.add_space(4.0);

        let mut toggle_changes: Vec<(usize, bool)> = Vec::new();
        let mut reveal_path: Option<String> = None;

        list_frame(p).show(ui, |ui| {
            egui::ScrollArea::vertical().max_height(175.0).show(ui, |ui| {
                let mut shown = 0usize;
                for (idx, item) in report_snap.items.iter().enumerate() {
                    let pass = match self.cleaner_filter {
                        1 => item.category == CleanCategory::SafeJunk,
                        2 => matches!(
                            item.category,
                            CleanCategory::BuildCache
                                | CleanCategory::InstallerOrArchive
                                | CleanCategory::DuplicateCopy
                        ),
                        3 => item.category == CleanCategory::LargeFile,
                        _ => true,
                    };
                    if !pass {
                        continue;
                    }
                    shown += 1;
                    let mut chk = item.selected;
                    let icon = if item.is_dir { "📁" } else { "📄" };
                    let cat_color = match item.category {
                        CleanCategory::SafeJunk => p.mint,
                        CleanCategory::BuildCache => p.gold,
                        CleanCategory::InstallerOrArchive => p.accent,
                        CleanCategory::DuplicateCopy => p.blue_info,
                        CleanCategory::LargeFile => p.pink_warn,
                    };

                    ui.horizontal(|ui| {
                        if ui.checkbox(&mut chk, "").changed() {
                            toggle_changes.push((idx, chk));
                        }
                        ui.label(
                            RichText::new(format!("[{}]", item.category.label()))
                                .size(10.5)
                                .color(cat_color),
                        );
                        let lbl = ui.label(
                            RichText::new(format!(
                                "{} {}  ({})",
                                icon,
                                item.name,
                                format_size(item.size_bytes)
                            ))
                            .color(p.text_main)
                            .size(12.0),
                        );
                        lbl.on_hover_text(format!("{}\n{}", item.path, item.reason));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(soft_btn(p, "📂"))
                                .on_hover_text("Показать в проводнике")
                                .clicked()
                            {
                                reveal_path = Some(item.path.clone());
                            }
                            ui.label(RichText::new(&item.reason).size(10.5).color(p.text_muted));
                        });
                    });
                }
                if shown == 0 {
                    ui.label(
                        RichText::new("В этой категории кандидатов нет — отлично!").color(p.text_muted),
                    );
                }
            });
        });

        if !toggle_changes.is_empty() {
            let mut st = self.shared.lock().unwrap();
            for (idx, val) in toggle_changes {
                if let Some(it) = st.scan_report.items.get_mut(idx) {
                    it.selected = val;
                }
            }
            self.confirm_perm_delete = false;
        }
        if let Some(rp) = reveal_path {
            let arg = format!("/select,\"{}\"", rp);
            let _ = open_shell_command("explorer.exe", Some(&arg));
        }

        ui.add_space(6.0);

        let (sel_cnt, sel_bytes) = self.shared.lock().unwrap().scan_report.selected_stats();
        ui.horizontal(|ui| {
            let trash_lbl = format!("🧹 В Корзину ({} шт. • {})", sel_cnt, format_size(sel_bytes));
            if ui.add_enabled(sel_cnt > 0, accent_btn(p, &trash_lbl)).clicked() {
                self.confirm_perm_delete = false;
                let items_snapshot = self.shared.lock().unwrap().scan_report.items.clone();
                let (ok, err, freed, errs, removed) = execute_clean(&items_snapshot, false);
                let mut st = self.shared.lock().unwrap();
                st.scan_report.items.retain(|i| !removed.contains(&i.path));
                let note = if err == 0 {
                    format!("В Корзину отправлено {} шт., освобождено {}!", ok, format_size(freed))
                } else {
                    format!(
                        "В Корзину: {} шт. ({}), ошибок: {} ({})",
                        ok,
                        format_size(freed),
                        err,
                        errs.first().cloned().unwrap_or_default()
                    )
                };
                st.scan_report.last_action_note = note.clone();
                st.cleaner_drives = list_mounted_drives();
                st.push_log(&format!("[Очистка] {}", note));
                st.send_command(HubCommand::SayMessage(format!(
                    "🧹 Очистил {}!",
                    format_size(freed)
                )));
            }

            if ui
                .add_enabled(sel_cnt > 0, soft_btn(p, "🍖 В Желудок"))
                .on_hover_text("Переместить выбранные файлы в Желудок маскота")
                .clicked()
            {
                let file_paths: Vec<String> = {
                    let st = self.shared.lock().unwrap();
                    st.scan_report
                        .items
                        .iter()
                        .filter(|i| i.selected && !i.is_dir)
                        .map(|i| i.path.clone())
                        .collect()
                };
                if !file_paths.is_empty() {
                    let mut st = self.shared.lock().unwrap();
                    let set: std::collections::HashSet<String> =
                        file_paths.iter().cloned().collect();
                    st.scan_report.items.retain(|i| !set.contains(&i.path));
                    st.send_command(HubCommand::FeedFiles(file_paths));
                }
            }

            let perm_lbl = if self.confirm_perm_delete {
                "⚠ ТОЧНО УДАЛИТЬ НАВСЕГДА?"
            } else {
                "🗑 Удалить навсегда"
            };
            if ui.add_enabled(sel_cnt > 0, danger_btn(p, perm_lbl)).clicked() {
                if !self.confirm_perm_delete {
                    self.confirm_perm_delete = true;
                } else {
                    self.confirm_perm_delete = false;
                    let items_snapshot = self.shared.lock().unwrap().scan_report.items.clone();
                    let (ok, err, freed, _, removed) = execute_clean(&items_snapshot, true);
                    let mut st = self.shared.lock().unwrap();
                    st.scan_report.items.retain(|i| !removed.contains(&i.path));
                    let note = format!(
                        "Удалено безвозвратно: {} шт. ({}), ошибок: {}",
                        ok,
                        format_size(freed),
                        err
                    );
                    st.scan_report.last_action_note = note.clone();
                    st.cleaner_drives = list_mounted_drives();
                    st.push_log(&format!("[Очистка] {}", note));
                    st.send_command(HubCommand::SayMessage(format!(
                        "🗑 Удалил {}!",
                        format_size(freed)
                    )));
                }
            }

            if ui
                .add(soft_btn(p, "📄 Список на Раб. стол"))
                .on_hover_text("Сохранить отчёт и списки («Можно удалять» / «Нежелательно» для ИИ) на Рабочий стол")
                .clicked()
            {
                let snap = self.shared.lock().unwrap().scan_report.clone();
                match export_cleanup_lists(&snap, None) {
                    Ok(dir) => {
                        let dir_str = dir.to_string_lossy().to_string();
                        {
                            let mut st = self.shared.lock().unwrap();
                            st.scan_report.exported_dir = dir_str.clone();
                            st.scan_report.last_action_note = format!("Списки сохранены: {}", dir_str);
                            st.push_log(&format!("Сохранены списки очистки: {}", dir_str));
                            st.send_command(HubCommand::SayMessage(
                                "📄 Создал папку со списками на Рабочем столе!".to_string(),
                            ));
                        }
                        let _ = open_shell_command("explorer.exe", Some(&dir_str));
                    }
                    Err(e) => {
                        self.shared
                            .lock()
                            .unwrap()
                            .push_log(&format!("Ошибка сохранения списков: {}", e));
                    }
                }
            }
        });
    }
}
