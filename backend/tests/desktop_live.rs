//! ทดสอบ input.* กับหน้าจอจริง: พิมพ์/คลิก/ลากลงในหน้าต่างที่เทสต์เปิดเอง แล้วอ่านกลับว่าได้อะไร
//! ขยับเมาส์และพิมพ์จริงประมาณ 20 วินาที จึงไม่รันในชุดปกติ และหยุดเองถ้ามีคนใช้เครื่องอยู่
//! รัน: cargo test --test desktop_live -- --ignored --nocapture
#![cfg(windows)]

use serde_json::{Value, json};
use std::time::Duration;
use synapta_connect::{
    app::{App, AppState},
    config::{Config, Mode},
    hex::random_id,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, WPARAM},
        Graphics::Gdi::ClientToScreen,
        System::SystemInformation::GetTickCount,
        UI::{
            Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, w},
};

const STALE_FRAME: i32 = -32007;
const OWNER_TOOK_OVER: i32 = -32008;
const EM_SETLIMITTEXT: u32 = 0x00C5;

/// ชื่อและตำแหน่ง "x,y" ของหน้าต่างที่โปรเซสลูกต้องเปิด
const WINDOW_TITLE: &str = "SYNAPTA_LIVE_WINDOW";
const WINDOW_AT: &str = "SYNAPTA_LIVE_WINDOW_AT";

/// กล่องข้อความในโปรเซสของตัวเอง — xcap ไม่นับหน้าต่างของโปรเซสที่เรียก และของจริงก็เป็นคนละโปรแกรม
struct TextWindow {
    handle: isize,
    process: std::process::Child,
}

