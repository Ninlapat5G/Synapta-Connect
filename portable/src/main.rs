#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    if let Err(error) = synapta_connect::portable::run() {
        synapta_connect::platform::win::message_box(
            "Synapta Connect Portable",
            &format!("{error:#}"),
        );
        std::process::exit(1);
    }
}

#[cfg(target_os = "linux")]
fn main() {
    if let Err(error) = synapta_connect::portable::run() {
        eprintln!("Synapta Connect Portable: {error:#}");
        std::process::exit(1);
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn main() {
    eprintln!("Synapta Connect Portable requires Windows or Linux.");
    std::process::exit(1);
}
