//! คำสั่งระดับระบบปฏิบัติการที่ enigo/xcap ไม่มีให้หรือทำไม่ถูก

use super::frame_diff::Area;
use crate::rpc::Res;
#[cfg(not(windows))]
use crate::rpc::RpcError;
use enigo::{Enigo, Settings};
use serde::Serialize;

/// หน้าต่างหน้าสุด — `id` ตรงกับ `screen.list`
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Foreground {
    pub id: u32,
    pub pid: u32,
    pub title: String,
    #[serde(skip)]
    pub area: Area,
}

/// ตัวส่ง input ที่ติดเครื่องหมายของ Connect ไว้ทุก event
pub(crate) fn input_device() -> Res<Enigo> {
    Ok(Enigo::new(&Settings {
        windows_dw_extra_info: Some(super::INPUT_MARKER),
        ..Settings::default()
    })?)
}

#[cfg(windows)]
pub(crate) use windows_desktop::*;

#[cfg(windows)]
mod windows_desktop {
    use super::*;
    use crate::{
        desktop_control::INPUT_MARKER,
        rpc::{INTERNAL, RpcError},
    };
    use std::time::{Duration, Instant};
    use windows::Win32::{
        Foundation::{HWND, POINT, RECT},
        UI::{
            Input::KeyboardAndMouse::{
                INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_MOVE,
                MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput,
            },
            WindowsAndMessaging::{
                GA_ROOT, GetAncestor, GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowRect,
                GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
                SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_RESTORE, SetForegroundWindow, ShowWindowAsync,
                WindowFromPoint,
            },
        },
    };

    fn describe(window: HWND) -> Option<Foreground> {
        if window.is_invalid() {
            return None;
        }
        let (mut pid, mut title, mut rect) = (0, [0u16; 256], RECT::default());
        let length = unsafe {
            GetWindowThreadProcessId(window, Some(&mut pid));
            GetWindowRect(window, &mut rect).ok()?;
            GetWindowTextW(window, &mut title)
        };
        Some(Foreground {
            id: window.0 as usize as u32,
            pid,
            title: String::from_utf16_lossy(&title[..length as usize]),
            area: Area {
                x: rect.left,
                y: rect.top,
                width: (rect.right - rect.left).max(0) as u32,
                height: (rect.bottom - rect.top).max(0) as u32,
            },
        })
    }

    pub(crate) fn foreground() -> Option<Foreground> {
        describe(unsafe { GetForegroundWindow() })
    }

