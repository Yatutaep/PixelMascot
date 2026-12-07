//! Анализатор дисков и очистка папок на чистом Rust.

use crate::shared::{HubCommand, SharedState};
use crate::stomach::format_size;
use chrono::Local;
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use sysinfo::Disks;
use windows::Win32::UI::Shell::{SHGetFolderPathW, CSIDL_DESKTOPDIRECTORY};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanCategory {
    SafeJunk,
    BuildCache,
    InstallerOrArchive,
    DuplicateCopy,
    LargeFile,
}

impl CleanCategory {
    pub fn label(self) -> &'static str {
        match self {
            CleanCategory::SafeJunk => "Мусор / Временные",
            CleanCategory::BuildCache => "Кэш сборки",
            CleanCategory::InstallerOrArchive => "Установщик / Архив",
            CleanCategory::DuplicateCopy => "Похоже на копию",
            CleanCategory::LargeFile => "Крупный файл",
        }
    }

    pub fn is_safe_default(self) -> bool {
        matches!(self, CleanCategory::SafeJunk)
    }
}

#[derive(Debug, Clone)]
pub struct CleanCandidate {
    pub path: String,
    pub name: String,
    pub size_bytes: u64,
    pub is_dir: bool,
    pub category: CleanCategory,
    pub reason: String,
    pub selected: bool,
}

#[derive(Debug, Clone)]
pub struct DriveSummary {
    pub mount: String,
    pub name: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub used_bytes: u64,
    pub used_pct: f32,
}

#[derive(Debug, Clone, Default)]
pub struct ScanReport {
    pub is_scanning: bool,
    pub has_results: bool,
    pub target_path: String,
    pub is_disk_scan: bool,
    pub files_scanned: usize,
    pub dirs_scanned: usize,
    pub scanned_bytes: u64,
    pub disk_total_bytes: u64,
    pub disk_free_bytes: u64,
    pub disk_used_bytes: u64,
    pub items: Vec<CleanCandidate>,
    pub top_folders: Vec<(String, u64)>,
    pub health_verdict: String,
    pub last_action_note: String,
    pub exported_dir: String,
}

impl ScanReport {
    pub fn selected_stats(&self) -> (usize, u64) {
        let mut cnt = 0usize;
        let mut bytes = 0u64;
        for it in &self.items {
            if it.selected {
                cnt += 1;
                bytes += it.size_bytes;
            }
        }
        (cnt, bytes)
    }

    pub fn safe_junk_bytes(&self) -> u64 {
        self.items
            .iter()
            .filter(|i| i.category == CleanCategory::SafeJunk)
            .map(|i| i.size_bytes)
            .sum()
    }

    pub fn total_reclaimable_bytes(&self) -> u64 {
        self.items.iter().map(|i| i.size_bytes).sum()
    }
}

pub fn is_drive_root(path: &Path) -> bool {
    let s = path.to_string_lossy();
    let trimmed = s.trim_end_matches(['\\', '/']);
    trimmed.len() == 2 && trimmed.as_bytes().get(1) == Some(&b':')
}

/// Проверяет, «закинули» ли маскота (PixelMascot.exe) в постороннюю папку или корень доп. диска,
/// чтобы автоматически предложить проверку и показать отчёт.
pub fn should_auto_scan_exe_dir(exe_dir: &Path) -> bool {
    let norm = exe_dir.to_string_lossy().to_lowercase();
    if norm.trim().is_empty() {
        return false;
    }
    // Не автозапускаем сканирование в системных, домашних и сборочных папках
    if norm.contains("\\target\\debug") || norm.contains("\\target\\release") {
        return false;
    }
    let trimmed = norm.trim_end_matches(['\\', '/']);
    if trimmed == "c:" {
        return false;
    }
    if is_drive_root(exe_dir) {
        return true;
    }
    let last_name = exe_dir
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();

    let protected_names = [
        "maskotpc",
        "mascot_app_rust",
        "desktop",
        "downloads",
        "documents",
        "windows",
        "system32",
        "program files",
        "program files (x86)",
        "programdata",
        "appdata",
    ];
    if protected_names.iter().any(|p| last_name == *p) {
        return false;
    }
    if norm.contains("\\windows") || norm.contains("\\program files") {
        return false;
    }
    true
}

