use crate::{Disk, Driver, Gpu, Inventory, MemoryModule, Processor};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) fn collect() -> Option<Inventory> {
    let sys = Path::new("/sys");
    if !sys.is_dir() {
        return None;
    }
    let fields = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let name = fields
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find_map(|(key, value)| {
            matches!(key.trim(), "model name" | "Hardware").then(|| value.trim().to_string())
        })
        .or_else(|| read(Path::new("/proc/device-tree/model")));
    let scaling_driver = entries(&sys.join("devices/system/cpu/cpufreq"))
        .into_iter()
        .find_map(|path| read(&path.join("scaling_driver")));
    let processors = vec![Processor {
        name,
        cores: sysinfo::System::physical_core_count()
            .ok()
            .and_then(|value| value.try_into().ok()),
        threads: std::thread::available_parallelism()
            .ok()
            .and_then(|value| value.get().try_into().ok()),
        driver: scaling_driver.map(|name| Driver {
            name: Some(name),
            ..Driver::default()
        }),
    }];
    Some(Inventory {
        processors,
        memory_modules: memory(sys),
        physical_disks: disks(sys),
        gpus: gpus(sys),
    })
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    files.sort_unstable();
    files
}

fn read(path: &Path) -> Option<String> {
    let value = fs::read_to_string(path).ok()?;
    let value = value.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    (!value.is_empty()).then(|| value.to_string())
}

fn number<T: std::str::FromStr>(path: &Path) -> Option<T> {
    read(path)?.parse().ok()
}

fn hex(path: &Path) -> Option<u16> {
    u16::from_str_radix(read(path)?.trim_start_matches("0x"), 16).ok()
}

fn driver(device: &Path) -> Option<Driver> {
    let link = device.join("driver");
    let target = fs::read_link(&link).ok()?;
    Some(Driver {
        name: Some(target.file_name()?.to_string_lossy().into_owned()),
        version: read(&link.join("module/version")),
        ..Driver::default()
    })
}

fn memory(sys: &Path) -> Vec<MemoryModule> {
    entries(&sys.join("devices/system/edac/mc"))
        .into_iter()
        .flat_map(|mc| entries(&mc))
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("dimm"))
        })
        .filter_map(|path| {
            let size = number::<u64>(&path.join("size"))?.checked_mul(1024 * 1024)?;
            (size != 0).then(|| MemoryModule {
                slot: read(&path.join("dimm_label")),
                capacity_bytes: Some(size),
                memory_type: read(&path.join("dimm_mem_type")),
                ..MemoryModule::default()
            })
        })
        .collect()
}

fn disks(sys: &Path) -> Vec<Disk> {
    entries(&sys.join("block"))
        .into_iter()
        .filter_map(|path| {
            let resolved = path.canonicalize().ok()?;
            let location = resolved.to_string_lossy();
            if location.contains("/virtual/block/") {
                return None;
            }
            let device = path.join("device");
            let kernel_name = path.file_name()?.to_string_lossy();
            let transport = if kernel_name.starts_with("nvme") {
                Some("NVMe")
            } else if kernel_name.starts_with("mmcblk") {
                Some("MMC")
            } else if location.split('/').any(|part| part.starts_with("usb")) {
                Some("USB")
            } else if location.split('/').any(|part| part.starts_with("virtio")) {
                Some("VirtIO")
            } else if location.split('/').any(|part| part.starts_with("ata")) {
                Some("ATA")
            } else {
                None
            };
            Some(Disk {
                name: read(&device.join("model"))
                    .or_else(|| read(&device.join("name")))
                    .or_else(|| Some(kernel_name.into_owned())),
                bytes: number::<u64>(&path.join("size"))
                    .and_then(|sectors| sectors.checked_mul(512)),
                transport: transport.map(str::to_string),
                removable: number::<u8>(&path.join("removable")).map(|value| value != 0),
                driver: driver(&device),
            })
        })
        .collect()
}

fn gpus(sys: &Path) -> Vec<Gpu> {
    entries(&sys.join("class/drm"))
        .into_iter()
        .filter_map(|path| {
            path.file_name()?
                .to_str()?
                .strip_prefix("card")?
                .parse::<u32>()
                .ok()?;
            let device = path.join("device");
            let driver = driver(&device);
            let name = read(&device.join("of_node/compatible"))
                .map(|names| names.split('\0').next().unwrap_or("").to_string())
                .or_else(|| driver.as_ref().and_then(|driver| driver.name.clone()));
            Some(Gpu {
                name,
                driver,
                vendor_id: hex(&device.join("vendor")),
                device_id: hex(&device.join("device")),
                dedicated_bytes: number(&device.join("mem_info_vram_total")),
                ..Gpu::default()
            })
        })
        .collect()
}