    /// หน้าต่างชั้นนอกสุดที่จะได้รับคลิกตรงจุดนี้
    pub(crate) fn window_at(point: (i32, i32)) -> Option<Foreground> {
        let point = POINT { x: point.0, y: point.1 };
        describe(unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) })
    }

    pub(crate) fn cursor() -> Option<(i32, i32)> {
        let mut point = POINT::default();
        unsafe { GetCursorPos(&mut point) }.ok()?;
        Some((point.x, point.y))
    }

    /// ค่าบนแกน 0–65535 ที่ Windows แปลงกลับ (ปัดลง) ได้พิกเซลเดิมพอดี — None = อยู่นอกจอ
    fn axis(pixel: i32, start: i32, length: i32) -> Option<i32> {
        let offset = u64::try_from(i64::from(pixel) - i64::from(start)).ok()?;
        let length = u64::try_from(length).ok()?;
        (offset < length).then(|| {
            let first = (offset << 16).div_ceil(length);
            let middle = ((2 * offset + 1) << 15) / length;
            first.max(middle) as i32
        })
    }

    fn send_mouse(dx: i32, dy: i32, flags: MOUSE_EVENT_FLAGS) -> bool {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    dwFlags: flags,
                    dwExtraInfo: INPUT_MARKER,
                    ..Default::default()
                },
            },
        };
        unsafe { SendInput(&[input], size_of::<INPUT>() as i32) == 1 }
    }

    /// enigo 0.6.1 คิดพิกัดจากจอหลักจอเดียว เมาส์จึงไปผิดที่บนจอที่สอง — ส่งเองโดยอ้าง virtual desktop ทั้งผืน
    pub(crate) fn move_pointer(_: &mut Enigo, point: (i32, i32)) -> Res<()> {
        let (left, top, width, height) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        let (Some(x), Some(y)) = (axis(point.0, left, width), axis(point.1, top, height)) else {
            return Err(RpcError::invalid(format!("จุด {},{} อยู่นอกหน้าจอ", point.0, point.1)));
        };
        if !send_mouse(x, y, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK) {
            return Err(RpcError::new(
                crate::display::SCREEN_INPUT_UNAVAILABLE,
                "Windows ไม่รับคำสั่งเลื่อนเมาส์ อาจเกิดจากหน้าต่างใช้สิทธิ์สูงกว่าโปรเซสที่ส่งอินพุต (UIPI)",
            ));
        }
        Ok(())
    }

    /// ดึงหน้าต่างขึ้นหน้าสุด (คืนจากการย่อด้วย)
    pub(crate) fn activate(id: u32) -> Res<()> {
        let window = HWND(id as usize as *mut _);
        if !unsafe { IsWindow(Some(window)) }.as_bool() {
            return Err(RpcError::invalid("หน้าต่างนี้ถูกปิดไปแล้ว"));
        }
        unsafe {
            if IsIconic(window).as_bool() {
                let _ = ShowWindowAsync(window, SW_RESTORE);
            }
        }
        for _ in 0..3 {
            // Windows ให้เฉพาะโปรเซสที่เพิ่งส่ง input เปลี่ยนหน้าต่างหน้าสุดได้ — ส่ง event เปล่าเพื่อให้มีสิทธิ์
            send_mouse(0, 0, MOUSEEVENTF_MOVE);
            unsafe {
                let _ = SetForegroundWindow(window);
            }
            let deadline = Instant::now() + Duration::from_millis(300);
            while Instant::now() < deadline {
                let front = unsafe { GetForegroundWindow() };
                if front == window || unsafe { GetAncestor(front, GA_ROOT) } == window {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        Err(RpcError::new(
            INTERNAL,
            "Windows ไม่ยอมให้หน้าต่างนี้ขึ้นมาหน้าสุด (อาจมีกล่องโต้ตอบขวางอยู่)",
        ))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn every_pixel_of_a_multi_monitor_desktop_maps_back_to_itself() {
            // สองจอ โดยจอที่สองอยู่ซ้าย/บนของจอหลัก (พิกัดติดลบ)
            for (start, length) in [(0, 1536), (-1920, 4480), (-1080, 2520), (0, 7680), (-7680, 15360)] {
                for pixel in start..start + length {
                    let sent = i64::from(axis(pixel, start, length).unwrap());
                    assert!(sent <= 65535);
                    assert_eq!(((sent * i64::from(length)) >> 16) as i32 + start, pixel);
                }
                assert_eq!(axis(start - 1, start, length), None);
                assert_eq!(axis(start + length, start, length), None);
            }
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn foreground() -> Option<Foreground> {
    let window = xcap::Window::all()
        .ok()?
        .into_iter()
        .find(|w| w.is_focused().unwrap_or(false))?;
    Some(Foreground {
        id: window.id().ok()?,
        pid: window.pid().ok()?,
        title: window.title().unwrap_or_default(),
        area: Area {
            x: window.x().ok()?,
            y: window.y().ok()?,
            width: window.width().ok()?,
            height: window.height().ok()?,
        },
    })
}

#[cfg(not(windows))]
pub(crate) fn window_at(_: (i32, i32)) -> Option<Foreground> {
    None
}

#[cfg(not(windows))]
pub(crate) fn cursor() -> Option<(i32, i32)> {
    use enigo::Mouse;
    input_device().ok()?.location().ok()
}

#[cfg(not(windows))]
pub(crate) fn move_pointer(device: &mut Enigo, point: (i32, i32)) -> Res<()> {
    use enigo::{Coordinate, Mouse};
    Ok(device.move_mouse(point.0, point.1, Coordinate::Abs)?)
}

#[cfg(not(windows))]
pub(crate) fn activate(_: u32) -> Res<()> {
    Err(RpcError::new(
        crate::rpc::NOT_AVAILABLE,
        "input.focus_window ใช้ได้เฉพาะบน Windows",
    ))
}