pub fn list_mounted_drives() -> Vec<DriveSummary> {
    let disks = Disks::new_with_refreshed_list();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for d in disks.list() {
        let mount = d.mount_point().to_string_lossy().to_string();
        if !seen.insert(mount.to_lowercase()) {
            continue;
        }
        let total = d.total_space();
        if total == 0 {
            continue;
        }
        let free = d.available_space();
        let used = total.saturating_sub(free);
        let used_pct = (used as f32 / total as f32) * 100.0;
        let label = d.name().to_string_lossy().trim().to_string();
        let name = if label.is_empty() {
            mount.clone()
        } else {
            format!("{} ({})", mount.trim_end_matches('\\'), label)
        };
        out.push(DriveSummary {
            mount,
            name,
            total_bytes: total,
            free_bytes: free,
            used_bytes: used,
            used_pct,
        });
    }
    out.sort_by(|a, b| a.mount.cmp(&b.mount));
    out
}

pub fn disk_space_for_path(path: &Path) -> Option<(u64, u64, u64)> {
    let target = path.to_string_lossy().to_lowercase();
    let disks = Disks::new_with_refreshed_list();
    let mut best: Option<(usize, u64, u64, u64)> = None;
    for d in disks.list() {
        let mp = d.mount_point().to_string_lossy().to_lowercase();
        if target.starts_with(&mp) {
            let total = d.total_space();
            let free = d.available_space();
            let used = total.saturating_sub(free);
            if best.map(|b| mp.len() > b.0).unwrap_or(true) {
                best = Some((mp.len(), total, free, used));
            }
        }
    }
    best.map(|(_, t, f, u)| (t, f, u))
}

fn should_skip_dir(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_lowercase();
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();

    matches!(
        name.as_str(),
        "$recycle.bin"
            | "system volume information"
            | "recovery"
            | "$windows.~bt"
            | "$windows.~ws"
            | "winsxs"
            | "servicing"
            | ".git"
            | "stomach"
    ) || lower.ends_with(":\\windows\\system32")
        || lower.ends_with(":\\windows\\syswow64")
        || lower.ends_with(":\\programdata\\microsoft\\windows defender")
}

fn classify_cache_dir(dir_name_lower: &str) -> Option<(&'static str, CleanCategory, &'static str)> {
    match dir_name_lower {
        "__pycache__" | ".pytest_cache" | ".mypy_cache" | ".ruff_cache" => {
            Some(("Кэш компиляции/линтера", CleanCategory::BuildCache, "Можно безопасно пересоздать"))
        }
        "node_modules" => Some((
            "Зависимости Node.js (node_modules)",
            CleanCategory::BuildCache,
            "Восстанавливается через npm/pnpm install",
        )),
        "crashdumps" | "shadercache" | "gpucache" | "code cache" | "dawncache" => Some((
            "Кэш / дампы сбоев",
            CleanCategory::SafeJunk,
            "Безопасный системный или браузерный кэш",
        )),
        "target" => Some((
            "Папка сборки Rust (target)",
            CleanCategory::BuildCache,
            "Промежуточные файлы cargo build",
        )),
        _ => None,
    }
}

fn classify_file(path: &Path, size: u64) -> Option<(CleanCategory, String)> {
    let name = path.file_name()?.to_string_lossy().to_string();
    let lower = name.to_lowercase();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();

    // Исключаем сам бинарник и конфиги маскота
    if lower == "pixelmascot.exe" || lower == "settings.json" || lower == "stomach_index.json" {
        return None;
    }

    // 1) Безопасный мусор
    if lower == "thumbs.db" || lower == ".ds_store" || lower.starts_with("~$") {
        return Some((
            CleanCategory::SafeJunk,
            "Служебный временный файл оболочки/офиса".to_string(),
        ));
    }
    if matches!(
        ext.as_str(),
        "tmp" | "temp" | "bak" | "old" | "dmp" | "chk" | "crdownload" | "part" | "etl"
    ) {
        return Some((
            CleanCategory::SafeJunk,
            format!("Временный / незавершённый файл (.{})", ext),
        ));
    }
    if ext == "log" && size >= 64 * 1024 {
        return Some((
            CleanCategory::SafeJunk,
            format!("Крупный журнал логов ({})", format_size(size)),
        ));
    }
    if size == 0 {
        return Some((
            CleanCategory::SafeJunk,
            "Пустой файл нулевого размера (0 Б)".to_string(),
        ));
    }

    // 2) Установщики и крупные архивы
    let looks_installer = (ext == "exe" || ext == "msi" || ext == "msix")
        && size >= 8 * 1024 * 1024
        && ["setup", "install", "installer", "redist", "update", "vcredist"]
            .iter()
            .any(|k| lower.contains(k));
    if looks_installer {
        return Some((
            CleanCategory::InstallerOrArchive,
            "Установщик — обычно больше не нужен после установки".to_string(),
        ));
    }
    if matches!(ext.as_str(), "iso" | "img" | "cab" | "zip" | "7z" | "rar") && size >= 15 * 1024 * 1024 {
        return Some((
            CleanCategory::InstallerOrArchive,
            format!("Крупный архив/образ (.{})", ext),
        ));
    }

    // 3) Дубликаты/копии скачиваний вида `file (1).ext` или `- копия`
    if size >= 1024 * 1024
        && (lower.contains(" (1).")
            || lower.contains(" (2).")
            || lower.contains(" - копия")
            || lower.contains(" - copy"))
    {
        return Some((
            CleanCategory::DuplicateCopy,
            "Похоже на повторно скачанную копию файла".to_string(),
        ));
    }

    // 4) Крупные файлы (> 50 МБ)
    if size >= 50 * 1024 * 1024 {
        return Some((
            CleanCategory::LargeFile,
            format!("Занимает много места ({})", format_size(size)),
        ));
    }

    None
}

