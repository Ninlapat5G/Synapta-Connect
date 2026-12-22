//! จำลองเมาส์/คีย์บอร์ด — พิกัดเป็น pixel ของ virtual desktop (ดู screen.rs เรื่องการแปลงจากภาพ)
//!
//! ลำดับของทุกคำสั่ง: ตรวจว่าจอรับ input ได้ → ตรวจว่าภาพที่ agent เห็นยังตรง → ส่ง input → ดูผล → แนบภาพใหม่
//! สองขั้นหลังทำเมื่อผู้เรียกขอเท่านั้น คนที่คุมจอสดไม่ต้องรอ (รายละเอียดอยู่ใน desktop_control/)

use crate::{
    desktop_control::{
        OWNER_TOOK_OVER,
        desktop::{self, input_device},
        effect::Before,
        gestures::{Stroke, drag_path, typing_gap, typing_plan},
        owner_watch::{self, Interrupt},
        views,
    },
    rpc::{Res, RpcError, parse},
    screen::{self, CaptureParams},
};
use enigo::{Axis, Button, Direction, Enigo, Key, Keyboard, Mouse};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    sync::Mutex,
    thread::sleep,
    time::{Duration, Instant},
};

/// ให้ทีละคำสั่ง — ไม่งั้นข้อความ/คลิกจากสอง session สลับกันกลางทาง
static INPUT_LOCK: Mutex<()> = Mutex::new(());

type Point = (i32, i32);

const DOUBLE_CLICK_GAP: Duration = Duration::from_millis(60);
/// แอปต้องเห็นปุ่มกดค้างก่อนเมาส์ขยับ และเห็นเมาส์หยุดก่อนปล่อย จึงนับเป็นการลาก
const DRAG_HOLD: Duration = Duration::from_millis(80);
const DRAG_STEPS: u32 = 24;
const DRAG_TIME_MS: std::ops::RangeInclusive<u64> = 100..=5000;

/// ตัวเลือกที่ใช้ได้กับ input.* ทุกคำสั่ง
#[derive(Deserialize)]
struct Options {
    /// จาก `screen.snapshot` ที่ขอ `remember` — จอเปลี่ยนไปแล้วจะไม่ส่ง input
    view_id: Option<String>,
    /// รอดูแล้วบอก `effect`
    #[serde(default)]
    observe: bool,
    /// จับภาพใหม่หลังทำเสร็จ คืนใน `screen`
    snapshot: Option<CaptureParams>,
    /// host ใส่ให้เองเมื่อเปิดคิวควบคุมจอ: หยุดเมื่อเจ้าของใช้เมาส์/คีย์บอร์ด
    #[serde(default)]
    watch_owner: bool,
}

#[derive(Deserialize)]
struct MoveParams {
    x: i32,
    y: i32,
}

#[derive(Deserialize)]
struct ClickParams {
    /// ไม่ใส่ = คลิกตรงตำแหน่งเมาส์ปัจจุบัน
    x: Option<i32>,
    y: Option<i32>,
    /// left (โดยปริยาย) | right | middle
    button: Option<String>,
    #[serde(default)]
    double: bool,
}

#[derive(Deserialize)]
struct ScrollParams {
    /// ไม่ใส่ = เลื่อนตรงตำแหน่งเมาส์ปัจจุบัน
    x: Option<i32>,
    y: Option<i32>,
    /// บวก = เลื่อนลง/ขวา
    #[serde(default)]
    dy: i32,
    #[serde(default)]
    dx: i32,
}

#[derive(Deserialize)]
struct DragParams {
    x: i32,
    y: i32,
    to_x: i32,
    to_y: i32,
    button: Option<String>,
    /// เวลาที่ใช้ลาก (โดยปริยาย 400)
    duration_ms: Option<u64>,
}

#[derive(Deserialize)]
struct TypeParams {
    text: String,
}

#[derive(Deserialize)]
struct KeyParams {
    /// enter tab escape backspace delete space up down left right home end pageup pagedown f1-f12 หรืออักขระตัวเดียว
    key: String,
    /// ctrl alt shift meta (กดค้างระหว่างกดปุ่ม)
    #[serde(default)]
    modifiers: Vec<String>,
}

/// คำสั่งที่ตรวจ params แล้ว
enum Action {
    Move(Point),
    Click {
        at: Option<Point>,
        button: Button,
        double: bool,
    },
    Scroll {
        at: Option<Point>,
        dx: i32,
        dy: i32,
    },
    Drag {
        from: Point,
        to: Point,
        button: Button,
        time: Duration,
    },
    Type(String),
    Key {
        key: Key,
        modifiers: Vec<Key>,
    },
    Focus(CaptureParams),
}

