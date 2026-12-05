use crate::{Gpu, Inventory};
use ::windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
};
use std::{os::windows::process::CommandExt, path::PathBuf, process::Command};

pub(super) fn collect() -> Option<Inventory> {
    let mut from_cim = cim();
    let graphics = graphics_inventory(
        from_cim
            .as_ref()
            .map(|data| &data.gpus[..])
            .unwrap_or_default(),
    );
    if let Some(graphics) = graphics {
        from_cim.get_or_insert_with(Inventory::default).gpus = graphics;
    }
    from_cim
}

fn cim() -> Option<Inventory> {
    let powershell = PathBuf::from(std::env::var_os("SystemRoot")?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    if !powershell.is_absolute() {
        return None;
    }
    let result = Command::new(powershell)
        .creation_flags(0x0800_0000)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("windows.ps1"),
        ])
        .output()
        .ok()?;
    if !result.status.success() {
        return None;
    }
    serde_json::from_slice(&result.stdout).ok()
}

fn graphics_inventory(cim: &[Gpu]) -> Option<Vec<Gpu>> {
    let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.ok()?;
    let mut gpus = Vec::new();
    let mut matched = vec![false; cim.len()];
    for index in 0..128 {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
            break;
        };
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        let vendor_id = desc.VendorId.try_into().ok();
        let device_id = desc.DeviceId.try_into().ok();
        let software = desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
        let match_cim = (!software && vendor_id.is_some() && device_id.is_some())
            .then(|| {
                cim.iter().enumerate().position(|(index, row)| {
                    !matched[index] && row.vendor_id == vendor_id && row.device_id == device_id
                })
            })
            .flatten();
        let driver = match_cim.and_then(|index| {
            matched[index] = true;
            cim[index].driver.clone()
        });
        let end = desc
            .Description
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(desc.Description.len());
        gpus.push(Gpu {
            name: Some(String::from_utf16_lossy(&desc.Description[..end])),
            vendor_id,
            device_id,
            dedicated_bytes: Some(desc.DedicatedVideoMemory as u64),
            shared_bytes: Some(desc.SharedSystemMemory as u64),
            software: Some(software),
            driver,
        });
    }
    gpus.extend(
        cim.iter()
            .zip(matched)
            .filter_map(|(row, found)| (!found).then(|| row.clone())),
    );
    Some(gpus)
}
