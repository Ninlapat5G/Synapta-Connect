//! Host hardware inventory. Identifiers such as serial numbers are omitted.

use serde::{Deserialize, Serialize};
use std::{
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};
use sysinfo::{MINIMUM_CPU_UPDATE_INTERVAL, System};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[derive(Serialize)]
pub struct CpuUsage {
    pub model: Option<String>,
    pub physical_cores: Option<usize>,
    pub logical_cores: usize,
    pub usage_percent: f32,
}

#[derive(Serialize)]
pub struct MemoryUsage {
    pub total_bytes: u64,
    pub available_bytes: u64,
}

pub fn usage() -> Result<(CpuUsage, MemoryUsage), sysinfo::Error> {
    let mut system = System::new()?;
    system.refresh_cpu_all();
    system.refresh_memory();
    std::thread::sleep(MINIMUM_CPU_UPDATE_INTERVAL);
    system.refresh_cpu_usage();
    Ok((
        CpuUsage {
            model: system.cpus().first().map(|cpu| cpu.brand().to_string()),
            physical_cores: System::physical_core_count().ok(),
            logical_cores: system.cpus().len(),
            usage_percent: system.global_cpu_usage(),
        },
        MemoryUsage {
            total_bytes: system.total_memory(),
            available_bytes: system.available_memory(),
        },
    ))
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Driver {
    pub name: Option<String>,
    pub version: Option<String>,
    pub provider: Option<String>,
    pub signed: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Processor {
    pub name: Option<String>,
    pub cores: Option<u32>,
    pub threads: Option<u32>,
    pub driver: Option<Driver>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct MemoryModule {
    pub slot: Option<String>,
    pub capacity_bytes: Option<u64>,
    pub speed_mts: Option<u32>,
    pub memory_type: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Disk {
    pub name: Option<String>,
    pub bytes: Option<u64>,
    pub transport: Option<String>,
    pub removable: Option<bool>,
    pub driver: Option<Driver>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Gpu {
    pub name: Option<String>,
    pub vendor_id: Option<u16>,
    pub device_id: Option<u16>,
    pub dedicated_bytes: Option<u64>,
    pub shared_bytes: Option<u64>,
    pub software: Option<bool>,
    pub driver: Option<Driver>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Inventory {
    pub processors: Vec<Processor>,
    pub memory_modules: Vec<MemoryModule>,
    pub physical_disks: Vec<Disk>,
    pub gpus: Vec<Gpu>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Fresh,
    Stale,
    TimedOut,
    Unavailable,
}

#[derive(Serialize)]
pub struct Snapshot {
    pub status: Status,
    pub inventory: Option<Inventory>,
}

struct Cache {
    reading: bool,
    last_probe: Option<Instant>,
    value: Option<Inventory>,
    succeeded: bool,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache {
    reading: false,
    last_probe: None,
    value: None,
    succeeded: false,
});
static READY: Condvar = Condvar::new();
const PROBE_INTERVAL: Duration = Duration::from_secs(60);

/// Read inventory with a deadline, sharing one native probe among concurrent callers.
pub fn inventory(timeout: Duration) -> Snapshot {
    let mut cache = CACHE.lock().unwrap();
    let recent = cache
        .last_probe
        .is_some_and(|at| at.elapsed() < PROBE_INTERVAL);
    if !recent && !cache.reading {
        cache.reading = true;
        if std::thread::Builder::new()
            .name("synapta-hardware-info".into())
            .spawn(|| {
                let result = std::panic::catch_unwind(read_inventory).ok().flatten();
                let mut cache = CACHE.lock().unwrap();
                cache.succeeded = result.is_some();
                if let Some(inventory) = result {
                    cache.value = Some(inventory);
                }
                cache.last_probe = Some(Instant::now());
                cache.reading = false;
                READY.notify_all();
            })
            .is_err()
        {
            cache.reading = false;
            cache.succeeded = false;
            cache.last_probe = Some(Instant::now());
        }
    }
    let (cache, _) = READY
        .wait_timeout_while(cache, timeout, |state| state.reading)
        .unwrap();
    let status = match (cache.reading, cache.succeeded, &cache.value) {
        (false, true, Some(_)) => Status::Fresh,
        (_, _, Some(_)) => Status::Stale,
        (true, _, None) => Status::TimedOut,
        _ => Status::Unavailable,
    };
    Snapshot {
        status,
        inventory: cache.value.clone(),
    }
}

fn read_inventory() -> Option<Inventory> {
    #[cfg(windows)]
    return windows::collect();
    #[cfg(target_os = "linux")]
    return linux::collect();
    #[cfg(not(any(target_os = "linux", windows)))]
    return None;
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn cpu_and_ram_are_reported_in_common_units() {
        let (cpu, memory) = usage().unwrap();
        assert!(cpu.logical_cores > 0);
        assert!(cpu.usage_percent.is_finite());
        assert!(memory.total_bytes > 0);
        assert!(memory.available_bytes <= memory.total_bytes);
    }
}
