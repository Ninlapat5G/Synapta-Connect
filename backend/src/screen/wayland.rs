//! จับภาพบน Wayland ผ่าน wlr-screencopy (labwc, sway, Wayfire — protocol เดียวกับ grim)
//!
//! xcap 0.9 นับจอผ่าน X11 เสมอ จึงล้มบน Wayland ที่ไม่มี DISPLAY (Pi 5 + labwc) — ไฟล์นี้ทำแทนทั้ง list และ capture
//! พิกัดที่ส่งออก (x, y, origin) เป็น logical ของ Wayland ส่วนภาพเป็นพิกเซลจริงของจอ

use super::{CaptureParams, Frame};
use crate::{
    display::SCREEN_INPUT_UNAVAILABLE,
    rpc::{NOT_AVAILABLE, Res, RpcError},
};
use libwayshot_xcap::{WayshotConnection, region::Size};
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    fmt::Display,
    os::unix::{fs::FileTypeExt, net::UnixStream},
    path::{Path, PathBuf},
};
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry::{self, WlRegistry},
};

/// ขาด xdg-output แล้ว libwayshot panic, ขาด screencopy ก็จับไม่ได้ — GNOME/KDE ไม่มีตัวแรก
const REQUIRED_PROTOCOLS: [&str; 2] = ["zwlr_screencopy_manager_v1", "zxdg_output_manager_v1"];

/// socket ของ Wayland ที่จะใช้: WAYLAND_DISPLAY ก่อน ไม่มีก็หาใน runtime dir ของผู้ใช้นี้
/// (เปิด Portable ผ่าน SSH จะไม่ได้ env ของหน้าจอมาด้วย) — ไม่หาเมื่อมี DISPLAY เพราะนั่นคือ session X11
pub fn socket(has_x11: bool) -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() })));
    find_socket(std::env::var_os("WAYLAND_DISPLAY").as_deref(), has_x11, &runtime)
}

fn find_socket(wayland_display: Option<&OsStr>, has_x11: bool, runtime: &Path) -> Option<PathBuf> {
    if let Some(name) = wayland_display.filter(|name| !name.is_empty()) {
        // join คืน path เดิมเมื่อ WAYLAND_DISPLAY เป็น path เต็ม (ตามสเปกของ libwayland)
        return Some(runtime.join(name));
    }
    if has_x11 {
        return None;
    }
    let mut sockets: Vec<PathBuf> = std::fs::read_dir(runtime)
        .ok()?
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("wayland-") && !name.ends_with(".lock"))
        })
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_socket()))
        .map(|entry| entry.path())
        .collect();
    sockets.sort();
    sockets.into_iter().next()
}

/// ผลของการต่อ compositor: `Unsupported` = ต่อได้แต่ไม่มี protocol ที่ต้องใช้ (ผู้เรียกถอยไป X11 ได้)
pub enum Open {
    Ready(Session),
    Unsupported(String),
}

pub struct Session {
    shot: WayshotConnection,
}

impl Session {
    pub fn connect(socket: &Path) -> Res<Open> {
        let stream =
            UnixStream::connect(socket).map_err(|e| wayland_error(format!("ต่อ {} ไม่ได้: {e}", socket.display())))?;
        let conn = Connection::from_socket(stream).map_err(wayland_error)?;
        let missing = missing_protocols(&conn)?;
        if !missing.is_empty() {
            return Ok(Open::Unsupported(missing.join(", ")));
        }
        let shot = WayshotConnection::from_connection(conn).map_err(wayland_error)?;
        Ok(Open::Ready(Session { shot }))
    }

    pub fn list(&self) -> Value {
        let outputs = self.shot.get_all_outputs();
        let primary = primary_index(outputs.iter().map(|o| o.logical_region.inner.position));
        let monitors: Vec<Value> = outputs
            .iter()
            .enumerate()
            .map(|(index, output)| {
                let region = output.logical_region.inner;
                json!({"id": monitor_id(&output.name), "name": output.name,
                       "x": region.position.x, "y": region.position.y,
                       "width": region.size.width, "height": region.size.height,
                       "scale_factor": scale_factor(output.physical_size, region.size),
                       "is_primary": index == primary})
            })
            .collect();
        json!({"monitors": monitors, "windows": [], "windows_supported": false})
    }

    pub fn capture(&self, p: &CaptureParams) -> Res<Frame> {
        if p.by_window() {
            return Err(RpcError::new(
                NOT_AVAILABLE,
                "Wayland ยังจับภาพรายหน้าต่างไม่ได้ — ระบุ monitor จาก screen.list แทน",
            ));
        }
        let outputs = self.shot.get_all_outputs();
        let output = match p.monitor {
            Some(id) => outputs.iter().find(|o| monitor_id(&o.name) == id),
            None => outputs.get(primary_index(outputs.iter().map(|o| o.logical_region.inner.position))),
        }
        .ok_or_else(|| RpcError::invalid("ไม่พบจอที่ระบุ"))?;
        // screenshot_outputs (ไม่ใช่ screenshot_single_output) หมุนภาพตาม transform ของจอให้ด้วย
        let image = self
            .shot
            .screenshot_outputs(std::slice::from_ref(output), false)
            .map_err(wayland_error)?
            .to_rgba8();
        let region = output.logical_region.inner;
        Ok(Frame {
            image,
            origin: (region.position.x, region.position.y),
            coord_width: region.size.width,
        })
    }
}

