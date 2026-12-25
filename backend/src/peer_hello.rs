//! อ่านชื่อและรุ่นของ Connect เครื่องอื่นจาก /api/v1/hello โดยยอมเฉพาะเครื่องที่ถือกุญแจตรงกับ fingerprint ที่ประกาศ

use crate::{
    neighbors::{Route, clean_name},
    tls,
};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as TlsError, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{WebPkiSupportedAlgorithms, ring},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use serde_json::Value;
use std::{net::IpAddr, sync::Arc, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_REPLY: usize = 8 * 1024;

pub struct Hello {
    pub name: String,
    pub version: Option<String>,
}

pub async fn read(route: Route, fingerprint: &str) -> Option<Hello> {
    let client = reqwest::Client::builder()
        .use_preconfigured_tls(pinned(fingerprint)?)
        .local_address(IpAddr::from(route.local))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(TIMEOUT)
        .build()
        .ok()?;
    let url = format!("https://{}/api/v1/hello", route.target);
    let mut response = client.get(url).send().await.ok()?.error_for_status().ok()?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_REPLY {
            return None;
        }
    }
    let hello: Value = serde_json::from_slice(&body).ok()?;
    Some(Hello {
        name: hello["name"].as_str().and_then(clean_name)?,
        version: hello["version"].as_str().and_then(clean_name),
    })
}

fn pinned(fingerprint: &str) -> Option<ClientConfig> {
    let provider = Arc::new(ring::default_provider());
    let verifier = Pinned {
        fingerprint: fingerprint.into(),
        algorithms: provider.signature_verification_algorithms,
    };
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .ok()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Some(config)
}

/// ใบรับรองของ Connect เป็น self-signed — สิ่งที่ตรวจคือกุญแจ ไม่ใช่ชื่อหรือวันหมดอายุ
#[derive(Debug)]
struct Pinned {
    fingerprint: String,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        match tls::ed25519_key(end_entity) {
            Some(key) if tls::fingerprint(&key) == self.fingerprint => Ok(ServerCertVerified::assertion()),
            _ => Err(TlsError::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            )),
        }
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::PeerIncompatible(rustls::PeerIncompatible::Tls12NotOffered))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}
