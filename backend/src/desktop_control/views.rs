//! ภาพที่เคยส่งให้ agent — ก่อนส่ง input ตรวจว่าสิ่งที่ agent เห็นยังอยู่ตรงนั้นจริง

use super::{
    STALE_FRAME, desktop,
    frame_diff::{Area, changed_area},
};
use crate::{
    rpc::{Res, RpcError},
    screen::{self, Target},
};
use image::RgbaImage;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

/// เทียบเฉพาะรอบจุดคลิก — นาฬิกาหรือวิดีโอที่อื่นบนจอต้องไม่ขวางการคลิก
const CHECK_WIDTH: u32 = 160;
const CHECK_HEIGHT: u32 = 120;
/// ภาพ 1080p ดิบใช้ 8 MB; เก็บได้หลาย agent แต่ไม่ให้ helper กินแรมเกินนี้
const MAX_BYTES: usize = 96 * 1024 * 1024;
/// จอที่กำลังวาดอยู่ให้เวลานิ่งก่อนตัดสิน
const SETTLE_STEP: Duration = Duration::from_millis(120);
const SETTLE_TRIES: usize = 3;

struct View {
    id: String,
    image: RgbaImage,
    origin: (i32, i32),
    target: Target,
    foreground: Option<u32>,
}

static VIEWS: Mutex<VecDeque<Arc<View>>> = Mutex::new(VecDeque::new());

/// จำภาพไว้ (ขนาดเต็ม ก่อนย่อ) แล้วคืนรหัสที่ผู้เรียกส่งกลับมาเป็น `view_id`
pub(crate) fn remember(image: RgbaImage, origin: (i32, i32), target: Target) -> String {
    let id = crate::hex::random_id(16);
    let view = Arc::new(View {
        id: id.clone(),
        image,
        origin,
        target,
        foreground: desktop::foreground().map(|window| window.id),
    });
    let mut views = VIEWS.lock().unwrap_or_else(|e| e.into_inner());
    views.push_back(view);
    while views.len() > 1 && views.iter().map(|view| view.image.as_raw().len()).sum::<usize>() > MAX_BYTES {
        views.pop_front();
    }
    id
}

fn stale(why: &str) -> RpcError {
    RpcError::new(
        STALE_FRAME,
        format!("{why} — ยังไม่ได้ส่ง input กรุณาจับภาพใหม่แล้วตัดสินใจอีกครั้ง"),
    )
}

/// ตรวจก่อนส่ง input: `points` = จุดที่จะคลิก/ลาก (ว่าง = คีย์บอร์ด ซึ่งไปที่หน้าต่างหน้าสุด)
pub(crate) fn check(view_id: &str, points: &[(i32, i32)]) -> Res<()> {
    let view = VIEWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|view| view.id == view_id)
        .cloned()
        .ok_or_else(|| stale("ภาพที่อ้างถึงเก่าเกินไป"))?;
    if points.is_empty() {
        return match desktop::foreground() {
            Some(now) if view.foreground.is_some_and(|then| then != now.id) => {
                Err(stale(&format!("หน้าต่างที่รับคีย์บอร์ดเปลี่ยนเป็น \"{}\"", now.title)))
            }
            _ => Ok(()),
        };
    }
    for &point in points {
        if !Area::of(view.origin, &view.image).contains(point) {
            return Err(stale("จุดนี้อยู่นอกภาพที่จับไว้"));
        }
        check_window(&view, point)?;
        check_pixels(&view, point)?;
    }
    Ok(())
}

/// ภาพของหน้าต่างถ่ายได้แม้ถูกบัง แต่คลิกจะไปโดนหน้าต่างที่บังอยู่
fn check_window(view: &View, point: (i32, i32)) -> Res<()> {
    let Target::Window { id, pid } = view.target else {
        return Ok(());
    };
    match desktop::window_at(point) {
        // เมนู/กล่องโต้ตอบของโปรแกรมเดียวกันเป็นหน้าต่างแยก จึงยอมรับ pid เดียวกันด้วย
        Some(hit) if hit.id != id && hit.pid != pid => Err(stale(&format!(
            "จุดนี้ถูกหน้าต่าง \"{}\" บังอยู่ (ใช้ input.focus_window ดึงหน้าต่างขึ้นมาก่อน)",
            hit.title
        ))),
        _ => Ok(()),
    }
}