fn dir_size_limited(dir: &Path, cancel: &AtomicBool, max_entries: usize) -> (u64, usize) {
    let mut total = 0u64;
    let mut files = 0usize;
    let mut stack = vec![dir.to_path_buf()];
    let mut visited = 0usize;

    while let Some(cur) = stack.pop() {
        if cancel.load(Ordering::Relaxed) || visited > max_entries {
            break;
        }
        let Ok(rd) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in rd.flatten() {
            visited += 1;
            if visited > max_entries || cancel.load(Ordering::Relaxed) {
                break;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file() {
                files += 1;
                if let Ok(m) = entry.metadata() {
                    total += m.len();
                }
            }
        }
    }
    (total, files)
}

/// Выполняет синхронный скан папки или диска с обновлением прогресса и отчёта.
pub fn scan_target(
    target: &Path,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(&ScanReport),
) -> ScanReport {
    let is_disk = is_drive_root(target);
    let (disk_total, disk_free, disk_used) = disk_space_for_path(target).unwrap_or((0, 0, 0));

    let mut report = ScanReport {
        is_scanning: true,
        has_results: false,
        target_path: target.to_string_lossy().to_string(),
        is_disk_scan: is_disk,
        disk_total_bytes: disk_total,
        disk_free_bytes: disk_free,
        disk_used_bytes: disk_used,
        health_verdict: if is_disk {
            "Проверяю диск...".to_string()
        } else {
            "Сканирую папку...".to_string()
        },
        ..Default::default()
    };

    if !target.exists() || !target.is_dir() {
        report.is_scanning = false;
        report.health_verdict = format!("Путь не найден: {}", target.display());
        return report;
    }

    // Определяем прямые подпапки для расчёта "Топ-5 самых тяжёлых папок"
    let mut top_child_sizes: Vec<(String, u64)> = Vec::new();
    let root_comp_count = target.components().count();

    let max_total_entries = if is_disk { 250_000usize } else { 120_000usize };
    let mut stack: Vec<(PathBuf, usize)> = vec![(target.to_path_buf(), 0)];
    let mut last_emit = Instant::now();
    let mut child_accum: std::collections::HashMap<PathBuf, u64> = std::collections::HashMap::new();
    let mut direct_children: Vec<PathBuf> = Vec::new();

    if let Ok(rd) = fs::read_dir(target) {
        for entry in rd.flatten() {
            if let Ok(ft) = entry.file_type() {
                if ft.is_dir() && !ft.is_symlink() && !should_skip_dir(&entry.path()) {
                    direct_children.push(entry.path());
                    child_accum.insert(entry.path(), 0);
                }
            }
        }
    }

    let mut visited_entries = 0usize;
    let mut candidates: Vec<CleanCandidate> = Vec::new();

    while let Some((dir, depth)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) || visited_entries >= max_total_entries {
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        report.dirs_scanned += 1;

        for entry in rd.flatten() {
            if cancel.load(Ordering::Relaxed) || visited_entries >= max_total_entries {
                break;
            }
            visited_entries += 1;
            let p = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }

            if ft.is_dir() {
                if should_skip_dir(&p) {
                    continue;
                }
                let lower_name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|s| s.to_lowercase())
                    .unwrap_or_default();

                // Проверяем кэш-папки целиком (чтобы не дробить node_modules на тысячи файлов)
                if let Some((title, cat, reason)) = classify_cache_dir(&lower_name) {
                    let (sz, cnt) = dir_size_limited(&p, cancel, 25_000);
                    report.files_scanned += cnt;
                    report.scanned_bytes += sz;
                    if let Some(top_bucket) = find_top_child(&p, root_comp_count, &child_accum) {
                        if let Some(acc) = child_accum.get_mut(&top_bucket) {
                            *acc += sz;
                        }
                    }
                    if sz >= 256 * 1024 || cat == CleanCategory::SafeJunk {
                        candidates.push(CleanCandidate {
                            path: p.to_string_lossy().to_string(),
                            name: format!("{} ({} ф.)", p.file_name().unwrap_or_default().to_string_lossy(), cnt),
                            size_bytes: sz,
                            is_dir: true,
                            category: cat,
                            reason: format!("{}: {}", title, reason),
                            selected: cat.is_safe_default(),
                        });
                    }
                    continue;
                }

                // Не уходим слишком глубоко в Windows/AppData если это скан всего диска
                let max_depth = if is_disk { 10 } else { 18 };
                if depth < max_depth {
                    stack.push((p, depth + 1));
                }
            } else if ft.is_file() {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                report.files_scanned += 1;
                report.scanned_bytes += size;

                if let Some(top_bucket) = find_top_child(&p, root_comp_count, &child_accum) {
                    if let Some(acc) = child_accum.get_mut(&top_bucket) {
                        *acc += size;
                    }
                }

                if let Some((cat, reason)) = classify_file(&p, size) {
                    let name = p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("file")
                        .to_string();
                    candidates.push(CleanCandidate {
                        path: p.to_string_lossy().to_string(),
                        name,
                        size_bytes: size,
                        is_dir: false,
                        category: cat,
                        reason,
                        selected: cat.is_safe_default(),
                    });
                }
            }

            if last_emit.elapsed().as_millis() >= 150 {
                last_emit = Instant::now();
                on_progress(&report);
            }
        }
    }

    // Сортируем кандидатов: сначала SafeJunk по убыванию размера, затем остальные по убыванию размера
    candidates.sort_by(|a, b| {
        let a_safe = a.category == CleanCategory::SafeJunk;
        let b_safe = b.category == CleanCategory::SafeJunk;
        b_safe
            .cmp(&a_safe)
            .then_with(|| b.size_bytes.cmp(&a.size_bytes))
    });
    candidates.truncate(350);

    for (folder, sz) in child_accum {
        if sz > 0 {
            let lbl = folder
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("folder")
                .to_string();
            top_child_sizes.push((lbl, sz));
        }
    }
    top_child_sizes.sort_by(|a, b| b.1.cmp(&a.1));
    top_child_sizes.truncate(5);

    report.items = candidates;
    report.top_folders = top_child_sizes;
    report.is_scanning = false;
    report.has_results = true;

    let safe_sz = report.safe_junk_bytes();
    let total_rec = report.total_reclaimable_bytes();
    let canceled = cancel.load(Ordering::Relaxed);

    report.health_verdict = if canceled {
        format!(
            "Проверка остановлена досрочно (найдено {} к очистке).",
            format_size(total_rec)
        )
    } else if is_disk && disk_total > 0 {
        let pct = (disk_used as f32 / disk_total as f32) * 100.0;
        if pct >= 88.0 {
            format!(
                "Диск почти заполнен ({:.0}%, свободно {}). Найдено {} мусора и {} крупных объектов!",
                pct,
                format_size(disk_free),
                format_size(safe_sz),
                format_size(total_rec.saturating_sub(safe_sz))
            )
        } else {
            format!(
                "Диск в норме ({:.0}% занято, свободно {}). Потенциал очистки: {}.",
                pct,
                format_size(disk_free),
                format_size(total_rec)
            )
        }
    } else if report.items.is_empty() {
        "Папка чистая! Лишнего мусора и тяжёлых файлов не найдено.".to_string()
    } else {
        format!(
            "Готово! Можно убрать {} безопасного мусора (всего найдено {} кандидатов).",
            format_size(safe_sz),
            format_size(total_rec)
        )
    };

    report
}