impl Action {
    fn parse(method: &str, params: Value) -> Res<Action> {
        Ok(match method {
            "input.mouse_move" => {
                let p: MoveParams = parse(params)?;
                Action::Move((p.x, p.y))
            }
            "input.click" => {
                let p: ClickParams = parse(params)?;
                Action::Click {
                    at: p.x.zip(p.y),
                    button: button(p.button.as_deref())?,
                    double: p.double,
                }
            }
            "input.scroll" => {
                let p: ScrollParams = parse(params)?;
                Action::Scroll {
                    at: p.x.zip(p.y),
                    dx: p.dx,
                    dy: p.dy,
                }
            }
            "input.drag" => {
                let p: DragParams = parse(params)?;
                let time = p.duration_ms.unwrap_or(400);
                if !DRAG_TIME_MS.contains(&time) {
                    return Err(RpcError::invalid("duration_ms ต้องอยู่ระหว่าง 100 ถึง 5000"));
                }
                Action::Drag {
                    from: (p.x, p.y),
                    to: (p.to_x, p.to_y),
                    button: button(p.button.as_deref())?,
                    time: Duration::from_millis(time),
                }
            }
            "input.type" => Action::Type(parse::<TypeParams>(params)?.text),
            "input.key" => {
                let p: KeyParams = parse(params)?;
                Action::Key {
                    key: key_from_name(&p.key)?,
                    modifiers: p.modifiers.iter().map(|m| modifier(m)).collect::<Res<_>>()?,
                }
            }
            "input.focus_window" => {
                let p: CaptureParams = parse(params)?;
                if p.window_id.is_none() && p.window_pid.is_none() && p.window_title.is_none() {
                    return Err(RpcError::invalid("ระบุ window_id, window_pid หรือ window_title"));
                }
                Action::Focus(p)
            }
            _ => unreachable!("display::execute ส่งมาเฉพาะ input.*"),
        })
    }

    /// จุดที่ต้องยังเหมือนในภาพ — None = ไม่ต้องตรวจ, ว่าง = ตรวจหน้าต่างที่รับคีย์บอร์ด
    fn checked_points(&self) -> Option<Vec<Point>> {
        match self {
            Action::Click { at, .. } => Some(at.or_else(desktop::cursor).into_iter().collect()),
            Action::Scroll { at, .. } => at.map(|at| vec![at]),
            Action::Drag { from, to, .. } => Some(vec![*from, *to]),
            Action::Type(_) | Action::Key { .. } => Some(vec![]),
            Action::Move(_) | Action::Focus(_) => None,
        }
    }

    /// ที่ที่ผลน่าจะปรากฏ — None = หน้าต่างหน้าสุด
    fn effect_point(&self) -> Option<Point> {
        match self {
            Action::Move(at) => Some(*at),
            Action::Click { at, .. } | Action::Scroll { at, .. } => at.or_else(desktop::cursor),
            Action::Drag { to, .. } => Some(*to),
            Action::Type(_) | Action::Key { .. } | Action::Focus(_) => None,
        }
    }

    fn perform(&self, device: &mut Enigo, owner: &Interrupt) -> Res<()> {
        match self {
            Action::Move(at) => desktop::move_pointer(device, *at),
            Action::Click { at, button, double } => {
                if let Some(at) = at {
                    desktop::move_pointer(device, *at)?;
                }
                sent(device.button(*button, Direction::Click))?;
                if *double {
                    sleep(DOUBLE_CLICK_GAP);
                    stop_for(owner, "คลิกครั้งแรกแล้ว ยังไม่ได้คลิกครั้งที่สอง")?;
                    sent(device.button(*button, Direction::Click))?;
                }
                Ok(())
            }
            Action::Scroll { at, dx, dy } => {
                if let Some(at) = at {
                    desktop::move_pointer(device, *at)?;
                }
                if *dy != 0 {
                    sent(device.scroll(*dy, Axis::Vertical))?;
                }
                if *dx != 0 {
                    sent(device.scroll(*dx, Axis::Horizontal))?;
                }
                Ok(())
            }
            Action::Drag { from, to, button, time } => {
                desktop::move_pointer(device, *from)?;
                sleep(DRAG_HOLD);
                sent(device.button(*button, Direction::Press))?;
                let moved = drag(device, owner, *from, *to, *time);
                // ปล่อยปุ่มเสมอ ไม่งั้นเมาส์ของเจ้าของเครื่องจะค้างอยู่ในสถานะลาก
                let released = sent(device.button(*button, Direction::Release));
                moved.and(released)
            }
            Action::Type(text) => type_text(device, owner, text),
            Action::Key { key, modifiers } => {
                let pressed = press_chord(device, *key, modifiers);
                // ปล่อย modifier เสมอ แม้กดปุ่มพลาด ไม่งั้น Ctrl/Alt ค้างบนเครื่องปลายทาง
                let mut released = Ok(());
                for modifier in modifiers.iter().rev() {
                    released = released.and(sent(device.key(*modifier, Direction::Release)));
                }
                pressed.and(released)
            }
            Action::Focus(target) => desktop::activate(screen::find_window(target, true)?.id()?),
        }
    }
}

