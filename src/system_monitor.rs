//! Мониторинг системных ресурсов (CPU, RAM, системный диск) через sysinfo.

use sysinfo::{Disks, System};

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemStats {
    pub cpu_percent: f32,
    pub ram_percent: f32,
    pub disk_percent: f32,
}

pub struct SystemMonitor {
    sys: System,
    disks: Disks,
    cpu_panic_active: bool,
}

impl SystemMonitor {
    pub fn new() -> Self {
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        let disks = Disks::new_with_refreshed_list();
        Self {
            sys,
            disks,
            cpu_panic_active: false,
        }
    }

    pub fn poll(&mut self, cpu_thr: f32, ram_thr: f32, disk_thr: f32) -> (SystemStats, bool, bool, bool) {
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        self.disks.refresh();

        let cpu = self.sys.global_cpu_usage();
        let total_mem = self.sys.total_memory().max(1) as f32;
        let used_mem = self.sys.used_memory() as f32;
        let ram = (used_mem / total_mem) * 100.0;

        let sys_drive = std::env::var("SystemDrive")
            .unwrap_or_else(|_| "C:".to_string())
            .to_lowercase();

        let mut disk = 0.0f32;
        for d in self.disks.list() {
            let mp = d.mount_point().to_string_lossy().to_lowercase();
            if mp.starts_with(&sys_drive) || mp == "/" {
                let tot = d.total_space().max(1) as f64;
                let avail = d.available_space() as f64;
                disk = (((tot - avail) / tot) * 100.0) as f32;
                break;
            }
        }

        if !self.cpu_panic_active && cpu >= cpu_thr {
            self.cpu_panic_active = true;
        } else if self.cpu_panic_active && cpu < (cpu_thr - 10.0).max(10.0) {
            self.cpu_panic_active = false;
        }

        let ram_high = ram >= ram_thr;
        let disk_tired = disk >= disk_thr;

        (
            SystemStats {
                cpu_percent: cpu,
                ram_percent: ram,
                disk_percent: disk,
            },
            self.cpu_panic_active,
            ram_high,
            disk_tired,
        )
    }
}