struct Registry;

impl Dispatch<WlRegistry, GlobalListContents> for Registry {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

fn missing_protocols(conn: &Connection) -> Res<Vec<&'static str>> {
    let (globals, _queue) = registry_queue_init::<Registry>(conn).map_err(wayland_error)?;
    Ok(globals.contents().with_list(|list| {
        REQUIRED_PROTOCOLS
            .into_iter()
            .filter(|name| !list.iter().any(|global| global.interface == *name))
            .collect()
    }))
}

fn wayland_error(e: impl Display) -> RpcError {
    RpcError::new(SCREEN_INPUT_UNAVAILABLE, format!("จับภาพผ่าน Wayland ไม่ได้: {e}"))
}

/// Wayland ไม่มี id ถาวรของจอ — คิดจากชื่อ connector (HDMI-A-1) ด้วย FNV-1a ให้คงที่ข้ามการเชื่อมต่อและการเสียบจอเพิ่ม
fn monitor_id(name: &str) -> u32 {
    name.bytes()
        .fold(0x811c_9dc5, |hash, byte| (hash ^ byte as u32).wrapping_mul(0x0100_0193))
}

/// Wayland ไม่มี "จอหลัก" — ถือจอที่อยู่มุม (0, 0) ของ layout ไม่มีก็จอแรก
fn primary_index(positions: impl Iterator<Item = libwayshot_xcap::region::Position>) -> usize {
    positions
        .enumerate()
        .find(|(_, at)| at.x == 0 && at.y == 0)
        .map_or(0, |(index, _)| index)
}

/// เทียบด้านยาวกับด้านยาว เพราะ physical_size เป็นขนาดก่อนหมุนจอ ส่วน logical หมุนแล้ว
fn scale_factor(physical: Size, logical: Size) -> f64 {
    let longest = |size: Size| size.width.max(size.height) as f64;
    if longest(logical) == 0.0 {
        1.0
    } else {
        longest(physical) / longest(logical)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libwayshot_xcap::region::Position;
    use std::os::unix::net::UnixListener;

    struct TempDir(PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir() -> TempDir {
        let dir = std::env::temp_dir().join(format!("synapta-wayland-{}", crate::hex::random_id(8)));
        std::fs::create_dir(&dir).unwrap();
        TempDir(dir)
    }

    #[test]
    fn wayland_display_wins_and_may_be_a_full_path() {
        let runtime = Path::new("/run/user/1000");
        assert_eq!(
            find_socket(Some(OsStr::new("wayland-1")), true, runtime),
            Some(PathBuf::from("/run/user/1000/wayland-1"))
        );
        assert_eq!(
            find_socket(Some(OsStr::new("/tmp/w")), false, runtime),
            Some(PathBuf::from("/tmp/w"))
        );
    }

    #[test]
    fn x11_session_is_not_searched_for_wayland() {
        let dir = temp_dir();
        let _socket = UnixListener::bind(dir.0.join("wayland-0")).unwrap();
        assert_eq!(find_socket(None, true, &dir.0), None);
        assert_eq!(find_socket(Some(OsStr::new("")), true, &dir.0), None);
    }

    #[test]
    fn ssh_launch_finds_the_lowest_live_socket() {
        let dir = temp_dir();
        std::fs::write(dir.0.join("wayland-0"), "").unwrap(); // ไฟล์ธรรมดา ไม่ใช่ socket
        std::fs::write(dir.0.join("wayland-1.lock"), "").unwrap();
        let _two = UnixListener::bind(dir.0.join("wayland-2")).unwrap();
        let _one = UnixListener::bind(dir.0.join("wayland-1")).unwrap();
        assert_eq!(find_socket(None, false, &dir.0), Some(dir.0.join("wayland-1")));
        assert_eq!(find_socket(None, false, &dir.0.join("missing")), None);
    }

    #[test]
    fn monitor_id_is_fixed_by_connector_name() {
        // ห้ามเปลี่ยนสูตร: id ที่ผู้ใช้จดไว้จาก screen.list จะชี้ผิดจอ
        assert_eq!(monitor_id("HDMI-A-1"), 1_211_131_355);
        assert_ne!(monitor_id("HDMI-A-1"), monitor_id("HDMI-A-2"));
    }

    #[test]
    fn primary_is_the_output_at_the_origin() {
        let at = |x, y| Position { x, y };
        assert_eq!(primary_index([at(1920, 0), at(0, 0)].into_iter()), 1);
        assert_eq!(primary_index([at(-1920, 0), at(1920, 0)].into_iter()), 0);
        assert_eq!(primary_index(std::iter::empty()), 0);
    }

    #[test]
    fn scale_survives_rotated_outputs() {
        let size = |width, height| Size { width, height };
        assert_eq!(scale_factor(size(3840, 2160), size(1920, 1080)), 2.0);
        assert_eq!(scale_factor(size(1920, 1080), size(1080, 1920)), 1.0);
        assert_eq!(scale_factor(size(1920, 1080), size(0, 0)), 1.0);
    }
}
