//! Детектор архивов без пароля для RustArch, WinRAR и стандартного архиватора Windows.

use crate::window_tracker::WindowInfo;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use sysinfo::{ProcessesToUpdate, System};
use zip::ZipArchive;

const SEVENZ_SIG: &[u8] = b"7z\xbc\xaf\x27\x1c";
const SEVENZ_AES_CODER: &[u8] = b"\x06\xf1\x07\x01";
const RAR5_SIG: &[u8] = b"Rar!\x1a\x07\x01\x00";
const RAR4_SIG: &[u8] = b"Rar!\x1a\x07\x00";

pub fn is_archive_ext(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).map(|s| s.to_lowercase()).as_deref(),
        Some("zip" | "7z" | "rar")
    )
}

fn read_vint(buf: &[u8], mut idx: usize) -> (u64, usize) {
    let mut val = 0u64;
    let mut shift = 0u32;
    while idx < buf.len() && shift < 56 {
        let b = buf[idx];
        idx += 1;
        val |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            break;
        }
        shift += 7;
    }
    (val, idx)
}

/// Проверяет бинарный заголовок архива:
/// - Some(true)  -> защищен паролем
/// - Some(false) -> БЕЗ пароля
/// - None        -> ещё дописывается / не удалось прочитать
pub fn check_archive_encryption(path: &Path) -> Option<bool> {
    if !path.is_file() {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())?;
    let size = fs::metadata(path).ok()?.len();
    if size < 20 {
        return None;
    }

    match ext.as_str() {
        "zip" => {
            let file = File::open(path).ok()?;
            let mut archive = ZipArchive::new(file).ok()?;
            let n = archive.len();
            if n == 0 {
                return Some(false);
            }
            for i in 0..n {
                if let Ok(raw) = archive.by_index_raw(i) {
                    if raw.encrypted() {
                        return Some(true);
                    }
                }
            }
            Some(false)
        }
        "7z" => {
            let mut f = File::open(path).ok()?;
            let mut head = [0u8; 64];
            let n = f.read(&mut head).ok()?;
            if n < 6 || !head[..n].starts_with(SEVENZ_SIG) {
                return None;
            }
            if head[..n].windows(SEVENZ_AES_CODER.len()).any(|w| w == SEVENZ_AES_CODER) {
                return Some(true);
            }
            let tail_len = size.min(65536);
            f.seek(SeekFrom::Start(size.saturating_sub(tail_len))).ok()?;
            let mut tail = vec![0u8; tail_len as usize];
            f.read_exact(&mut tail).ok()?;
            Some(tail.windows(SEVENZ_AES_CODER.len()).any(|w| w == SEVENZ_AES_CODER))
        }
        "rar" => {
            let mut f = File::open(path).ok()?;
            let read_len = size.min(16384) as usize;
            let mut data = vec![0u8; read_len];
            f.read_exact(&mut data).ok()?;

            if data.starts_with(RAR5_SIG) {
                let mut pos = 8usize;
                while pos + 6 < data.len() {
                    pos += 4; // CRC32
                    let (hdr_size, p1) = read_vint(&data, pos);
                    let (hdr_type, p2) = read_vint(&data, p1);
                    if hdr_type == 4 {
                        return Some(true); // HEAD_CRYPT
                    }
                    if hdr_type == 2 {
                        let (flags, p3) = read_vint(&data, p2);
                        let end = (p1 + hdr_size as usize).min(data.len());
                        if (flags & 0x0001) != 0 && data[p3..end].windows(2).any(|w| w == [0x01, 0x00]) {
                            return Some(true);
                        }
                        return Some(false);
                    }
                    if hdr_size == 0 {
                        break;
                    }
                    pos = p1.saturating_add(hdr_size as usize);
                }
                return Some(false);
            }
            if data.starts_with(RAR4_SIG) {
                let mut pos = 7usize;
                while pos + 7 < data.len() {
                    let hdr_type = data[pos + 2];
                    let flags = u16::from_le_bytes([data[pos + 3], data[pos + 4]]);
                    let hdr_size = u16::from_le_bytes([data[pos + 5], data[pos + 6]]) as usize;
                    if hdr_type == 0x73 && (flags & 0x0080) != 0 {
                        return Some(true);
                    }
                    if hdr_type == 0x74 {
                        return Some((flags & 0x0004) != 0);
                    }
                    if hdr_size < 7 {
                        break;
                    }
                    pos = pos.saturating_add(hdr_size);
                }
                return Some(false);
            }
            None
        }
        _ => None,
    }
}

pub struct ArchiveWatcher {
    pub enabled: bool,
    pub rustarch_path: String,
    watch_dirs: Vec<PathBuf>,
    seen_files: HashMap<String, (SystemTime, u64)>,
    start_time: SystemTime,
    last_archiver_key: Option<(String, isize)>,
    active_archiver_name: String,
    proc_sys: System,
}