fn press_chord(device: &mut Enigo, key: Key, modifiers: &[Key]) -> Res<()> {
    for modifier in modifiers {
        sent(device.key(*modifier, Direction::Press))?;
    }
    sent(device.key(key, Direction::Click))
}

fn drag(device: &mut Enigo, owner: &Interrupt, from: Point, to: Point, time: Duration) -> Res<()> {
    sleep(DRAG_HOLD);
    for point in drag_path(from, to, DRAG_STEPS) {
        stop_for(owner, "ลากยังไม่ถึงปลายทาง และปล่อยปุ่มเมาส์แล้ว")?;
        desktop::move_pointer(device, point)?;
        sleep(time / DRAG_STEPS);
    }
    sleep(DRAG_HOLD);
    Ok(())
}

fn type_text(device: &mut Enigo, owner: &Interrupt, text: &str) -> Res<()> {
    let plan = typing_plan(text);
    let gap = typing_gap(plan.len());
    let total: usize = plan.iter().map(Stroke::characters).sum();
    let (started, mut typed) = (Instant::now(), 0);
    for (step, stroke) in plan.iter().enumerate() {
        // นับเวลาจากจุดเริ่มเสมอ เพราะ sleep ของ Windows ปัดขึ้นได้ถึงเท่าตัว
        sleep((gap * step as u32).saturating_sub(started.elapsed()));
        stop_for(owner, &format!("พิมพ์ไปแล้ว {typed} จาก {total} ตัวอักษร"))?;
        sent(match stroke {
            Stroke::Text(text) => device.text(text),
            Stroke::Enter => device.key(Key::Return, Direction::Click),
            Stroke::Tab => device.key(Key::Tab, Direction::Click),
        })?;
        typed += stroke.characters();
    }
    Ok(())
}

fn stop_for(owner: &Interrupt, progress: &str) -> Res<()> {
    if owner.happened() {
        return Err(RpcError::new(
            OWNER_TOOK_OVER,
            format!("เจ้าของเครื่องกำลังใช้เมาส์หรือคีย์บอร์ด จึงหยุดกลางทาง ({progress})"),
        ));
    }
    Ok(())
}

pub async fn rpc(method: &str, params: Value) -> Res<Value> {
    let options: Options = parse(params.clone())?;
    let action = Action::parse(method, params)?;
    tokio::task::spawn_blocking(move || run(action, options)).await?
}

fn run(action: Action, options: Options) -> Res<Value> {
    let _lock = INPUT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(windows)]
    windows_input_ready()?;
    if let (Some(view_id), Some(points)) = (&options.view_id, action.checked_points()) {
        views::check(view_id, &points)?;
    }
    let owner = Interrupt::start();
    if options.watch_owner {
        owner_watch::arm();
    }

    let before = options.observe.then(|| Before::capture(action.effect_point()));
    action.perform(&mut input_device()?, &owner)?;

    let mut reply = Map::from_iter([("ok".into(), json!(true))]);
    if let Some(before) = before {
        before.observe(&owner, &mut reply);
    }
    if let Some(wanted) = options.snapshot {
        // input ส่งไปแล้ว จับภาพไม่ได้จึงไม่ใช่ความล้มเหลวของคำสั่งนี้
        match screen::snapshot_now(&wanted) {
            Ok(shot) => reply.insert("screen".into(), shot),
            Err(error) => reply.insert("screen_error".into(), json!(error.message)),
        };
    }
    Ok(Value::Object(reply))
}

