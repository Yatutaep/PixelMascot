//! Хранилище съеденных файлов — «Желудок» маскота.

use crate::config::data_root;
use crate::scenarios::launch_path;
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EatenItem {
    pub id: String,
    pub name: String,
    pub stored_name: String,
    pub original_path: String,
    pub size_bytes: u64,
    pub eaten_at: String,
    pub skin: String,
    pub is_dir: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StomachIndex {
    items: Vec<EatenItem>,
}

pub fn format_size(bytes: u64) -> String {
    let mut val = bytes as f64;
    for unit in ["Б", "КБ", "МБ", "ГБ"] {
        if val < 1024.0 || unit == "ГБ" {
            return if unit == "Б" {
                format!("{:.0} {}", val, unit)
            } else {
                format!("{:.1} {}", val, unit)
            };
        }
        val /= 1024.0;
    }
    format!("{} Б", bytes)
}

fn calc_size(path: &Path) -> u64 {
    if path.is_file() {
        return fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    }
    let mut total = 0u64;
    if let Ok(entries) = fs::read_dir(path) {
        for e in entries.flatten() {
            total = total.saturating_add(calc_size(&e.path()));
        }
    }
    total
}

fn move_path(src: &Path, dst: &Path) -> std::io::Result<()> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    // Фолбэк между разными дисками (например D:\ -> C:\)
    if src.is_dir() {
        copy_dir_all(src, dst)?;
        fs::remove_dir_all(src)?;
    } else {
        fs::copy(src, dst)?;
        fs::remove_file(src)?;
    }
    Ok(())
}

fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &dst.join(entry.file_name()))?;
        } else {
            fs::copy(entry.path(), dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}

pub struct StomachStorage {
    stomach_dir: PathBuf,
    files_dir: PathBuf,
    index_path: PathBuf,
    pub items: Vec<EatenItem>,
}

impl StomachStorage {
    pub fn new() -> Self {
        let stomach_dir = data_root().join("stomach");
        let files_dir = stomach_dir.join("files");
        let index_path = stomach_dir.join("stomach_index.json");
        let _ = fs::create_dir_all(&files_dir);
        let mut storage = Self {
            stomach_dir,
            files_dir,
            index_path,
            items: Vec::new(),
        };
        storage.load();
        storage
    }

    pub fn load(&mut self) {
        self.items.clear();
        let Ok(text) = fs::read_to_string(&self.index_path) else {
            return;
        };
        if let Ok(idx) = serde_json::from_str::<StomachIndex>(&text) {
            self.items = idx
                .items
                .into_iter()
                .filter(|it| self.files_dir.join(&it.stored_name).exists())
                .collect();
        }
    }

    pub fn save(&self) {
        let _ = fs::create_dir_all(&self.stomach_dir);
        let payload = StomachIndex {
            items: self.items.clone(),
        };
        if let Ok(json) = serde_json::to_string_pretty(&payload) {
            let _ = fs::write(&self.index_path, json);
        }
    }

    fn is_forbidden(&self, target: &Path) -> bool {
        let Ok(resolved) = target.canonicalize() else {
            return false;
        };
        if resolved.parent().is_none() {
            return true; // Корень диска (C:\)
        }
        if let Ok(st_dir) = self.stomach_dir.canonicalize() {
            if resolved == st_dir || st_dir.starts_with(&resolved) {
                return true;
            }
        }
        if let Ok(dr) = data_root().canonicalize() {
            if resolved == dr || dr.starts_with(&resolved) {
                return true;
            }
        }
        false
    }

    pub fn eat_path(&mut self, path_str: &str, skin: &str) -> Result<EatenItem, String> {
        let src = PathBuf::from(path_str.trim().trim_matches('"'));
        if !src.exists() {
            return Err(format!("Файл не найден: {}", src.display()));
        }
        if self.is_forbidden(&src) {
            return Err("Нельзя скормить маскоту системную папку или его собственный желудок!".to_string());
        }

        let _ = fs::create_dir_all(&self.files_dir);
        let name = src
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let item_id = format!("{:x}", stamp);
        let stored_name = format!("{}_{}", &item_id[..item_id.len().min(10)], name);
        let dst = self.files_dir.join(&stored_name);

        let is_dir = src.is_dir();
        let size_bytes = calc_size(&src);
        let original_path = src
            .canonicalize()
            .unwrap_or_else(|_| src.clone())
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_string();

        move_path(&src, &dst).map_err(|e| format!("Не удалось съесть {}: {}", name, e))?;

        let item = EatenItem {
            id: item_id,
            name,
            stored_name,
            original_path,
            size_bytes,
            eaten_at: Local::now().format("%d.%m.%Y %H:%M").to_string(),
            skin: skin.to_string(),
            is_dir,
        };
        self.items.insert(0, item.clone());
        self.save();
        Ok(item)
    }

    pub fn spit_out(&mut self, item_id: &str) -> Result<String, String> {
        let Some(pos) = self.items.iter().position(|it| it.id == item_id) else {
            return Err("Элемент не найден в желудке.".to_string());
        };
        let item = self.items[pos].clone();
        let src = self.files_dir.join(&item.stored_name);
        if !src.exists() {
            self.items.remove(pos);
            self.save();
            return Err("Файл уже отсутствует в хранилище.".to_string());
        }

        let mut target = PathBuf::from(&item.original_path);
        if !target.parent().map(|p| p.exists()).unwrap_or(false) {
            if let Ok(home) = std::env::var("USERPROFILE") {
                target = Path::new(&home).join("Desktop").join(&item.name);
            }
        }

        if target.exists() {
            let stem = target
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("file")
                .to_string();
            let ext = target
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| format!(".{}", e))
                .unwrap_or_default();
            let mut idx = 1usize;
            while target.exists() {
                target = target.with_file_name(format!("{} (из желудка {}){}", stem, idx, ext));
                idx += 1;
            }
        }

        move_path(&src, &target).map_err(|e| format!("Не удалось вернуть {}: {}", item.name, e))?;
        self.items.remove(pos);
        self.save();
        Ok(format!("Выплюнул обратно: {}", target.display()))
    }

    pub fn open_item(&self, item_id: &str) -> Result<String, String> {
        let Some(item) = self.items.iter().find(|it| it.id == item_id) else {
            return Err("Файл не найден.".to_string());
        };
        let p = self.files_dir.join(&item.stored_name);
        if !p.exists() {
            return Err("Файл отсутствует.".to_string());
        }
        launch_path(&p.to_string_lossy())
    }

    pub fn digest(&mut self, item_id: &str) -> Result<String, String> {
        let Some(pos) = self.items.iter().position(|it| it.id == item_id) else {
            return Err("Элемент не найден.".to_string());
        };
        let item = self.items[pos].clone();
        let p = self.files_dir.join(&item.stored_name);
        if p.exists() {
            trash::delete(&p).map_err(|e| format!("Ошибка удаления {}: {}", item.name, e))?;
        }
        self.items.remove(pos);
        self.save();
        Ok(format!("Переварено (в Корзину): {}", item.name))
    }

    pub fn digest_all(&mut self) -> String {
        let ids: Vec<String> = self.items.iter().map(|i| i.id.clone()).collect();
        let mut count = 0usize;
        for id in ids {
            if self.digest(&id).is_ok() {
                count += 1;
            }
        }
        format!("Желудок очищен: переварено {} шт.", count)
    }

    pub fn summary(&self) -> (usize, u64, u8, &'static str) {
        let count = self.items.len();
        let total: u64 = self.items.iter().map(|i| i.size_bytes).sum();
        let satiety = (count * 20).min(100) as u8;
        let status = match count {
            0 => "Голоден — перетащи сюда файл!",
            1..=2 => "Слегка перекусил",
            3..=5 => "Сыт и доволен",
            _ => "Наелся до отвала!",
        };
        (count, total, satiety, status)
    }
}
