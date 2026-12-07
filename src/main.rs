#![cfg_attr(not(test), windows_subsystem = "windows")]

mod archive_watcher;
mod assets;
mod bubble;
mod calculator;
mod cleaner;
mod config;
mod hotkeys;
mod hub;
mod overlay;
mod scenarios;
mod shared;
mod state_machine;
mod stomach;
mod system_monitor;
mod window_tracker;

use crate::shared::SharedState;
use std::path::{Path, PathBuf};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

fn enable_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

fn resolve_initial_scan() -> Option<PathBuf> {
    if let Some(arg_dir) = std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .map(PathBuf::from)
        .find(|p| p.is_dir())
    {
        return Some(arg_dir);
    }
    let exe_dir = config::data_root();
    if cleaner::should_auto_scan_exe_dir(&exe_dir) {
        return Some(exe_dir);
    }
    None
}

fn main() {
    enable_dpi_awareness();

    if std::env::args().any(|a| a == "--smoke-test") {
        let mut bank = assets::AssetBank::load_embedded();
        for &skin in assets::SkinId::ALL {
            for &state in state_machine::MascotState::ALL {
                let frame = bank
                    .get_scaled_frame(skin, state, 0, 0.5, false)
                    .expect("missing mascot animation frame");
                assert!(frame.width > 0 && frame.height > 0);
            }
        }
        assert!(Path::new(".").is_dir());
        return;
    }

    let initial_scan = resolve_initial_scan();
    let shared = SharedState::new();
    overlay::run(shared, initial_scan);
}