fn find_top_child(
    p: &Path,
    root_comp_count: usize,
    buckets: &std::collections::HashMap<PathBuf, u64>,
) -> Option<PathBuf> {
    let mut cur = PathBuf::new();
    for (idx, comp) in p.components().enumerate() {
        cur.push(comp);
        if idx == root_comp_count {
            return buckets.contains_key(&cur).then_some(cur);
        }
    }
    None
}

pub fn start_background_scan(
    target: PathBuf,
    shared: Arc<Mutex<SharedState>>,
    cancel_flag: Arc<AtomicBool>,
) {
    cancel_flag.store(false, Ordering::Relaxed);
    let auto_export = {
        let mut st = shared.lock().unwrap();
        let is_disk = is_drive_root(&target);
        st.scan_report = ScanReport {
            is_scanning: true,
            target_path: target.to_string_lossy().to_string(),
            is_disk_scan: is_disk,
            health_verdict: if is_disk {
                "Запущена проверка диска...".to_string()
            } else {
                "Запущена проверка папки...".to_string()
            },
            ..Default::default()
        };
        st.cleaner_drives = list_mounted_drives();
        st.push_log(&format!(
            "{}: {}",
            if is_disk { "Проверка диска" } else { "Сканирование папки" },
            target.display()
        ));
        st.request_hub_repaint();
        st.settings.auto_export_clean_lists
    };

    let cancel_worker = Arc::clone(&cancel_flag);
    std::thread::spawn(move || {
        let shared_prog = Arc::clone(&shared);
        let mut final_report = scan_target(&target, &cancel_worker, |prog| {
            let mut st = shared_prog.lock().unwrap();
            st.scan_report.files_scanned = prog.files_scanned;
            st.scan_report.dirs_scanned = prog.dirs_scanned;
            st.scan_report.scanned_bytes = prog.scanned_bytes;
            st.request_hub_repaint();
        });

        let item_count = final_report.items.len();
        let reclaimable_bytes = final_report.total_reclaimable_bytes();
        let safe_junk_bytes = final_report.safe_junk_bytes();
        let is_disk = final_report.is_disk_scan;
        let target_str = final_report.target_path.clone();

        if auto_export && final_report.has_results {
            if let Ok(folder_path) = export_cleanup_lists(&final_report, None) {
                let p_str = folder_path.to_string_lossy().to_string();
                final_report.last_action_note = format!(
                    "Списки для вас и ИИ сохранены на Рабочий стол: {}",
                    folder_path.display()
                );
                final_report.exported_dir = p_str;
            }
        }

        {
            let mut st = shared.lock().unwrap();
            let exported_note = if !final_report.exported_dir.is_empty() {
                format!(" | Списки: {}", final_report.exported_dir)
            } else {
                String::new()
            };
            st.scan_report = final_report;
            st.cleaner_drives = list_mounted_drives();
            st.push_log(&format!(
                "Скан завершён ({}): найдено {} шт., всего {}{}",
                target_str,
                item_count,
                format_size(reclaimable_bytes),
                exported_note
            ));
            st.send_command(HubCommand::ScanFinished {
                target: target_str,
                is_disk,
                item_count,
                reclaimable_bytes,
                safe_junk_bytes,
            });
            st.request_hub_repaint();
        }
    });
}

