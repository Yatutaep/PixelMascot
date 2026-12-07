//! Менеджер конфигурации приложения (чтение и запись config/settings.json).

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const OLD_DEFAULT_SCENARIO_NAMES: &[&str] = &[
    "Кино",
    "Работа / Заметки",
    "Поиск и Документация",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Position {
    pub x: i32,
    pub y: i32,
}

impl Default for Position {
    fn default() -> Self {
        Self { x: 420, y: 240 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScenarioStep {
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Scenario {
    pub name: String,
    #[serde(default)]
    pub hotkey: String,
    #[serde(default)]
    pub steps: Vec<ScenarioStep>,
    // Поля совместимости со старым форматом
    #[serde(default, skip_serializing)]
    pub exe_path: String,
    #[serde(default, skip_serializing)]
    pub url: String,
}

impl Scenario {
    pub fn normalized_steps(&self) -> Vec<ScenarioStep> {
        if !self.steps.is_empty() {
            return self
                .steps
                .iter()
                .filter(|s| !s.value.trim().is_empty())
                .map(|s| ScenarioStep {
                    value: s.value.trim().to_string(),
                })
                .collect();
        }
        let mut out = Vec::new();
        if !self.exe_path.trim().is_empty() {
            out.push(ScenarioStep {
                value: self.exe_path.trim().to_string(),
            });
        }
        if !self.url.trim().is_empty() {
            out.push(ScenarioStep {
                value: self.url.trim().to_string(),
            });
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub config_version: u32,
    pub skin: String,
    pub theme: String, // dark | light
    pub random_skin_on_open: bool,
    pub scale: f32,
    pub opacity: f32,
    pub always_on_top: bool,
    pub dock_to_active_window: bool,
    pub walk_enabled: bool,
    pub context_reactions_enabled: bool,
    pub archive_watch_enabled: bool,
    pub auto_export_clean_lists: bool,
    pub rustarch_path: String,
    pub hotkey: String,
    pub hotkey_sit_active: String,
    pub hotkey_hub: String,
    pub drop_mode: String, // eat | ask | log_only | trash | launch
    pub cpu_panic_threshold: f32,
    pub ram_tired_threshold: f32,
    pub disk_tired_threshold: f32,
    pub resource_poll_ms: u64,
    pub reminder_enabled: bool,
    pub reminder_interval_min: u32,
    pub reminders: Vec<String>,
    pub sticky_note: String,
    pub position: Position,
    pub scenarios: Vec<Scenario>,
}

fn default_rustarch_path() -> String {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return Path::new(&local)
            .join("Programs")
            .join("RustArch")
            .join("RustArch.exe")
            .to_string_lossy()
            .to_string();
    }
    r"C:\Program Files\RustArch\RustArch.exe".to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            config_version: 4,
            skin: "chef".to_string(),
            theme: "dark".to_string(),
            random_skin_on_open: true,
            scale: 0.62,
            opacity: 1.0,
            always_on_top: true,
            dock_to_active_window: false,
            walk_enabled: true,
            context_reactions_enabled: true,
            archive_watch_enabled: true,
            auto_export_clean_lists: true,
            rustarch_path: default_rustarch_path(),
            hotkey: "Ctrl+Shift+M".to_string(),
            hotkey_sit_active: "Ctrl+Shift+W".to_string(),
            hotkey_hub: "Ctrl+Shift+H".to_string(),
            drop_mode: "eat".to_string(),
            cpu_panic_threshold: 85.0,
            ram_tired_threshold: 90.0,
            disk_tired_threshold: 90.0,
            resource_poll_ms: 1500,
            reminder_enabled: true,
            reminder_interval_min: 30,
            reminders: vec![
                "Попей воды!".to_string(),
                "Спину выпрями!".to_string(),
                "Дай глазам отдохнуть 20 секунд!".to_string(),
            ],
            sticky_note: String::new(),
            position: Position::default(),
            scenarios: Vec::new(),
        }
    }
}

/// Возвращает каталог для хранения настроек и желудка (portable рядом с .exe или %APPDATA%\PixelMascot).
pub fn data_root() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // Если запускаем из target\release во время отладки — смотрим на portable, но поддерживаем запись
            let cfg_dir = dir.join("config");
            if fs::create_dir_all(&cfg_dir).is_ok() {
                let probe = cfg_dir.join(".write_test");
                if fs::write(&probe, b"ok").is_ok() {
                    let _ = fs::remove_file(&probe);
                    return dir.to_path_buf();
                }
            }
        }
    }
    let appdata = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    let fallback = Path::new(&appdata).join("PixelMascot");
    let _ = fs::create_dir_all(&fallback);
    fallback
}

pub fn settings_path() -> PathBuf {
    data_root().join("config").join("settings.json")
}

pub fn migrate_settings(s: &mut Settings) -> bool {
    let mut changed = false;
    if s.config_version < 4 {
        if s.config_version < 2 && (s.scale - 1.0).abs() < 0.01 {
            s.scale = 0.62;
        }
        if s.config_version < 2 && s.drop_mode == "ask" {
            s.drop_mode = "eat".to_string();
        }
        s.dock_to_active_window = false;
        s.scenarios
            .retain(|sc| !OLD_DEFAULT_SCENARIO_NAMES.contains(&sc.name.as_str()));
        for sc in &mut s.scenarios {
            sc.steps = sc.normalized_steps();
        }
        s.config_version = 4;
        changed = true;
    }
    s.scale = s.scale.clamp(0.35, 1.80);
    s.opacity = s.opacity.clamp(0.25, 1.0);
    changed
}

pub fn load_settings() -> Settings {
    let path = settings_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    if !path.exists() {
        let def = Settings::default();
        save_settings(&def);
        return def;
    }

    match fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<Settings>(&text) {
            Ok(mut s) => {
                if migrate_settings(&mut s) {
                    save_settings(&s);
                }
                s
            }
            Err(_) => {
                let def = Settings::default();
                save_settings(&def);
                def
            }
        },
        Err(_) => {
            let def = Settings::default();
            save_settings(&def);
            def
        }
    }
}

pub fn save_settings(settings: &Settings) {
    let path = settings_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(settings) {
        let _ = fs::write(path, json);
    }
}