fn check_pixels(view: &View, point: (i32, i32)) -> Res<()> {
    let wanted = Area::around(point, CHECK_WIDTH, CHECK_HEIGHT)
        .intersect(&Area::of(view.origin, &view.image))
        .ok_or_else(|| stale("จุดนี้อยู่นอกภาพที่จับไว้"))?;
    let then = crop(&view.image, wanted.moved(-view.origin.0, -view.origin.1));
    let now = || -> Res<RgbaImage> {
        screen::capture_area(view.target, view.origin, wanted)?.ok_or_else(|| stale("หน้าต่างหรือจอในภาพย้ายที่หรือถูกปิดไปแล้ว"))
    };
    match compare_when_settled(&then, now, || std::thread::sleep(SETTLE_STEP))? {
        true => Ok(()),
        false => Err(stale("หน้าจอตรงจุดนี้เปลี่ยนไปจากภาพ")),
    }
}

fn crop(image: &RgbaImage, area: Area) -> RgbaImage {
    image::imageops::crop_imm(image, area.x as u32, area.y as u32, area.width, area.height).to_image()
}

/// true = ส่ง input ได้ · จุดที่ขยับไม่หยุด (วิดีโอ, แอนิเมชัน) เทียบไม่ได้ จึงไม่ขวาง ไม่งั้นจะคลิกมันไม่ได้ตลอดไป
fn compare_when_settled(
    then: &RgbaImage,
    mut now: impl FnMut() -> Res<RgbaImage>,
    mut wait: impl FnMut(),
) -> Res<bool> {
    let whole = Area::of((0, 0), then);
    let mut latest = now()?;
    if changed_area(then, &latest, whole).is_none() {
        return Ok(true);
    }
    for _ in 0..SETTLE_TRIES {
        wait();
        let next = now()?;
        if changed_area(then, &next, whole).is_none() {
            return Ok(true);
        }
        if changed_area(&latest, &next, whole).is_none() {
            return Ok(false);
        }
        latest = next;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn shade(value: u8) -> RgbaImage {
        RgbaImage::from_pixel(40, 40, Rgba([value, value, value, 255]))
    }

    fn compare(later: &[u8]) -> bool {
        let mut frames = later.iter().map(|value| Ok(shade(*value)));
        compare_when_settled(&shade(10), || frames.next().expect("no more captures expected"), || {}).unwrap()
    }

    #[test]
    fn a_settled_change_is_stale_but_live_content_and_a_passing_flash_are_not() {
        assert!(compare(&[10]));
        assert!(!compare(&[90, 90]));
        assert!(compare(&[90, 10]));
        assert!(!compare(&[90, 120, 120]));
        assert!(compare(&[90, 120, 150, 180]));
    }

    #[test]
    fn an_unknown_view_is_stale_and_old_views_make_room() {
        assert_eq!(check("missing", &[(1, 1)]).unwrap_err().code, STALE_FRAME);
        let target = Target::Window { id: 1, pid: 1 };
        // 40 MB ต่อภาพ: ภาพแรกต้องถูกทิ้งเมื่อภาพที่สามมาถึง
        let big = || RgbaImage::new(5000, 2000);
        let first = remember(big(), (0, 0), target);
        let (_, third) = (remember(big(), (0, 0), target), remember(big(), (0, 0), target));
        let kept = |id: &str| VIEWS.lock().unwrap().iter().any(|view| view.id == id);
        assert!(!kept(&first) && kept(&third));
        VIEWS.lock().unwrap().clear();
    }

    #[test]
    fn a_point_outside_the_view_is_refused() {
        let id = remember(shade(1), (100, 100), Target::Window { id: 1, pid: 1 });
        assert_eq!(check(&id, &[(5, 5)]).unwrap_err().code, STALE_FRAME);
    }
}