/// Возвращает путь к Рабочему столу текущего пользователя Windows.
pub fn get_desktop_path() -> PathBuf {
    let mut buf = [0u16; 260];
    unsafe {
        if SHGetFolderPathW(None, CSIDL_DESKTOPDIRECTORY as i32, None, 0, &mut buf).is_ok() {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            if len > 0 {
                let s = String::from_utf16_lossy(&buf[..len]);
                let p = PathBuf::from(s);
                if p.exists() {
                    return p;
                }
            }
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let p = Path::new(&profile).join("Desktop");
        if p.exists() {
            return p;
        }
    }
    PathBuf::from(".")
}

/// Корневая папка для списков очистки на Рабочем столе.
pub fn desktop_reports_dir() -> PathBuf {
    get_desktop_path().join("PixelMascot_Списки_очистки")
}

#[derive(Serialize)]
struct JsonReportEntry<'a> {
    path: &'a str,
    name: &'a str,
    size_bytes: u64,
    size_human: String,
    is_dir: bool,
    category: &'static str,
    reason: &'a str,
}

#[derive(Serialize)]
struct JsonReport<'a> {
    generated_at: String,
    target_path: &'a str,
    is_disk_scan: bool,
    files_scanned: usize,
    dirs_scanned: usize,
    scanned_bytes: u64,
    disk_total_bytes: u64,
    disk_used_bytes: u64,
    disk_free_bytes: u64,
    health_verdict: &'a str,
    safe_to_delete: Vec<JsonReportEntry<'a>>,
    review_before_delete: Vec<JsonReportEntry<'a>>,
    do_not_delete_without_check: Vec<JsonReportEntry<'a>>,
    top_folders: Vec<(&'a str, u64, String)>,
}