/// ผลของ enigo พร้อมสาเหตุที่ผู้ใช้เข้าใจได้
fn sent(result: enigo::InputResult<()>) -> Res<()> {
    #[cfg(windows)]
    if let Err(error @ enigo::InputError::Simulate(_)) = &result {
        windows_input_ready()?;
        return Err(input_unavailable(format!(
            "Windows รับอินพุตไม่ครบ อาจเกิดจากหน้าต่างใช้สิทธิ์สูงกว่าโปรเซสที่ส่งอินพุต (UIPI): {error}"
        )));
    }
    Ok(result?)
}

fn button(name: Option<&str>) -> Res<Button> {
    Ok(match name.unwrap_or("left") {
        "left" => Button::Left,
        "right" => Button::Right,
        "middle" => Button::Middle,
        other => return Err(RpcError::invalid(format!("button '{other}' ไม่รู้จัก"))),
    })
}

#[cfg(windows)]
fn input_unavailable(reason: impl Into<String>) -> RpcError {
    RpcError::new(crate::display::SCREEN_INPUT_UNAVAILABLE, reason)
}

#[cfg(windows)]
fn windows_input_ready() -> Res<()> {
    use windows::{
        Win32::{
            Foundation::HANDLE,
            System::{
                RemoteDesktop::{
                    WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SESSION, WTSActive, WTSConnectState, WTSFreeMemory,
                    WTSQuerySessionInformationW,
                },
                StationsAndDesktops::{GetThreadDesktop, GetUserObjectInformationW, UOI_IO},
                Threading::GetCurrentThreadId,
            },
        },
        core::{BOOL, PWSTR},
    };

    let mut buffer = PWSTR::null();
    let mut bytes = 0;
    // UOI_IO still checks the desktop if Remote Desktop Services can't report the session state.
    unsafe {
        if WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, WTSConnectState, &mut buffer, &mut bytes).is_ok()
            && !buffer.is_null()
        {
            let state = (bytes as usize >= size_of::<WTS_CONNECTSTATE_CLASS>())
                .then(|| buffer.0.cast::<WTS_CONNECTSTATE_CLASS>().read_unaligned());
            WTSFreeMemory(buffer.0.cast());
            if let Some(state) = state
                && state != WTSActive
            {
                return Err(input_unavailable(format!(
                    "เซสชัน Windows ไม่พร้อมรับอินพุต (WTSConnectState = {}) ให้เชื่อมต่อเซสชันของเจ้าของเครื่องอีกครั้ง",
                    state.0
                )));
            }
        }

        // GetThreadDesktop returns a borrowed handle. UOI_IO checks whether it receives input now.
        let desktop = GetThreadDesktop(GetCurrentThreadId())
            .map_err(|error| input_unavailable(format!("อ่าน desktop ของโปรเซสที่ส่งอินพุตไม่ได้: {error}")))?;
        let mut receives_input = BOOL::default();
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_IO,
            Some((&mut receives_input as *mut BOOL).cast()),
            size_of::<BOOL>() as u32,
            None,
        )
        .map_err(|error| input_unavailable(format!("ตรวจสถานะ desktop ที่รับอินพุตไม่ได้: {error}")))?;
        if !receives_input.as_bool() {
            return Err(input_unavailable(
                "desktop ของโปรเซสที่ส่งอินพุตไม่ได้รับอินพุตอยู่ ให้ปลดล็อกเครื่องหรือกลับไปที่หน้าจอของผู้ใช้",
            ));
        }
    }
    Ok(())
}

fn modifier(name: &str) -> Res<Key> {
    Ok(match name {
        "ctrl" => Key::Control,
        "alt" => Key::Alt,
        "shift" => Key::Shift,
        "meta" => Key::Meta,
        other => return Err(RpcError::invalid(format!("modifier '{other}' ไม่รู้จัก"))),
    })
}

fn key_from_name(name: &str) -> Res<Key> {
    Ok(match name.to_lowercase().as_str() {
        "enter" | "return" => Key::Return,
        "tab" => Key::Tab,
        "escape" | "esc" => Key::Escape,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "space" => Key::Space,
        "up" => Key::UpArrow,
        "down" => Key::DownArrow,
        "left" => Key::LeftArrow,
        "right" => Key::RightArrow,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        single if single.chars().count() == 1 => Key::Unicode(single.chars().next().unwrap()),
        other => return Err(RpcError::invalid(format!("key '{other}' ไม่รู้จัก"))),
    })
}
