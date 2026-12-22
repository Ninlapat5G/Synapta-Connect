//! จังหวะของ input ที่ประกอบจากหลาย event: พิมพ์ข้อความและลากเมาส์

use std::time::Duration;

/// Windows 11 Notepad ทำตัวอักษรหายเมื่อส่งติดกันเร็วกว่า 10 ms (ค่าที่ DeskDive วัดไว้ เผื่อเป็น 15)
const KEY_GAP: Duration = Duration::from_millis(15);
/// พิมพ์ให้จบในเวลานี้ เผื่อเวลาจับภาพก่อนครบ HELPER_TIMEOUT (12 วินาที) ใน display.rs
const TYPING_BUDGET: Duration = Duration::from_secs(8);
/// ข้อความยาวกว่านี้ส่งทีละหลายตัว
const MAX_BATCHES: usize = 500;

#[derive(Debug, PartialEq)]
pub(crate) enum Stroke {
    Text(String),
    Enter,
    Tab,
}

impl Stroke {
    pub fn characters(&self) -> usize {
        match self {
            Stroke::Text(text) => text.chars().count(),
            _ => 1,
        }
    }
}

/// แบ่งข้อความเป็นชุดเล็ก และแยกการขึ้นบรรทัด/แท็บเป็นปุ่มจริง
///
/// บั๊กจริง (enigo 0.6.1 `text()`): `\n` กับ `\t` ถูกพิมพ์สองครั้ง และข้อความ 2,000 ตัวที่ส่งรวดเดียวหายไป 728 ตัว
/// (วัดบน Windows Server 2016) — ห้ามส่งข้อความทั้งก้อนให้ `text()` ตรง ๆ
pub(crate) fn typing_plan(text: &str) -> Vec<Stroke> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let batch = text.chars().count().div_ceil(MAX_BATCHES).max(1);
    let mut plan = vec![];
    for piece in text.split_inclusive(['\n', '\t']) {
        let words = piece.trim_end_matches(['\n', '\t']);
        let characters: Vec<char> = words.chars().collect();
        plan.extend(
            characters
                .chunks(batch)
                .map(|chunk| Stroke::Text(chunk.iter().collect())),
        );
        match piece.chars().last() {
            Some('\n') => plan.push(Stroke::Enter),
            Some('\t') => plan.push(Stroke::Tab),
            _ => {}
        }
    }
    plan
}

/// ระยะห่างระหว่างชุด — ข้อความที่มีหลายร้อยบรรทัดได้หลายชุดเกิน จึงต้องถี่ขึ้นให้ทันเวลา
pub(crate) fn typing_gap(steps: usize) -> Duration {
    KEY_GAP.min(TYPING_BUDGET / steps.max(1) as u32)
}

/// จุดระหว่างทางของการลาก (รวมปลายทาง ไม่รวมต้นทาง) — แอปส่วนใหญ่เริ่ม drag เมื่อเห็นเมาส์ขยับหลายครั้ง
pub(crate) fn drag_path(from: (i32, i32), to: (i32, i32), steps: u32) -> Vec<(i32, i32)> {
    let at = |a: i32, b: i32, step: u32| {
        (i64::from(a) + (i64::from(b) - i64::from(a)) * i64::from(step) / i64::from(steps)) as i32
    };
    (1..=steps)
        .map(|step| (at(from.0, to.0, step), at(from.1, to.1, step)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Stroke {
        Stroke::Text(value.into())
    }

    #[test]
    fn line_breaks_and_tabs_become_one_key_each() {
        assert_eq!(
            typing_plan("A\r\n\nB\tC\r"),
            [
                text("A"),
                Stroke::Enter,
                Stroke::Enter,
                text("B"),
                Stroke::Tab,
                text("C"),
                Stroke::Enter
            ]
        );
        assert!(typing_plan("").is_empty());
    }

    #[test]
    fn long_text_keeps_every_character_and_fits_the_helper_deadline() {
        for length in [1, 499, 500, 501, 2000, 8192] {
            for alphabet in ["กข😀d", "short\n", "\n"] {
                let source: String = alphabet.chars().cycle().take(length).collect();
                let plan = typing_plan(&source);
                let typed: String = plan
                    .iter()
                    .map(|stroke| match stroke {
                        Stroke::Text(text) => text.as_str(),
                        Stroke::Enter => "\n",
                        Stroke::Tab => "\t",
                    })
                    .collect();
                assert_eq!(typed, source);
                assert_eq!(plan.iter().map(Stroke::characters).sum::<usize>(), length);
                assert!(typing_gap(plan.len()) * plan.len() as u32 <= TYPING_BUDGET);
            }
        }
        assert_eq!(typing_gap(100), KEY_GAP);
    }

    #[test]
    fn a_drag_ends_exactly_on_the_target_and_moves_in_steps() {
        let path = drag_path((10, 500), (-300, 20), 24);
        assert_eq!(path.len(), 24);
        assert_eq!(path.last(), Some(&(-300, 20)));
        assert_ne!(path[0], (10, 500));
        assert_eq!(drag_path((5, 5), (5, 5), 4).last(), Some(&(5, 5)));
    }
}
