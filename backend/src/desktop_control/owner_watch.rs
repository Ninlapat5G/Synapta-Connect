//! เจ้าของเครื่องใช้เมาส์/คีย์บอร์ดระหว่างที่ agent ควบคุมจอ = เจ้าของรับช่วง agent ต้องหยุด
//!
//! ดูแค่ว่า "มี input ที่ไม่ใช่ของ Connect" — ไม่อ่านและไม่เก็บว่ากดปุ่มอะไร
//! input ที่โปรแกรมอื่นจำลอง (AnyDesk, RustDesk) นับเป็นเจ้าของด้วย เพราะเจ้าของอาจรีโมตเข้ามา
//!
//! hook ทำงานเฉพาะช่วงที่ agent กำลังส่ง input (หมดอายุเองเมื่อเงียบ) และถอดตัวเองทันทีที่เจ้าของขยับ
//! ข้อจำกัดของ Windows: helper ที่ไม่ได้เป็น administrator ไม่เห็น input ของหน้าต่างที่เป็น administrator

use std::{
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// เฝ้าต่อหลัง input ล่าสุดนานเท่านี้ (agent คิดคำสั่งถัดไปอยู่)
const WATCH_AFTER_INPUT: Duration = Duration::from_secs(120);
/// เมาส์สะเทือนเล็กน้อยบนโต๊ะไม่ใช่การรับช่วง
const DEADBAND: i32 = 12;
/// เมาส์หยุดนานเท่านี้แล้วขยับใหม่ เริ่มวัดระยะใหม่
const MOVE_PAUSE: Duration = Duration::from_millis(800);

type Listener = Box<dyn Fn() + Send>;

static TAKEOVERS: AtomicU64 = AtomicU64::new(0);
static LISTENER: Mutex<Option<Listener>> = Mutex::new(None);

/// ผู้รับแจ้งเมื่อเจ้าของรับช่วง (helper ส่งต่อให้ service, โหมด console พักคิวเอง)
pub(crate) fn set_listener(listener: impl Fn() + Send + 'static) {
    *LISTENER.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(listener));
}

fn notify_listener() {
    if let Some(listener) = &*LISTENER.lock().unwrap_or_else(|e| e.into_inner()) {
        listener();
    }
}

/// เจ้าของรับช่วงหลังจากสร้างค่านี้หรือยัง — ใช้หยุดงานหลายขั้นกลางทาง
pub(crate) struct Interrupt(u64);

impl Interrupt {
    pub fn start() -> Interrupt {
        Interrupt(TAKEOVERS.load(Ordering::Acquire))
    }

    pub fn happened(&self) -> bool {
        TAKEOVERS.load(Ordering::Acquire) != self.0
    }
}

/// ตัดสินจากลำดับ event ว่าเป็นเจ้าของหรือไม่ (ไม่แตะ Windows จึงทดสอบได้)
#[derive(Default)]
struct Judge {
    /// จุดเริ่มและเวลาล่าสุดของการขยับเมาส์ช่วงนี้
    travel: Option<((i32, i32), Instant)>,
}

impl Judge {
    /// `from` = ตำแหน่งก่อนขยับ
    fn moved(&mut self, ours: bool, from: (i32, i32), to: (i32, i32), now: Instant) -> bool {
        if ours {
            self.travel = None;
            return false;
        }
        let start = match self.travel {
            Some((start, last)) if now.duration_since(last) < MOVE_PAUSE => start,
            _ => from,
        };
        self.travel = Some((start, now));
        (to.0 - start.0).abs().max((to.1 - start.1).abs()) >= DEADBAND
    }
}

#[cfg(windows)]
pub(crate) use hook::arm;

/// ระบบอื่นยังไม่มี hook — เจ้าของกดพักเองที่หน้า Synapta Connect
#[cfg(not(windows))]
pub(crate) fn arm() {}

