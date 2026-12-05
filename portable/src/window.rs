use super::{App, system_tool};
use crate::{netif::NetIf, pairing_qr};
use std::{
    net::{IpAddr, Ipv4Addr},
    os::windows::process::CommandExt,
    time::{Duration, Instant},
};
use tokio::task::JoinHandle;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DEFAULT_GUI_FONT,
            DIB_RGB_COLORS, DeleteObject, GetStockObject, HBITMAP, HBRUSH,
        },
        System::{LibraryLoader::GetModuleHandleW, Threading::CREATE_NO_WINDOW},
        UI::WindowsAndMessaging::*,
    },
    core::{PCWSTR, w},
};

const FIREWALL_MENU: usize = 0x1F10;
const TIMER_ID: usize = 1;
const PORTABLE_ICON: PCWSTR = PCWSTR(101_usize as *const u16);
const CONTROL_WIDTH: i32 = 340;
const QR_EDGE: i32 = 272;
const STM_SETIMAGE: u32 = 0x0172;
const SS_BITMAP: u32 = 0x0e;
const SS_CENTERIMAGE: u32 = 0x0200;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

pub(super) fn run(app: &App, supervisor: &JoinHandle<anyhow::Result<()>>) -> anyhow::Result<()> {
    let instance = unsafe { GetModuleHandleW(None)? }.into();
    let class = w!("SynaptaConnectPortableWindow");
    let title = w!("Synapta Connect Portable");
    let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let background = HBRUSH((windows::Win32::Graphics::Gdi::COLOR_WINDOW.0 as usize + 1) as _);
    let window = unsafe {
        let class_info = WNDCLASSW {
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(Some(instance), PORTABLE_ICON)?,
            hbrBackground: background,
            lpfnWndProc: Some(window_proc),
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassW(&class_info) == 0 {
            return Err(windows::core::Error::from_thread().into());
        }
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            title,
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            400,
            535,
            None,
            None,
            Some(instance),
            None,
        )?
    };
    let label_name = Control::label("ชื่อเครื่อง", 22, 18);
    let field_name = Control::field(&app.config.name, 22, 40);
    let label_code = Control::label("รหัสจับคู่", 22, 80);
    let field_code = Control::field("", 22, 102);
    let status = Control::label("", 22, 476);
    let network_label = Control::label("เครือข่ายสำหรับสแกน QR ใน Synapta Code", 22, 143);
    unsafe {
        label_name.create(window)?;
        field_name.create(window)?;
        label_code.create(window)?;
        let code = field_code.create(window)?;
        let status = status.create(window)?;
        network_label.create(window)?;
        let network = Control {
            class: w!("COMBOBOX"),
            text: vec![0],
            style: WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WS_VSCROLL
                | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
            x: 22,
            y: 165,
            width: CONTROL_WIDTH,
            height: 160,
        }
        .create(window)?;
        let qr = Control {
            class: w!("STATIC"),
            text: vec![0],
            style: WS_CHILD | WS_VISIBLE | WINDOW_STYLE(SS_BITMAP | SS_CENTERIMAGE),
            x: 22 + (CONTROL_WIDTH - QR_EDGE) / 2,
            y: 196,
            width: QR_EDGE,
            height: QR_EDGE,
        }
        .create(window)?;
        let menu = GetSystemMenu(window, false);
        if !menu.is_invalid() {
            AppendMenuW(menu, MF_STRING, FIREWALL_MENU, w!("ตั้งค่า Windows Firewall"))?;
        }
        if SetTimer(Some(window), TIMER_ID, 250, None) == 0 {
            return Err(windows::core::Error::from_thread().into());
        }
        let mut display = Display::new(code, status, network, qr);
        display.refresh(app)?;
        let _ = ShowWindow(window, SW_SHOW);
        let mut msg = MSG::default();
        loop {
            match GetMessageW(&mut msg, None, 0, 0).0 {
                -1 => return Err(windows::core::Error::from_thread().into()),
                0 => return Ok(()),
                _ => {}
            }
            if msg.message == WM_TIMER && msg.hwnd == window && msg.wParam.0 == TIMER_ID {
                if supervisor.is_finished() {
                    DestroyWindow(window)?;
                    return Ok(());
                }
                display.refresh(app)?;
            }
            if !IsDialogMessageW(window, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

struct Display {
    code: HWND,
    status: HWND,
    network: HWND,
    qr: HWND,
    otp: String,
    message: String,
    adapters: Vec<NetIf>,
    next_network_check: Instant,
    shown: Option<(Ipv4Addr, u16, String, u64)>,
    bitmap: HBITMAP,
}

impl Display {
    fn new(code: HWND, status: HWND, network: HWND, qr: HWND) -> Self {
        Self {
            code,
            status,
            network,
            qr,
            otp: String::new(),
            message: String::new(),
            adapters: Vec::new(),
            next_network_check: Instant::now(),
            shown: None,
            bitmap: HBITMAP::default(),
        }
    }

    fn selected_address(&self) -> Option<Ipv4Addr> {
        let index = unsafe { SendMessageW(self.network, CB_GETCURSEL, None, None).0 } as usize;
        match self.adapters.get(index)?.ip {
            IpAddr::V4(address) => Some(address),
            _ => None,
        }
    }

    fn refresh_network(&mut self) {
        let now = Instant::now();
        if now < self.next_network_check {
            return;
        }
        self.next_network_check = now + Duration::from_secs(3);
        let adapters = pairing_qr::addresses();
        if adapters
            .iter()
            .map(|a| (&a.name, a.ip))
            .eq(self.adapters.iter().map(|a| (&a.name, a.ip)))
        {
            return;
        }
        let previous = self.selected_address();
        let index = adapters
            .iter()
            .position(|a| Some(a.ip) == previous.map(IpAddr::V4))
            .unwrap_or(0);
        unsafe {
            SendMessageW(self.network, CB_RESETCONTENT, None, None);
            for adapter in &adapters {
                let label = wide(&format!("{} · {}", adapter.name, adapter.ip));
                SendMessageW(
                    self.network,
                    CB_ADDSTRING,
                    None,
                    Some(LPARAM(label.as_ptr() as isize)),
                );
            }
            SendMessageW(self.network, CB_SETCURSEL, Some(WPARAM(index)), None);
        }
        self.adapters = adapters;
    }

    fn refresh(&mut self, app: &App) -> windows::core::Result<()> {
        self.refresh_network();
        let otp = app.auth.portable_otp();
        let port = app.network.state().ports.port;
        let address = self.selected_address();
        let next = address
            .zip(otp.as_ref())
            .map(|(address, otp)| (address, port, otp.otp.clone(), otp.expires_at));
        if next != self.shown {
            let bitmap = address
                .zip(otp.as_ref())
                .and_then(|(address, otp)| pairing_qr::image(address, port, otp, &app.host).ok())
                .and_then(|image| bitmap(&image).ok())
                .unwrap_or_default();
            unsafe {
                SendMessageW(
                    self.qr,
                    STM_SETIMAGE,
                    Some(WPARAM(IMAGE_BITMAP.0 as usize)),
                    Some(LPARAM(bitmap.0 as isize)),
                );
            }
            self.delete_bitmap();
            self.bitmap = bitmap;
            self.shown = next;
        }
        let message = app
            .auth
            .list()
            .into_iter()
            .next()
            .map(|device| {
                if app.auth.portable_attached(&device.id) {
                    format!("กำลังเชื่อมต่อกับ {}", device.client_name)
                } else {
                    format!("{} กำลังจับคู่", device.client_name)
                }
            })
            .unwrap_or_else(|| {
                if otp.is_some() && self.bitmap.is_invalid() {
                    "แสดง QR ไม่ได้ ใช้รหัส 8 หลักเพื่อจับคู่".into()
                } else {
                    String::new()
                }
            });
        for (field, new, old) in [
            (
                self.code,
                otp.map(|o| o.otp).unwrap_or_default(),
                &mut self.otp,
            ),
            (self.status, message, &mut self.message),
        ] {
            if new != *old {
                unsafe { SetWindowTextW(field, PCWSTR(wide(&new).as_ptr()))? };
                *old = new;
            }
        }
        Ok(())
    }

    fn delete_bitmap(&self) {
        if !self.bitmap.is_invalid() {
            let _ = unsafe { DeleteObject(self.bitmap.into()) };
        }
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        self.delete_bitmap();
    }
}

fn bitmap(image: &image::GrayImage) -> windows::core::Result<HBITMAP> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: image.width() as i32,
            biHeight: -(image.height() as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels = std::ptr::null_mut();
    let bitmap = unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut pixels, None, 0)? };
    let pixels =
        unsafe { std::slice::from_raw_parts_mut(pixels.cast::<u32>(), image.as_raw().len()) };
    for (pixel, shade) in pixels.iter_mut().zip(image.as_raw()) {
        *pixel = u32::from(*shade) * 0x010101;
    }
    Ok(bitmap)
}

struct Control {
    class: PCWSTR,
    text: Vec<u16>,
    style: WINDOW_STYLE,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Control {
    fn label(text: &str, x: i32, y: i32) -> Self {
        Self {
            class: w!("STATIC"),
            text: wide(text),
            style: WS_VISIBLE | WS_CHILD,
            x,
            y,
            width: CONTROL_WIDTH,
            height: 22,
        }
    }

    fn field(text: &str, x: i32, y: i32) -> Self {
        Self {
            class: w!("EDIT"),
            text: wide(text),
            style: WS_VISIBLE
                | WS_CHILD
                | WS_TABSTOP
                | WS_BORDER
                | WINDOW_STYLE((ES_READONLY | ES_AUTOHSCROLL) as u32),
            x,
            y,
            width: CONTROL_WIDTH,
            height: 27,
        }
    }

    unsafe fn create(self, parent: HWND) -> windows::core::Result<HWND> {
        unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                self.class,
                PCWSTR(self.text.as_ptr()),
                self.style,
                self.x,
                self.y,
                self.width,
                self.height,
                Some(parent),
                None,
                None,
                None,
            )?;
            SendMessageW(
                hwnd,
                WM_SETFONT,
                Some(WPARAM(GetStockObject(DEFAULT_GUI_FONT).0 as usize)),
                Some(LPARAM(1)),
            );
            Ok(hwnd)
        }
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_SYSCOMMAND if wparam.0 & 0xFFF0 == FIREWALL_MENU => {
                if let Err(error) = std::process::Command::new(system_tool("control.exe"))
                    .args(["/name", "Microsoft.WindowsFirewall"])
                    .creation_flags(CREATE_NO_WINDOW.0)
                    .spawn()
                {
                    crate::platform::win::message_box("Windows Firewall", &error.to_string());
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}
