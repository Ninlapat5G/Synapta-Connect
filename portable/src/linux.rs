use crate::{
    app::{App, AppState},
    config::{Config, Mode, PORTABLE_DISCOVERY_PORT},
    network::Listeners,
    pairing_qr,
};
use anyhow::{Context, ensure};
use std::{
    io::{IsTerminal, Write},
    net::{IpAddr, Ipv4Addr},
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    time::Duration,
};

struct Session(PathBuf);

impl Drop for Session {
    fn drop(&mut self) {
        // This directory was created exclusively for this process.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Terminal;

impl Drop for Terminal {
    fn drop(&mut self) {
        let mut out = std::io::stdout().lock();
        let _ = write!(out, "\x1b[0m\x1b[?1049l");
        let _ = out.flush();
    }
}

pub fn run() -> anyhow::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let address = match args.as_slice() {
        [] => None,
        [flag, ip] if flag == "--address" => Some(
            ip.parse::<Ipv4Addr>()
                .context("--address requires an IPv4 address")?,
        ),
        [flag] if flag == "--version" => {
            println!("synapta-connect-portable {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        [flag] if flag == "--help" => {
            println!("synapta-connect-portable [--address IPv4]");
            return Ok(());
        }
        _ => anyhow::bail!("synapta-connect-portable [--address IPv4]"),
    };
    ensure!(
        std::io::stdout().is_terminal(),
        "Open Portable in a terminal to view the pairing code."
    );
    let folder = std::env::temp_dir().join(format!(
        "synapta-connect-portable-{}",
        crate::hex::random_id(16)
    ));
    std::fs::DirBuilder::new().mode(0o700).create(&folder)?;
    let session = Session(folder);
    let config = Config {
        mode: Mode::Portable,
        port: 0,
        discovery_port: PORTABLE_DISCOVERY_PORT,
        data_dir: session.0.clone(),
        ..Config::default()
    };
    tokio::runtime::Runtime::new()?.block_on(start(config, address))
}

async fn start(config: Config, selected: Option<Ipv4Addr>) -> anyhow::Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let app = AppState::new(config)?;
    let listeners = Listeners::start(&app).await?;
    print!("\x1b[?1049h");
    let _terminal = Terminal;
    let result = tokio::select! {
        result = listeners.supervise(app.clone()) => result,
        result = display(&app, selected) => result,
        _ = crate::shutdown_signal() => Ok(()),
    };
    for device in app.auth.list() {
        app.auth.revoke(&device.id);
    }
    result
}

async fn display(app: &App, selected: Option<Ipv4Addr>) -> anyhow::Result<()> {
    let mut interval = tokio::time::interval(Duration::from_millis(500));
    let mut shown = None;
    loop {
        interval.tick().await;
        let otp = app.auth.portable_otp();
        let address = pairing_qr::addresses()
            .into_iter()
            .find_map(|adapter| match adapter.ip {
                IpAddr::V4(ip) if selected.is_none_or(|expected| expected == ip) => Some(ip),
                _ => None,
            });
        let controller = app
            .auth
            .list()
            .into_iter()
            .next()
            .map(|device| device.client_name);
        let current = (otp.as_ref().map(|o| o.expires_at), address, controller);
        if shown.as_ref() == Some(&current) {
            continue;
        }
        let mut out = std::io::stdout().lock();
        writeln!(
            out,
            "\x1b[2J\x1b[HSynapta Connect Portable · {}",
            app.config.name
        )?;
        if let Some(otp) = otp {
            if let Some(address) = address {
                let port = app.network.state().ports.port;
                writeln!(out, "{address}:{port}\n")?;
                let image = pairing_qr::image(address, port, &otp, &app.host)?;
                draw_qr(&mut out, &image)?;
            } else {
                writeln!(out, "Waiting for an active IPv4 address on this computer.")?;
            }
            writeln!(out, "\nPairing code: {}", otp.otp)?;
        } else if let Some(controller) = &current.2 {
            writeln!(out, "Paired with {}", terminal_text(controller))?;
        } else {
            writeln!(out, "Pairing is temporarily unavailable.")?;
        }
        writeln!(out, "\nCtrl+C to end the Portable session.")?;
        out.flush()?;
        shown = Some(current);
    }
}

fn terminal_text(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

fn draw_qr(out: &mut impl Write, image: &image::GrayImage) -> std::io::Result<()> {
    let scale = pairing_qr::PIXELS_PER_MODULE;
    let dark = |x: u32, y: u32| y < image.height() && image.get_pixel(x, y).0[0] == 0;
    for top in (0..image.height()).step_by((scale * 2) as usize) {
        write!(out, "\x1b[30;47m")?;
        for x in (0..image.width()).step_by(scale as usize) {
            let module = match (dark(x, top), dark(x, top + scale)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            };
            write!(out, "{module}")?;
        }
        writeln!(out, "\x1b[0m")?;
    }
    Ok(())
}