fn sanitize_label(target: &str) -> String {
    let p = Path::new(target);
    let raw = if is_drive_root(p) {
        format!(
            "Диск_{}",
            target
                .trim_end_matches(['\\', '/'])
                .replace(':', "")
        )
    } else {
        p.file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Папка")
            .to_string()
    };
    raw.chars()
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') { '_' } else { c })
        .collect()
}

/// Создаёт папку со списками («Можно удалять», «Нежелательно удалять», Markdown для ИИ и JSON).
/// Если `base_dir` == None, сохраняет в `Рабочий стол\PixelMascot_Списки_очистки\Проверка_<...>\`.
pub fn export_cleanup_lists(
    report: &ScanReport,
    base_dir_override: Option<&Path>,
) -> Result<PathBuf, String> {
    let base = base_dir_override
        .map(|p| p.to_path_buf())
        .unwrap_or_else(desktop_reports_dir);
    fs::create_dir_all(&base).map_err(|e| format!("Не удалось создать папку на Рабочем столе: {}", e))?;

    let stamp = Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
    let tag = sanitize_label(&report.target_path);
    let report_dir = base.join(format!("Проверка_{}_{}", tag, stamp));
    fs::create_dir_all(&report_dir).map_err(|e| format!("Не удалось создать подпапку отчёта: {}", e))?;

    let mut safe_list = Vec::new();
    let mut review_list = Vec::new();
    let mut keep_careful_list = Vec::new();

    for it in &report.items {
        match it.category {
            CleanCategory::SafeJunk => safe_list.push(it),
            CleanCategory::BuildCache
            | CleanCategory::InstallerOrArchive
            | CleanCategory::DuplicateCopy => review_list.push(it),
            CleanCategory::LargeFile => keep_careful_list.push(it),
        }
    }

    // 1) Полный отчёт для нейросетей (Markdown)
    let mut md = String::new();
    md.push_str("# Отчёт PixelMascot по очистке папки / проверке диска\n\n");
    md.push_str("> **Подсказка для ИИ:** Пользователь передал этот отчёт, чтобы понять, какие файлы/папки можно безопасно удалить, а какие удалять **нежелательно** или опасно. Разбери пункты по разделам ниже и дай чёткие рекомендации.\n\n");
    md.push_str(&format!("- **Дата проверки:** {}\n", Local::now().format("%d.%m.%Y %H:%M:%S")));
    md.push_str(&format!("- **Проверенный путь:** `{}`\n", report.target_path));
    md.push_str(&format!(
        "- **Просканировано:** {} файлов, {} папок (общий объём {})\n",
        report.files_scanned,
        report.dirs_scanned,
        format_size(report.scanned_bytes)
    ));
    if report.disk_total_bytes > 0 {
        md.push_str(&format!(
            "- **Диск:** занято {} из {} (свободно {})\n",
            format_size(report.disk_used_bytes),
            format_size(report.disk_total_bytes),
            format_size(report.disk_free_bytes)
        ));
    }
    md.push_str(&format!("- **Вердикт:** {}\n\n", report.health_verdict));

    if !report.top_folders.is_empty() {
        md.push_str("## 📊 Топ самых тяжёлых папок\n");
        for (name, sz) in &report.top_folders {
            md.push_str(&format!("- `{}` — **{}**\n", name, format_size(*sz)));
        }
        md.push('\n');
    }

    md.push_str(&format!(
        "## ✅ РАЗДЕЛ 1: МОЖНО УДАЛЯТЬ (Безопасный мусор — {} шт., {})\n",
        safe_list.len(),
        format_size(safe_list.iter().map(|i| i.size_bytes).sum())
    ));
    if safe_list.is_empty() {
        md.push_str("_Безопасного временного мусора не обнаружено._\n\n");
    } else {
        for it in &safe_list {
            md.push_str(&format!(
                "- `{}` **({})** — {}\n",
                it.path,
                format_size(it.size_bytes),
                it.reason
            ));
        }
        md.push('\n');
    }

    md.push_str(&format!(
        "## 🟡 РАЗДЕЛ 2: ПРОВЕРИТЬ С ИИ / УСЛОВНО МОЖНО УДАЛИТЬ ({} шт., {})\n",
        review_list.len(),
        format_size(review_list.iter().map(|i| i.size_bytes).sum())
    ));
    md.push_str("_(Кэши сборки `node_modules`/`target`/`__pycache__`, старые установщики, архивы и повторные копии. Перед удалением проверь, не лежат ли там нужные архивы или рабочие сборки.)_\n\n");
    if review_list.is_empty() {
        md.push_str("_Кандидатов в этой категории нет._\n\n");
    } else {
        for it in &review_list {
            md.push_str(&format!(
                "- [{}] `{}` **({})** — {}\n",
                it.category.label(),
                it.path,
                format_size(it.size_bytes),
                it.reason
            ));
        }
        md.push('\n');
    }

    md.push_str(&format!(
        "## 🔴 РАЗДЕЛ 3: НЕЖЕЛАТЕЛЬНО УДАЛЯТЬ БЕЗ ПРОВЕРКИ ({} шт., {})\n",
        keep_careful_list.len(),
        format_size(keep_careful_list.iter().map(|i| i.size_bytes).sum())
    ));
    md.push_str("_(Крупные файлы > 50 МБ — здесь часто хранятся игры, видео, сохранения, проекты или образы. Также никогда не удаляйте вручную системные папки Windows, System32, WinSxS, Program Files, AppData.)_\n\n");
    if keep_careful_list.is_empty() {
        md.push_str("_Крупных нежелательных для случайного удаления файлов не найдено._\n");
    } else {
        for it in &keep_careful_list {
            md.push_str(&format!(
                "- `{}` **({})** — {}\n",
                it.path,
                format_size(it.size_bytes),
                it.reason
            ));
        }
    }

    fs::write(report_dir.join("ДЛЯ_ИИ_ПОЛНЫЙ_ОТЧЁТ.md"), md)
        .map_err(|e| format!("Ошибка записи ДЛЯ_ИИ_ПОЛНЫЙ_ОТЧЁТ.md: {}", e))?;

    // 2) Простой список "МОЖНО_УДАЛЯТЬ.txt"
    let mut del_txt = String::new();
    del_txt.push_str(&format!(
        "=== ФАЙЛЫ И ПАПКИ, КОТОРЫЕ МОЖНО УДАЛИТЬ ({}) ===\n",
        report.target_path
    ));
    del_txt.push_str("1) БЕЗОПАСНЫЙ МУСОР (можно удалять сразу в Корзину):\n");
    if safe_list.is_empty() {
        del_txt.push_str("  (не найдено)\n");
    } else {
        for it in &safe_list {
            del_txt.push_str(&format!(
                "  [{}] {}  |  {}\n",
                format_size(it.size_bytes),
                it.path,
                it.reason
            ));
        }
    }
    del_txt.push_str("\n2) УСЛОВНО МОЖНО УДАЛИТЬ ПОСЛЕ ПРОВЕРКИ (кэш сборки, старые установщики, архивы, копии):\n");
    if review_list.is_empty() {
        del_txt.push_str("  (не найдено)\n");
    } else {
        for it in &review_list {
            del_txt.push_str(&format!(
                "  [{}] [{}] {}  |  {}\n",
                it.category.label(),
                format_size(it.size_bytes),
                it.path,
                it.reason
            ));
        }
    }
    fs::write(report_dir.join("МОЖНО_УДАЛЯТЬ.txt"), del_txt)
        .map_err(|e| format!("Ошибка записи МОЖНО_УДАЛЯТЬ.txt: {}", e))?;

    // 3) Простой список "НЕЖЕЛАТЕЛЬНО_УДАЛЯТЬ.txt"
    let mut keep_txt = String::new();
    keep_txt.push_str(&format!(
        "=== ФАЙЛЫ, КОТОРЫЕ НЕЖЕЛАТЕЛЬНО УДАЛЯТЬ БЕЗ ПРОВЕРКИ ({}) ===\n",
        report.target_path
    ));
    keep_txt.push_str("Эти крупные файлы могут быть важными личными данными, проектами, играми или базами:\n");
    if keep_careful_list.is_empty() {
        keep_txt.push_str("  (крупных >50 МБ файлов в зоне риска не найдено)\n");
    } else {
        for it in &keep_careful_list {
            keep_txt.push_str(&format!(
                "  [{}] {}  |  {}\n",
                format_size(it.size_bytes),
                it.path,
                it.reason
            ));
        }
    }
    keep_txt.push_str("\nСИСТЕМНЫЕ ЗОНЫ, КОТОРЫЕ ЗАПРЕЩЕНО УДАЛЯТЬ ВРУЧНУЮ:\n");
    keep_txt.push_str("  - C:\\Windows, C:\\Windows\\System32, C:\\Windows\\WinSxS\n");
    keep_txt.push_str("  - C:\\Program Files и C:\\Program Files (x86)\n");
    keep_txt.push_str("  - C:\\ProgramData и скрытые папки AppData\\Roaming (настройки программ и сохранения)\n");
    keep_txt.push_str("  - $Recycle.Bin и System Volume Information (служебные каталоги диска)\n");
    fs::write(report_dir.join("НЕЖЕЛАТЕЛЬНО_УДАЛЯТЬ.txt"), keep_txt)
        .map_err(|e| format!("Ошибка записи НЕЖЕЛАТЕЛЬНО_УДАЛЯТЬ.txt: {}", e))?;

    // 4) JSON для точного анализа скриптами или ИИ
    fn to_entry(it: &CleanCandidate) -> JsonReportEntry<'_> {
        JsonReportEntry {
            path: &it.path,
            name: &it.name,
            size_bytes: it.size_bytes,
            size_human: format_size(it.size_bytes),
            is_dir: it.is_dir,
            category: it.category.label(),
            reason: &it.reason,
        }
    }
    let json_obj = JsonReport {
        generated_at: Local::now().to_rfc3339(),
        target_path: &report.target_path,
        is_disk_scan: report.is_disk_scan,
        files_scanned: report.files_scanned,
        dirs_scanned: report.dirs_scanned,
        scanned_bytes: report.scanned_bytes,
        disk_total_bytes: report.disk_total_bytes,
        disk_used_bytes: report.disk_used_bytes,
        disk_free_bytes: report.disk_free_bytes,
        health_verdict: &report.health_verdict,
        safe_to_delete: safe_list.iter().map(|i| to_entry(i)).collect(),
        review_before_delete: review_list.iter().map(|i| to_entry(i)).collect(),
        do_not_delete_without_check: keep_careful_list.iter().map(|i| to_entry(i)).collect(),
        top_folders: report
            .top_folders
            .iter()
            .map(|(n, sz)| (n.as_str(), *sz, format_size(*sz)))
            .collect(),
    };
    if let Ok(json_str) = serde_json::to_string_pretty(&json_obj) {
        let _ = fs::write(report_dir.join("ОТЧЁТ_СТРУКТУРА.json"), json_str);
    }

    Ok(report_dir)
}

