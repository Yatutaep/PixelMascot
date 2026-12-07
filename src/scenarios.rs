//! Интеграция с ОС: запуск .exe, файлов, URL и многошаговых сценариев по порядку.

use std::path::Path;
use windows::core::{w, PCWSTR};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_url_target(value: &str) -> bool {
    let cleaned = value.trim().trim_matches('"');
    let low = cleaned.to_lowercase();
    if low.starts_with("http://") || low.starts_with("https://") || low.starts_with("www.") {
        return true;
    }
    if cleaned.contains('\\') || (cleaned.len() >= 2 && cleaned.as_bytes()[1] == b':') {
        return false;
    }
    if [".exe", ".bat", ".cmd", ".lnk", ".msi"]
        .iter()
        .any(|ext| low.ends_with(ext))
    {
        return false;
    }
    if Path::new(cleaned).exists() {
        return false;
    }
    // Простая проверка домена вида example.com/path
    if let Some(dot_pos) = cleaned.find('.') {
        let before = &cleaned[..dot_pos];
        let after = cleaned[dot_pos + 1..].split('/').next().unwrap_or("");
        return !before.is_empty()
            && !before.contains(' ')
            && after.len() >= 2
            && after.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    }
    false
}

pub fn launch_path(target_path: &str) -> Result<String, String> {
    let cleaned = target_path.trim().trim_matches('"');
    if cleaned.is_empty() {
        return Err("Пустой путь для запуска.".to_string());
    }
    let wide = to_wide_null(cleaned);
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) > 32 {
        Ok(format!("Запущено: {}", cleaned))
    } else {
        Err(format!("Не удалось запустить {} (код {:?})", cleaned, res.0))
    }
}

pub fn open_url(url: &str) -> Result<String, String> {
    let mut cleaned = url.trim().to_string();
    if cleaned.is_empty() {
        return Err("Пустой URL.".to_string());
    }
    if !cleaned.contains("://") {
        cleaned = format!("https://{}", cleaned);
    }
    let wide = to_wide_null(&cleaned);
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) > 32 {
        Ok(format!("Открыта ссылка: {}", cleaned))
    } else {
        Err(format!("Не удалось открыть ссылку {}", cleaned))
    }
}

pub fn run_step(value: &str) -> Result<String, String> {
    let cleaned = value.trim();
    if cleaned.is_empty() {
        return Err("Пустой шаг.".to_string());
    }
    if is_url_target(cleaned) {
        open_url(cleaned)
    } else {
        launch_path(cleaned)
    }
}

pub fn open_shell_command(file: &str, args: Option<&str>) -> Result<(), String> {
    let f_wide = to_wide_null(file);
    let a_wide = args.map(to_wide_null);
    let a_ptr = a_wide.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr()));
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(f_wide.as_ptr()),
            a_ptr,
            None,
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) > 32 {
        Ok(())
    } else {
        Err(format!("Ошибка запуска {}", file))
    }
}
