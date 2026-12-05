use crate::{auth::OtpInfo, netif, tls::HostIdentity};
use image::GrayImage;
use qrcodegen::{QrCode, QrCodeEcc};
use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr};

pub(crate) const PIXELS_PER_MODULE: u32 = 4;

#[derive(Serialize)]
struct Payload<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    v: u8,
    address: Ipv4Addr,
    port: u16,
    otp: &'a str,
    fingerprint: &'a str,
    expires_at: u64,
}

pub(crate) fn addresses() -> Vec<netif::NetIf> {
    let mut adapters = netif::list();
    adapters.retain(|adapter| matches!(adapter.ip, IpAddr::V4(ip) if !ip.is_unspecified() && !ip.is_multicast()));
    adapters.sort_by_key(|adapter| match adapter.kind {
        "physical" => 0,
        "vpn" => 1,
        _ => 2,
    });
    let mut seen = std::collections::HashSet::new();
    adapters.retain(|adapter| seen.insert(adapter.ip));
    adapters
}

pub(crate) fn image(address: Ipv4Addr, port: u16, otp: &OtpInfo, host: &HostIdentity) -> anyhow::Result<GrayImage> {
    let text = serde_json::to_string(&Payload {
        kind: "synapta-connect-pair",
        v: 1,
        address,
        port,
        otp: &otp.otp,
        fingerprint: &host.fingerprint(),
        expires_at: otp.expires_at,
    })?;
    let qr = QrCode::encode_text(&text, QrCodeEcc::Medium)?;
    const BORDER: i32 = 4;
    const SCALE: i32 = PIXELS_PER_MODULE as i32;
    let pixels = ((qr.size() + 2 * BORDER) * SCALE) as u32;
    Ok(GrayImage::from_fn(pixels, pixels, |x, y| {
        let dark = qr.get_module(x as i32 / SCALE - BORDER, y as i32 / SCALE - BORDER);
        image::Luma([if dark { 0 } else { 255 }])
    }))
}