#[cfg(windows)]
mod hook {
    use super::*;
    use crate::desktop_control::{INPUT_MARKER, desktop};
    use std::{cell::RefCell, sync::mpsc};
    use windows::Win32::{
        Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CallNextHookEx, GetMessageW, HHOOK, KBDLLHOOKSTRUCT, KillTimer, MSG, MSLLHOOKSTRUCT, PostQuitMessage,
            SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WINDOWS_HOOK_ID, WM_KEYDOWN,
            WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_TIMER, WM_XBUTTONUP,
        },
    };

    /// เวลาที่ hook ควรถอด; None = ไม่มี hook ทำงานอยู่
    static WATCH_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

    thread_local! {
        static JUDGE: RefCell<Judge> = RefCell::default();
    }

    struct Hook(HHOOK);

    impl Drop for Hook {
        fn drop(&mut self) {
            unsafe {
                let _ = UnhookWindowsHookEx(self.0);
            }
        }
    }

    /// เริ่มเฝ้า หรือยืดเวลาเฝ้าต่อ — กลับมาเมื่อ hook พร้อมแล้ว
    pub(crate) fn arm() {
        let ready = {
            let mut until = WATCH_UNTIL.lock().unwrap_or_else(|e| e.into_inner());
            let running = until.is_some();
            *until = Some(Instant::now() + WATCH_AFTER_INPUT);
            if running {
                return;
            }
            let (tell, ready) = mpsc::channel();
            std::thread::spawn(move || watch(tell));
            ready
        };
        let _ = ready.recv_timeout(Duration::from_secs(1));
    }

    /// hook ระดับต่ำต้องอยู่บนเธรดที่มี message loop และตอบไว ไม่งั้นเมาส์ของเจ้าของจะหน่วง
    fn watch(ready: mpsc::Sender<()>) {
        let seen = TAKEOVERS.load(Ordering::Acquire);
        let hooks = (hook(WH_MOUSE_LL, mouse), hook(WH_KEYBOARD_LL, keyboard));
        if hooks.0.is_none() || hooks.1.is_none() {
            tracing::warn!("ตั้งตัวเฝ้าเมาส์/คีย์บอร์ดของเจ้าของไม่ได้ agent จะไม่หยุดเองเมื่อเจ้าของใช้เครื่อง");
        }
        let _ = ready.send(());
        let timer = unsafe { SetTimer(None, 0, 1000, None) };
        let mut message = MSG::default();
        // 0 = PostQuitMessage จาก took_over(), -1 = ผิดพลาด
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
            if message.message == WM_TIMER && expired() {
                break;
            }
        }
        drop(hooks);
        unsafe {
            let _ = KillTimer(None, timer);
        }
        if TAKEOVERS.load(Ordering::Acquire) != seen {
            notify_listener();
        }
    }

    /// ตรวจและปลดสถานะใต้ lock เดียวกัน — `arm()` ที่มาพร้อมกันจะได้ hook ใหม่ ไม่ใช่ hook ที่กำลังถอด
    fn expired() -> bool {
        let mut until = WATCH_UNTIL.lock().unwrap_or_else(|e| e.into_inner());
        let over = until.is_none_or(|until| Instant::now() >= until);
        if over {
            *until = None;
        }
        over
    }

    type Procedure = unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT;

    fn hook(kind: WINDOWS_HOOK_ID, procedure: Procedure) -> Option<Hook> {
        unsafe {
            let module = GetModuleHandleW(None).ok()?;
            SetWindowsHookExW(kind, Some(procedure), Some(HINSTANCE(module.0)), 0)
                .ok()
                .map(Hook)
        }
    }

    fn took_over() {
        TAKEOVERS.fetch_add(1, Ordering::AcqRel);
        *WATCH_UNTIL.lock().unwrap_or_else(|e| e.into_inner()) = None;
        unsafe { PostQuitMessage(0) };
    }

    unsafe extern "system" fn mouse(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
        if code >= 0 {
            let event = unsafe { &*(data.0 as *const MSLLHOOKSTRUCT) };
            let ours = event.dwExtraInfo == INPUT_MARKER;
            let owner = match message.0 as u32 {
                WM_MOUSEMOVE => {
                    let to = (event.pt.x, event.pt.y);
                    let from = desktop::cursor().unwrap_or(to);
                    JUDGE.with_borrow_mut(|judge| judge.moved(ours, from, to, Instant::now()))
                }
                WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => false,
                _ => !ours, // กดปุ่มเมาส์หรือหมุนล้อ
            };
            if owner {
                took_over();
            }
        }
        unsafe { CallNextHookEx(None, code, message, data) }
    }

    unsafe extern "system" fn keyboard(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
        if code >= 0 && matches!(message.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
            // อ่านเฉพาะเครื่องหมายผู้ส่ง — vkCode/scanCode ไม่ถูกแตะ
            let ours = unsafe { (*(data.0 as *const KBDLLHOOKSTRUCT)).dwExtraInfo } == INPUT_MARKER;
            if !ours {
                took_over();
            }
        }
        unsafe { CallNextHookEx(None, code, message, data) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_shakes_are_ignored_but_real_movement_adds_up() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut judge = Judge::default();
        assert!(!judge.moved(false, (100, 100), (103, 100), at(0)));
        assert!(!judge.moved(false, (103, 100), (108, 100), at(20)));
        assert!(judge.moved(false, (108, 100), (113, 100), at(40)));

        // ขยับทีละนิดแต่เว้นนาน ไม่สะสม
        let mut judge = Judge::default();
        for step in 0..10 {
            let x = 100 + step * 5;
            assert!(!judge.moved(false, (x, 100), (x + 5, 100), at(step as u64 * 1000)));
        }
    }

    #[test]
    fn our_own_jump_across_the_screen_does_not_count_and_restarts_the_measure() {
        let now = Instant::now();
        let mut judge = Judge::default();
        assert!(!judge.moved(false, (0, 0), (8, 0), now));
        assert!(!judge.moved(true, (8, 0), (900, 500), now));
        assert!(!judge.moved(false, (900, 500), (904, 500), now));
    }

    #[test]
    fn an_interrupt_only_sees_takeovers_after_it_started() {
        TAKEOVERS.fetch_add(1, Ordering::AcqRel);
        let interrupt = Interrupt::start();
        assert!(!interrupt.happened());
        TAKEOVERS.fetch_add(1, Ordering::AcqRel);
        assert!(interrupt.happened());
    }
}