impl ArchiveWatcher {
    pub fn new(rustarch_path: String, enabled: bool) -> Self {
        let mut watch_dirs = Vec::new();
        if let Ok(home) = std::env::var("USERPROFILE") {
            let hp = Path::new(&home);
            for sub in ["Desktop", "Downloads", "Documents"] {
                let p = hp.join(sub);
                if p.exists() {
                    watch_dirs.push(p);
                }
            }
        }
        let app_dir = crate::config::data_root();
        if app_dir.exists() && !watch_dirs.contains(&app_dir) {
            watch_dirs.push(app_dir);
        }

        let mut watcher = Self {
            enabled,
            rustarch_path,
            watch_dirs,
            seen_files: HashMap::new(),
            start_time: SystemTime::now(),
            last_archiver_key: None,
            active_archiver_name: String::new(),
            proc_sys: System::new(),
        };
        watcher.seed_existing();
        watcher
    }

    fn seed_existing(&mut self) {
        for dir in &self.watch_dirs {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if is_archive_ext(&p) {
                        if let Ok(meta) = entry.metadata() {
                            if let Ok(mt) = meta.modified() {
                                self.seen_files.insert(p.to_string_lossy().to_string(), (mt, meta.len()));
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn identify_archiver(&self, win: Option<&WindowInfo>) -> Option<&'static str> {
        let w = win?;
        let exe_low = w.exe_path.to_lowercase();
        let proc_low = w.process_name.to_lowercase();
        let title_low = w.title.to_lowercase();
        let rust_name = Path::new(&self.rustarch_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("rustarch.exe")
            .to_lowercase();

        if proc_low == rust_name || exe_low.contains("rustarch") || title_low.contains("rustarch") {
            return Some("RustArch");
        }
        if proc_low == "winrar.exe"
            || proc_low == "rar.exe"
            || title_low.contains("winrar")
            || title_low.contains("имя и параметры архива")
        {
            return Some("WinRAR");
        }
        if proc_low == "explorer.exe" || title_low.contains("zip") {
            if ["сжат", "zip-папк", "compressed", "zipped", "извлеч", "extract", ".zip"]
                .iter()
                .any(|tok| title_low.contains(tok))
            {
                return Some("Архиватор Windows");
            }
        }
        None
    }

    pub fn inspect_active_window(&mut self, win: Option<&WindowInfo>) -> Option<(String, String)> {
        if !self.enabled {
            return None;
        }
        let Some(name) = self.identify_archiver(win) else {
            self.active_archiver_name.clear();
            return None;
        };
        let w = win?;
        self.active_archiver_name = name.to_string();
        let key = (name.to_string(), w.hwnd);
        if self.last_archiver_key.as_ref() != Some(&key) {
            self.last_archiver_key = Some(key);
            return Some((name.to_string(), w.title.clone()));
        }
        None
    }

    fn running_archiver_hint(&mut self) -> Option<String> {
        self.proc_sys.refresh_processes(ProcessesToUpdate::All, true);
        let rust_name = Path::new(&self.rustarch_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("rustarch.exe")
            .to_lowercase();
        for proc_ in self.proc_sys.processes().values() {
            let pname = proc_.name().to_string_lossy().to_lowercase();
            if pname == rust_name || pname.contains("rustarch") {
                return Some("RustArch".to_string());
            }
            if pname == "winrar.exe" || pname == "rar.exe" {
                return Some("WinRAR".to_string());
            }
        }
        None
    }

    /// Возвращает список (path, has_password, source_name) для всех новых/измененных архивов.
    pub fn poll(&mut self) -> Vec<(String, bool, String)> {
        if !self.enabled {
            return Vec::new();
        }
        let mut results = Vec::new();
        let default_source = if !self.active_archiver_name.is_empty() {
            self.active_archiver_name.clone()
        } else {
            self.running_archiver_hint()
                .unwrap_or_else(|| "Архиватор Windows".to_string())
        };

        let mut seen_pass = HashSet::new();
        for dir in &self.watch_dirs {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                if !is_archive_ext(&p) {
                    continue;
                }
                let key = p.to_string_lossy().to_string();
                if !seen_pass.insert(key.clone()) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                let Ok(mt) = meta.modified() else {
                    continue;
                };
                if mt < self.start_time {
                    self.seen_files.insert(key, (mt, meta.len()));
                    continue;
                }
                let sig = (mt, meta.len());
                if self.seen_files.get(&key) == Some(&sig) {
                    continue;
                }
                if let Some(encrypted) = check_archive_encryption(&p) {
                    self.seen_files.insert(key.clone(), sig);
                    let mut source = default_source.clone();
                    if source == "Архиватор Windows" {
                        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
                        if ext == "7z" || ext == "rar" {
                            source = "Архиватор".to_string();
                        }
                    }
                    results.push((key, encrypted, source));
                }
            }
        }
        results
    }
}