#[cfg(test)]
mod tests {
    use crate::archive_watcher::check_archive_encryption;
    use crate::assets::{AssetBank, SkinId, NUM_FRAMES};
    use crate::config::{
        migrate_settings, Scenario, ScenarioStep, Settings, OLD_DEFAULT_SCENARIO_NAMES,
    };
    use crate::hotkeys::parse_hotkey;
    use crate::scenarios::is_url_target;
    use crate::state_machine::{MascotState, StateMachine};
    use crate::stomach::{format_size, StomachStorage};
    use std::fs::{self, File};
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
    };
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("pixel_mascot_test_{}_{}", tag, ns));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_embedded_assets_all_skins_and_states() {
        let mut bank = AssetBank::load_embedded();
        assert_eq!(SkinId::ALL.len(), 4);
        assert_eq!(MascotState::ALL.len(), 13);

        for &skin in SkinId::ALL {
            for &state in MascotState::ALL {
                for idx in 0..NUM_FRAMES {
                    let frame = bank
                        .get_scaled_frame(skin, state, idx, 0.5, idx % 2 == 1)
                        .expect("frame must exist");
                    assert!(frame.width >= 24 && frame.height >= 24);
                    assert_eq!(frame.bgra.len(), (frame.width * frame.height * 4) as usize);
                    // Проверяем инвариант premultiplied BGRA
                    for px in frame.bgra.chunks_exact(4) {
                        let a = px[3];
                        assert!(px[0] <= a && px[1] <= a && px[2] <= a);
                    }
                }
            }
        }
    }

    #[test]
    fn test_state_machine_priorities() {
        let mut sm = StateMachine::new();
        assert_eq!(sm.current, MascotState::Idle);

        sm.set_sitting(true);
        assert_eq!(sm.current, MascotState::Sit);

        // Переходное состояние перекрывает Sit
        sm.trigger_transient(MascotState::Guard, 2000);
        assert_eq!(sm.current, MascotState::Guard);

        // Manual override перекрывает всё
        sm.set_manual_override(Some(MascotState::Curious));
        assert_eq!(sm.current, MascotState::Curious);

        // Сброс manual override возвращает к Sit/transient
        sm.set_manual_override(None);
        sm.set_system_flags(true, true, true);
        sm.trigger_transient(MascotState::Idle, 0);
        // По прошествии 0ms transient истек и CPU panic должен победить
        assert_eq!(sm.resolve(), MascotState::Panic);
    }

    #[test]
    fn test_settings_default_and_v4_migration() {
        let def = Settings::default();
        assert!(def.scenarios.is_empty());
        assert!(def.random_skin_on_open);

        let mut old = Settings {
            config_version: 3,
            scenarios: vec![
                Scenario {
                    name: OLD_DEFAULT_SCENARIO_NAMES[0].to_string(),
                    hotkey: "".to_string(),
                    steps: vec![],
                    exe_path: "notepad.exe".to_string(),
                    url: String::new(),
                },
                Scenario {
                    name: "Мой кастом".to_string(),
                    hotkey: "Ctrl+Shift+1".to_string(),
                    steps: vec![ScenarioStep {
                        value: "steam.exe".to_string(),
                    }],
                    exe_path: String::new(),
                    url: String::new(),
                },
            ],
            ..Settings::default()
        };
        assert!(migrate_settings(&mut old));
        assert_eq!(old.config_version, 4);
        assert_eq!(old.scenarios.len(), 1);
        assert_eq!(old.scenarios[0].name, "Мой кастом");
    }

    #[test]
    fn test_scenario_ordered_steps_and_url_detection() {
        assert!(is_url_target("https://twitch.tv"));
        assert!(is_url_target("spotify.com/playlist"));
        assert!(!is_url_target(r"C:\Games\Steam\steam.exe"));
        assert!(!is_url_target(r"C:\Users\User\AppData\Local\Programs\RustArch\RustArch.exe"));

        let sc = Scenario {
            name: "Игровой порядок".to_string(),
            hotkey: "Ctrl+Shift+G".to_string(),
            steps: vec![
                ScenarioStep {
                    value: r"C:\Steam\steam.exe".to_string(),
                },
                ScenarioStep {
                    value: r"C:\Spotify\Spotify.exe".to_string(),
                },
                ScenarioStep {
                    value: "https://qloakcode.dev".to_string(),
                },
            ],
            exe_path: String::new(),
            url: String::new(),
        };
        let ordered = sc.normalized_steps();
        assert_eq!(ordered.len(), 3);
        assert!(ordered[0].value.contains("steam.exe"));
        assert!(ordered[1].value.contains("Spotify.exe"));
        assert!(ordered[2].value.contains("qloakcode.dev"));
    }

    #[test]
    fn test_hotkey_parser() {
        let (mods, vk) = parse_hotkey("Ctrl+Shift+M").unwrap();
        assert_eq!(mods, MOD_NOREPEAT | MOD_CONTROL | MOD_SHIFT);
        assert_eq!(vk, 'M' as u32);

        let (mods2, vk2) = parse_hotkey("Alt+F4").unwrap();
        assert_eq!(mods2, MOD_NOREPEAT | MOD_ALT);
        assert_eq!(vk2, 0x73);

        let (mods3, vk3) = parse_hotkey("Win+Shift+H").unwrap();
        assert_eq!(mods3, MOD_NOREPEAT | MOD_WIN | MOD_SHIFT);
        assert_eq!(vk3, 'H' as u32);

        assert!(parse_hotkey("").is_none());
        assert!(parse_hotkey("Ctrl+Shift").is_none());
    }

    #[test]
    fn test_stomach_eat_and_spit_out() {
        let dir = temp_dir("stomach");
        let src_file = dir.join("snack.txt");
        fs::write(&src_file, b"yummy pixel bytes").unwrap();

        let mut storage = StomachStorage::new();
        let eaten = storage
            .eat_path(src_file.to_str().unwrap(), "chef")
            .expect("eat should succeed");
        assert!(!src_file.exists());
        assert_eq!(eaten.name, "snack.txt");
        assert_eq!(format_size(1024), "1.0 КБ");

        let msg = storage.spit_out(&eaten.id).expect("spit_out should succeed");
        assert!(msg.contains("Выплюнул обратно"));
        assert!(src_file.exists());
        assert_eq!(fs::read(&src_file).unwrap(), b"yummy pixel bytes");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_archive_encryption_detection() {
        let dir = temp_dir("arch");
        let plain_zip = dir.join("plain.zip");
        {
            let f = File::create(&plain_zip).unwrap();
            let mut zw = ZipWriter::new(f);
            zw.start_file("hello.txt", SimpleFileOptions::default()).unwrap();
            zw.write_all(b"secret without password").unwrap();
            zw.finish().unwrap();
        }
        assert_eq!(check_archive_encryption(&plain_zip), Some(false));

        let plain_7z = dir.join("plain.7z");
        {
            let mut data = vec![0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C];
            data.extend_from_slice(&[0u8; 32]);
            fs::write(&plain_7z, &data).unwrap();
        }
        assert_eq!(check_archive_encryption(&plain_7z), Some(false));

        let aes_7z = dir.join("locked.7z");
        {
            let mut data = vec![0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C];
            data.extend_from_slice(&[0x06, 0xF1, 0x07, 0x01]); // AES-256 SHA-256 7z coder ID
            data.extend_from_slice(&[0u8; 32]);
            fs::write(&aes_7z, &data).unwrap();
        }
        assert_eq!(check_archive_encryption(&aes_7z), Some(true));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cleaner_drive_and_auto_scan_detection() {
        use crate::cleaner::{is_drive_root, should_auto_scan_exe_dir};
        use std::path::Path;

        assert!(is_drive_root(Path::new(r"C:\")));
        assert!(is_drive_root(Path::new(r"D:\")));
        assert!(is_drive_root(Path::new("E:")));
        assert!(!is_drive_root(Path::new(r"C:\Users\User")));

        assert!(!should_auto_scan_exe_dir(Path::new(r"C:\")));
        assert!(!should_auto_scan_exe_dir(Path::new(r"C:\Users\User\Desktop\maskotPC")));
        assert!(!should_auto_scan_exe_dir(Path::new(
            r"C:\Users\User\Desktop\Mascot_App_Rust\target\release"
        )));
        assert!(should_auto_scan_exe_dir(Path::new(r"D:\")));
        assert!(should_auto_scan_exe_dir(Path::new(r"D:\RandomTrashFolder")));
    }

    #[test]
    fn test_cleaner_scan_and_safe_cleanup() {
        use crate::cleaner::{execute_clean, scan_target, CleanCategory};
        use std::sync::atomic::AtomicBool;

        let dir = temp_dir("cleaner");
        let tmp_file = dir.join("old_temp.tmp");
        let empty_file = dir.join("zero.txt");
        let keep_file = dir.join("important_doc.txt");
        let copy_file = dir.join("video (1).mp4");

        fs::write(&tmp_file, vec![b'A'; 4096]).unwrap();
        fs::write(&empty_file, b"").unwrap();
        fs::write(&keep_file, b"keep this user file!").unwrap();
        fs::write(&copy_file, vec![b'B'; 1_200_000]).unwrap();

        let sub = dir.join("NestedCache");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("Thumbs.db"), vec![1u8; 512]).unwrap();

        let cancel = AtomicBool::new(false);
        let report = scan_target(&dir, &cancel, |_| {});

        assert!(report.has_results);
        assert_eq!(report.files_scanned, 5);
        assert!(report.safe_junk_bytes() >= 4096 + 512);
        assert!(report
            .items
            .iter()
            .any(|i| i.name == "old_temp.tmp" && i.category == CleanCategory::SafeJunk && i.selected));
        assert!(report
            .items
            .iter()
            .any(|i| i.name == "zero.txt" && i.category == CleanCategory::SafeJunk && i.selected));
        assert!(report
            .items
            .iter()
            .any(|i| i.name == "Thumbs.db" && i.category == CleanCategory::SafeJunk && i.selected));
        assert!(report
            .items
            .iter()
            .any(|i| i.name == "video (1).mp4"
                && i.category == CleanCategory::DuplicateCopy
                && !i.selected));
        assert!(!report.items.iter().any(|i| i.name == "important_doc.txt"));

        // Удаляем выбранный безопасный мусор (permanent=true только для unit-теста во временной папке)
        let (ok, err, freed, _, _) = execute_clean(&report.items, true);
        assert_eq!(err, 0);
        assert_eq!(ok, 3);
        assert!(freed >= 4096 + 512);
        assert!(!tmp_file.exists());
        assert!(!empty_file.exists());
        assert!(keep_file.exists());
        assert!(copy_file.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cleaner_export_desktop_lists() {
        use crate::cleaner::{export_cleanup_lists, scan_target};
        use std::sync::atomic::AtomicBool;

        let dir = temp_dir("export_scan");
        let out_base = temp_dir("export_out");

        fs::write(dir.join("junk.tmp"), vec![b'x'; 2048]).unwrap();
        File::create(dir.join("big_video.mkv"))
            .unwrap()
            .set_len(55 * 1024 * 1024)
            .unwrap();

        let cancel = AtomicBool::new(false);
        let report = scan_target(&dir, &cancel, |_| {});
        let report_folder = export_cleanup_lists(&report, Some(&out_base))
            .expect("export_cleanup_lists must create folder");

        let md = report_folder.join("ДЛЯ_ИИ_ПОЛНЫЙ_ОТЧЁТ.md");
        let del = report_folder.join("МОЖНО_УДАЛЯТЬ.txt");
        let keep = report_folder.join("НЕЖЕЛАТЕЛЬНО_УДАЛЯТЬ.txt");
        let js = report_folder.join("ОТЧЁТ_СТРУКТУРА.json");

        assert!(md.exists());
        assert!(del.exists());
        assert!(keep.exists());
        assert!(js.exists());

        let md_txt = fs::read_to_string(&md).unwrap();
        let del_txt = fs::read_to_string(&del).unwrap();
        let keep_txt = fs::read_to_string(&keep).unwrap();

        assert!(md_txt.contains("РАЗДЕЛ 1: МОЖНО УДАЛЯТЬ"));
        assert!(md_txt.contains("РАЗДЕЛ 3: НЕЖЕЛАТЕЛЬНО УДАЛЯТЬ"));
        assert!(del_txt.contains("junk.tmp"));
        assert!(keep_txt.contains("big_video.mkv"));

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&out_base);
    }

    #[test]
    fn test_calculator_math_and_russian_comma() {
        use crate::calculator::{evaluate_expression, format_number};

        assert_eq!(format_number(evaluate_expression("2 + 2 * 2").unwrap()), "6");
        assert_eq!(format_number(evaluate_expression("(2,5 + 1,5) × 3").unwrap()), "12");
        assert_eq!(format_number(evaluate_expression("sqrt(144) + 2^5").unwrap()), "44");
        assert_eq!(format_number(evaluate_expression("200 * 15%").unwrap()), "30");
        assert_eq!(format_number(evaluate_expression("10 % 3").unwrap()), "1");
        assert!(evaluate_expression("5 / 0").is_err());
        assert!(evaluate_expression("sqrt(-4)").is_err());
        assert!(evaluate_expression("").is_err());
    }
}