/// ตัวเปิดหน้าต่าง: เทสต์หลักเรียกไฟล์เทสต์นี้ซ้ำเป็นโปรเซสลูก รันตรง ๆ จะไม่ทำอะไร
#[test]
#[ignore = "โปรเซสลูกของเทสต์หลัก"]
fn text_window_process() {
    let Ok(title) = std::env::var(WINDOW_TITLE) else { return };
    let at = std::env::var(WINDOW_AT).unwrap();
    let (x, y) = at.split_once(',').unwrap();
    synapta_connect::platform::init();
    let style = ES_MULTILINE | ES_WANTRETURN | ES_AUTOVSCROLL;
    unsafe {
        let window = CreateWindowExW(
            WS_EX_TOPMOST,
            w!("EDIT"),
            &HSTRING::from(title),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_VSCROLL | WINDOW_STYLE(style as u32),
            x.parse().unwrap(),
            y.parse().unwrap(),
            600,
            300,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        SendMessageW(window, EM_SETLIMITTEXT, Some(WPARAM(60_000)), None);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            // บอกว่าล้อเมาส์มาถึงหน้าต่างนี้เท่าไร — EDIT ในโปรเซสเทสต์ไม่เลื่อนแม้สั่ง EM_LINESCROLL ตรง ๆ
            if message.message == WM_MOUSEWHEEL {
                let distance = (message.wParam.0 >> 16) as i16;
                let _ = SetWindowTextW(window, &HSTRING::from(format!("wheel {distance}")));
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

impl TextWindow {
    fn open(title: &str, x: i32, y: i32) -> TextWindow {
        let process = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "text_window_process"])
            .env(WINDOW_TITLE, title)
            .env(WINDOW_AT, format!("{x},{y}"))
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(100));
            if let Ok(window) = unsafe { FindWindowW(w!("EDIT"), &HSTRING::from(title)) } {
                let handle = window.0 as isize;
                return TextWindow { handle, process };
            }
        }
        panic!("หน้าต่างทดสอบไม่เปิด");
    }

    fn handle(&self) -> HWND {
        HWND(self.handle as *mut _)
    }

    fn id(&self) -> u32 {
        self.handle as usize as u32
    }

    fn text(&self) -> String {
        let mut buffer = vec![0u16; 60_000];
        // GetWindowText ข้ามโปรเซสได้แค่ชื่อหน้าต่าง ต้องถามกล่องข้อความเอง
        let into = LPARAM(buffer.as_mut_ptr() as isize);
        let length = unsafe { SendMessageW(self.handle(), WM_GETTEXT, Some(WPARAM(buffer.len())), Some(into)) }.0;
        String::from_utf16_lossy(&buffer[..length as usize]).replace("\r\n", "\n")
    }

    /// คำสั่ง input ตอบเมื่อ Windows รับ event แล้ว แอปอาจยังประมวลผลไม่ถึง จึงรอได้ไม่เกิน 2 วินาที
    fn expect_text(&self, expected: &str) {
        for _ in 0..40 {
            if self.text() == expected {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(self.text(), expected);
    }

    fn set_text(&self, text: &str) {
        let text = HSTRING::from(text.replace('\n', "\r\n"));
        unsafe { SendMessageW(self.handle(), WM_SETTEXT, None, Some(LPARAM(text.as_ptr() as isize))) };
        std::thread::sleep(Duration::from_millis(100));
    }

    /// มุมซ้ายบนของพื้นที่ข้อความ (พิกัดจอ) — ความสูงแถบชื่อต่างกันตามการขยายจอ
    fn text_corner(&self) -> (i32, i32) {
        let mut corner = POINT::default();
        assert!(unsafe { ClientToScreen(self.handle(), &mut corner) }.as_bool());
        (corner.x, corner.y)
    }
}

impl Drop for TextWindow {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

struct Live {
    app: App,
    dir: std::path::PathBuf,
}

impl Drop for Live {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Live {
    async fn call(&self, method: &str, params: Value) -> Result<Value, (i32, String)> {
        let result = self.app.display.call(&self.app, method, params).await;
        result.map_err(|error| (error.code, error.message))
    }

    async fn view(&self) -> Value {
        let params = json!({"format": "jpeg", "max_width": 640, "remember": true});
        self.call("screen.snapshot", params).await.unwrap()["view_id"].clone()
    }
}

fn idle_seconds() -> u32 {
    let mut last = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    unsafe {
        let _ = GetLastInputInfo(&mut last);
        GetTickCount().wrapping_sub(last.dwTime) / 1000
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "ขยับเมาส์และพิมพ์จริงบนเครื่องนี้"]
async fn input_reaches_the_right_place_and_reports_what_happened() {
    assert!(idle_seconds() >= 10, "มีคนใช้เครื่องนี้อยู่ ลองใหม่เมื่อว่าง");
    synapta_connect::platform::init();
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = std::env::temp_dir().join(format!("synapta-live-{}", random_id(4)));
    let app = AppState::new(Config {
        mode: Mode::Console,
        port: 0,
        discovery_port: 0,
        local_port: 0,
        data_dir: dir.clone(),
        name: "live".into(),
        file_roots: vec![],
    })
    .unwrap();
    let name = format!("synapta-live-{}", random_id(4));
    let other = TextWindow::open(&format!("{name}-other"), 760, 520);
    let main = TextWindow::open(&format!("{name}-main"), 140, 160);
    let live = Live { app, dir };
    let inside = (400, 330);
    let click = |extra: Value| {
        let mut params = json!({"x": inside.0, "y": inside.1});
        params
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        params
    };

    // หน้าต่าง: ดึงขึ้นหน้าสุดด้วยชื่อ และรู้ว่าโฟกัสเปลี่ยน
    let target = json!({"window_title": format!("{name}-main"), "observe": true});
    live.call("input.focus_window", target).await.unwrap();
    let target = json!({"window_title": format!("{name}-other"), "observe": true});
    let focused = live.call("input.focus_window", target).await.unwrap();
    println!("focus: {focused}");
    assert_eq!(focused["effect"], "changed");
    assert_eq!(focused["focused"]["id"], other.id());
    let missing = live
        .call("input.focus_window", json!({"window_title": random_id(8)}))
        .await;
    assert_eq!(missing.unwrap_err().0, -32602);
    live.call("input.click", click(json!({"observe": true}))).await.unwrap();

    main.set_text(""); // EDIT เปิดมาพร้อมชื่อหน้าต่างเป็นข้อความ

    // พิมพ์: ขึ้นบรรทัด/แท็บครั้งเดียว ไทยครบ ข้อความยาวไม่หาย
    let typed = "A\nB\tC\nสวัสดีครับ 😀 123";
    let reply = live
        .call(
            "input.type",
            json!({"text": typed, "observe": true, "snapshot": {"format": "jpeg", "remember": true}}),
        )
        .await
        .unwrap();
    main.expect_text(typed);
    assert_eq!(reply["effect"], "changed", "{:?}", reply["changed_area"]);
    assert!(reply["screen"]["view_id"].is_string() && reply["screen"]["data_b64"].is_string());
    main.set_text("");
    let long: String = "abcdefghijklmnopqrstuvwxyz ".chars().cycle().take(2000).collect();
    let started = std::time::Instant::now();
    live.call("input.type", json!({"text": long})).await.unwrap();
    println!("typed 2000 characters in {:?}", started.elapsed());
    main.expect_text(&long);

    // ปุ่มที่ไม่มีผล: เคอร์เซอร์กะพริบอย่างเดียวไม่นับว่าเปลี่ยน
    let nothing = live
        .call("input.key", json!({"key": "escape", "observe": true}))
        .await
        .unwrap();
    println!("escape: {nothing}");
    assert_eq!(nothing["effect"], "unchanged");

    // ลาก = เลือกข้อความ แล้วพิมพ์ทับ
    main.set_text("one two three four five six seven eight nine ten eleven twelve");
    let (left, top) = main.text_corner();
    let drag = json!({"x": left + 560, "y": top + 8, "to_x": left + 1, "to_y": top + 8, "observe": true});
    assert_eq!(live.call("input.drag", drag).await.unwrap()["effect"], "changed");
    live.call("input.type", json!({"text": "Z"})).await.unwrap();
    main.expect_text("Z");

    // เลื่อนตรงจุดที่ระบุ แม้เมาส์อยู่ที่อื่น
    live.call("input.mouse_move", json!({"x": 5, "y": 5})).await.unwrap();
    let scroll = json!({"x": inside.0, "y": inside.1, "dy": 5, "observe": true});
    assert_eq!(live.call("input.scroll", scroll).await.unwrap()["effect"], "changed");
    main.expect_text("wheel -600"); // ลบ = เลื่อนลง

    // ภาพค้าง: จุดที่เปลี่ยนถูกปฏิเสธก่อนส่ง จุดที่ไม่เปลี่ยนยังคลิกได้
    let view = live.view().await;
    main.set_text("far"); // มุมซ้ายบน ห่างจากจุดคลิก
    live.call("input.click", click(json!({"view_id": view}))).await.unwrap();
    let view = live.view().await;
    let line = "something else ".repeat(4) + "\n";
    main.set_text(&line.repeat(15)); // ทับจุดคลิก
    let refused = live
        .call("input.click", click(json!({"view_id": view})))
        .await
        .unwrap_err();
    println!("stale: {refused:?}");
    assert_eq!(refused.0, STALE_FRAME);
    let view = live.view().await;
    live.call("input.focus_window", json!({"window_id": other.id()}))
        .await
        .unwrap();
    let refused = live
        .call("input.type", json!({"text": "x", "view_id": view}))
        .await
        .unwrap_err();
    assert_eq!(refused.0, STALE_FRAME);
    assert_eq!(other.text(), format!("{name}-other"));

    // input ของคนอื่น (AnyDesk ส่งแบบเดียวกัน) ระหว่างพิมพ์ = เจ้าของรับช่วง หยุดกลางทาง
    live.call("input.click", click(json!({}))).await.unwrap();
    main.set_text("");
    let typing = json!({"text": "k".repeat(400), "watch_owner": true});
    let (stopped, ()) = tokio::join!(live.call("input.type", typing), async {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        tokio::task::spawn_blocking(|| {
            use enigo::{Direction, Enigo, Key, Keyboard, Settings};
            let mut owner = Enigo::new(&Settings::default()).unwrap();
            owner.key(Key::Shift, Direction::Click).unwrap();
        })
        .await
        .unwrap();
    });
    let stopped = stopped.unwrap_err();
    println!("takeover: {stopped:?}, {} characters arrived", main.text().len());
    assert_eq!(stopped.0, OWNER_TOOK_OVER);
    assert!((10..390).contains(&main.text().len()));

    // หลังรับช่วงแล้ว คำสั่งถัดไปเฝ้าใหม่ได้ และ input ของ Connect เองไม่ถูกนับเป็นเจ้าของ
    main.set_text("");
    live.call("input.type", json!({"text": "own input\n", "watch_owner": true}))
        .await
        .unwrap();
    live.call(
        "input.drag",
        json!({"x": 300, "y": 300, "to_x": 500, "to_y": 330, "watch_owner": true}),
    )
    .await
    .unwrap();
    main.expect_text("own input\n");
}
