//! เทียบภาพสองภาพขนาดเท่ากัน

use image::RgbaImage;
use serde::Serialize;

/// ความต่างต่อสีที่ถือว่าเป็น noise ของการวาดภาพ ไม่ใช่การเปลี่ยนจริง
const NOISE: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Area {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Area {
    pub fn around(point: (i32, i32), width: u32, height: u32) -> Area {
        Area {
            x: point.0 - width as i32 / 2,
            y: point.1 - height as i32 / 2,
            width,
            height,
        }
    }

    pub fn of(origin: (i32, i32), image: &RgbaImage) -> Area {
        Area {
            x: origin.0,
            y: origin.1,
            width: image.width(),
            height: image.height(),
        }
    }

    pub fn contains(&self, point: (i32, i32)) -> bool {
        let (dx, dy) = (point.0 - self.x, point.1 - self.y);
        dx >= 0 && dy >= 0 && (dx as u32) < self.width && (dy as u32) < self.height
    }

    fn right(&self) -> i32 {
        self.x + self.width as i32
    }

    fn bottom(&self) -> i32 {
        self.y + self.height as i32
    }

    pub fn intersect(&self, other: &Area) -> Option<Area> {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let (right, bottom) = (self.right().min(other.right()), self.bottom().min(other.bottom()));
        (right > x && bottom > y).then(|| Area {
            x,
            y,
            width: (right - x) as u32,
            height: (bottom - y) as u32,
        })
    }

    pub fn union(&self, other: &Area) -> Area {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Area {
            x,
            y,
            width: (self.right().max(other.right()) - x) as u32,
            height: (self.bottom().max(other.bottom()) - y) as u32,
        }
    }

    pub fn moved(&self, dx: i32, dy: i32) -> Area {
        Area {
            x: self.x + dx,
            y: self.y + dy,
            ..*self
        }
    }
}

/// กรอบที่เปลี่ยนภายใน `area` (พิกัดของภาพ) — None = เหมือนเดิม หรือเปลี่ยนแค่เคอร์เซอร์ข้อความ
pub(crate) fn changed_area(before: &RgbaImage, after: &RgbaImage, area: Area) -> Option<Area> {
    let area = area.intersect(&Area::of((0, 0), before))?;
    if before.dimensions() != after.dimensions() {
        return Some(area);
    }
    let stride = before.width() as usize * 4;
    let (left, right) = (area.x as usize, area.right() as usize);
    let (mut min_x, mut max_x, mut min_y, mut max_y, mut count) = (usize::MAX, 0, usize::MAX, 0, 0u32);
    for y in area.y as usize..area.bottom() as usize {
        let row = y * stride + left * 4..y * stride + right * 4;
        let (a, b) = (&before.as_raw()[row.clone()], &after.as_raw()[row]);
        if a == b {
            continue;
        }
        for (x, (p, q)) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).enumerate() {
            if (0..3).any(|c| p[c].abs_diff(q[c]) > NOISE) {
                min_x = min_x.min(left + x);
                max_x = max_x.max(left + x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
                count += 1;
            }
        }
    }
    if count == 0 {
        return None;
    }
    let changed = Area {
        x: min_x as i32,
        y: min_y as i32,
        width: (max_x - min_x + 1) as u32,
        height: (max_y - min_y + 1) as u32,
    };
    (!is_text_caret(changed, count)).then_some(changed)
}

/// เคอร์เซอร์ข้อความกะพริบเองตลอดเวลา: เส้นตั้งบาง หรือขีดล่างของ console
fn is_text_caret(changed: Area, count: u32) -> bool {
    let Area { width, height, .. } = changed;
    let bar = width <= 4 && (8..=64).contains(&height) && height >= width * 4;
    let underscore = height <= 4 && (6..=20).contains(&width) && width >= height * 2;
    (bar || underscore) && count * 4 >= width * height * 3
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    const ALL: Area = Area {
        x: 0,
        y: 0,
        width: 200,
        height: 100,
    };

    fn blank() -> RgbaImage {
        RgbaImage::from_pixel(200, 100, Rgba([240, 240, 240, 255]))
    }

    fn painted(x: u32, y: u32, width: u32, height: u32) -> RgbaImage {
        let mut image = blank();
        for (px, py) in (y..y + height).flat_map(|py| (x..x + width).map(move |px| (px, py))) {
            image.put_pixel(px, py, Rgba([0, 0, 0, 255]));
        }
        image
    }

    #[test]
    fn finds_the_changed_rectangle_only_inside_the_area() {
        let after = painted(50, 20, 30, 10);
        let expected = Area {
            x: 50,
            y: 20,
            width: 30,
            height: 10,
        };
        assert_eq!(changed_area(&blank(), &after, ALL), Some(expected));
        let elsewhere = Area { x: 100, ..ALL };
        assert_eq!(changed_area(&blank(), &after, elsewhere), None);
        assert_eq!(changed_area(&blank(), &blank(), ALL), None);
    }

    #[test]
    fn ignores_noise_and_a_blinking_caret_but_not_a_moved_caret_or_text() {
        let noise = RgbaImage::from_pixel(200, 100, Rgba([242, 238, 240, 255]));
        assert_eq!(changed_area(&blank(), &noise, ALL), None);
        assert_eq!(changed_area(&blank(), &painted(60, 30, 1, 16), ALL), None);
        assert_eq!(changed_area(&blank(), &painted(60, 30, 8, 2), ALL), None);
        assert!(changed_area(&painted(60, 30, 1, 16), &painted(75, 30, 1, 16), ALL).is_some());
        assert!(changed_area(&blank(), &painted(60, 30, 8, 12), ALL).is_some());
    }

    #[test]
    fn an_area_outside_the_image_is_clipped_and_a_resized_image_counts_as_changed() {
        let corner = Area::around((0, 0), 160, 120);
        assert!(changed_area(&blank(), &painted(10, 10, 20, 20), corner).is_some());
        assert!(changed_area(&blank(), &RgbaImage::new(100, 100), ALL).is_some());
        assert_eq!(changed_area(&blank(), &painted(0, 0, 9, 9), ALL.moved(500, 0)), None);
    }

    #[test]
    fn areas_combine_across_negative_coordinates() {
        let left = Area { x: -200, ..ALL };
        assert_eq!(left.intersect(&ALL), None);
        assert_eq!(
            left.union(&ALL),
            Area {
                x: -200,
                width: 400,
                ..ALL
            }
        );
        assert!(left.contains((-1, 0)) && !left.contains((0, 0)));
    }
}