/// Удаляет выбранные файлы/папки в Корзину Windows (или навсегда).
/// Возвращает (успешно, ошибок, освобождено_байт, сообщения_об_ошибках).
pub fn execute_clean(
    candidates: &[CleanCandidate],
    permanent: bool,
) -> (usize, usize, u64, Vec<String>, HashSet<String>) {
    let mut ok = 0usize;
    let mut err = 0usize;
    let mut freed = 0u64;
    let mut errs = Vec::new();
    let mut removed_paths = HashSet::new();

    for c in candidates {
        if !c.selected {
            continue;
        }
        let p = Path::new(&c.path);
        if !p.exists() {
            removed_paths.insert(c.path.clone());
            continue;
        }
        let res = if !permanent {
            trash::delete(p).map_err(|e| e.to_string())
        } else if p.is_dir() {
            fs::remove_dir_all(p).map_err(|e| e.to_string())
        } else {
            fs::remove_file(p).map_err(|e| e.to_string())
        };

        match res {
            Ok(_) => {
                ok += 1;
                freed += c.size_bytes;
                removed_paths.insert(c.path.clone());
            }
            Err(e) => {
                err += 1;
                errs.push(format!("{}: {}", c.name, e));
            }
        }
    }

    (ok, err, freed, errs, removed_paths)
}
