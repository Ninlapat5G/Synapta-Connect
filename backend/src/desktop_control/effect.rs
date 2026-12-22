//! หลังส่ง input แล้วหน้าจอเปลี่ยนจริงหรือไม่ — Windows รับ event เข้าคิวไม่ได้แปลว่าแอปตอบสนอง

use super::{
    desktop::{self, Foreground},
    frame_diff::{Area, changed_area},
    owner_watch::Interrupt,
};
use crate::screen;
use image::RgbaImage;
use serde_json::{Map, Value, json};
use std::time::{Duration, Instant};

/// รอแอปตอบสนองนานสุดเท่านี้ก่อนสรุปว่าไม่เปลี่ยน
const WATCH: Duration = Duration::from_millis(700);
const STEP: Duration = Duration::from_millis(70);
/// เมนูและ dropdown เปิดออกนอกหน้าต่างหน้าสุดได้ จึงดูรอบเมาส์ด้วย
const NEAR_POINTER: (u32, u32) = (320, 240);

/// สภาพจอก่อนส่ง input
pub(crate) struct Before {
    point: Option<(i32, i32)>,
    front: Option<Foreground>,
    shot: Option<Shot>,
}

struct Shot {
    monitor: u32,
    origin: (i32, i32),
    image: RgbaImage,
}

impl Before {
    /// `point` = จุดที่เมาส์จะไป; None = คีย์บอร์ด ดูที่หน้าต่างหน้าสุด
    pub fn capture(point: Option<(i32, i32)>) -> Before {
        let front = desktop::foreground();
        let place = point.or_else(|| front.as_ref().map(|window| middle(&window.area)));
        let shot = screen::capture_monitor_at(place)
            .ok()
            .map(|(monitor, origin, image)| Shot { monitor, origin, image });
        Before { point, front, shot }
    }

    /// รอดูผลแล้วใส่ `effect`, `focused` และ `changed_area` ลงในคำตอบ
    pub fn observe(self, owner: &Interrupt, reply: &mut Map<String, Value>) {
        let deadline = Instant::now() + WATCH;
        let (effect, area) = loop {
            std::thread::sleep(STEP);
            let now = desktop::foreground();
            let moved_focus = self.front.as_ref().map(|w| w.id) != now.as_ref().map(|w| w.id);
            let compared = self.compare(now.as_ref());
            if moved_focus || matches!(compared, Some(Some(_))) {
                break ("changed", compared.flatten());
            }
            if Instant::now() >= deadline || owner.happened() {
                break (if compared.is_some() { "unchanged" } else { "unknown" }, None);
            }
        };
        reply.insert("effect".into(), json!(effect));
        reply.insert("focused".into(), json!(desktop::foreground()));
        if let Some(area) = area {
            reply.insert("changed_area".into(), json!(area));
        }
    }

    /// None = จับภาพไม่ได้ จึงบอกไม่ได้
    fn compare(&self, now: Option<&Foreground>) -> Option<Option<Area>> {
        let before = self.shot.as_ref()?;
        let after = screen::capture_monitor_by_id(before.monitor).ok()?;
        // นับเฉพาะหน้าต่างที่ใช้งานกับรอบเมาส์: นาฬิกาหรือวิดีโอที่อื่นไม่ใช่ผลของ input นี้
        let windows = [self.front.as_ref(), now].into_iter().flatten().map(|w| w.area);
        let pointer = self.point.map(|p| Area::around(p, NEAR_POINTER.0, NEAR_POINTER.1));
        Some(changed_in(&before.image, &after, before.origin, windows.chain(pointer)))
    }
}

fn middle(area: &Area) -> (i32, i32) {
    (area.x + area.width as i32 / 2, area.y + area.height as i32 / 2)
}

/// กรอบรวมของสิ่งที่เปลี่ยนใน `areas` (พิกัดจอ)
fn changed_in(
    before: &RgbaImage,
    after: &RgbaImage,
    origin: (i32, i32),
    areas: impl Iterator<Item = Area>,
) -> Option<Area> {
    areas
        .filter_map(|area| changed_area(before, after, area.moved(-origin.0, -origin.1)))
        .reduce(|a, b| a.union(&b))
        .map(|area| area.moved(origin.0, origin.1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn only_changes_in_the_watched_areas_count_and_use_screen_coordinates() {
        let origin = (-1000, 50);
        let before = RgbaImage::new(1000, 800);
        let mut after = before.clone();
        for (x, y) in (20..60).flat_map(|y| (900..980).map(move |x| (x, y))) {
            after.put_pixel(x, y, Rgba([255, 255, 255, 255]));
        }
        let window = Area {
            x: -900,
            y: 100,
            width: 400,
            height: 300,
        };
        assert_eq!(changed_in(&before, &after, origin, [window].into_iter()), None);
        let near = Area::around((-60, 90), 320, 240);
        let changed = Area {
            x: -100,
            y: 70,
            width: 80,
            height: 40,
        };
        assert_eq!(
            changed_in(&before, &after, origin, [window, near].into_iter()),
            Some(changed)
        );
    }
}
