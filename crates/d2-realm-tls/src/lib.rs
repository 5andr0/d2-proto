//! 100% pure-Rust TLS 1.3 transport and RFC 5705/8446 channel-binding helpers for `CAP_REALM_PROOF`.
//!
//! Uses `rustls` with the pure-Rust `rustls-pure` crypto provider (zero C, zero assembly, zero FFI,
//! TLS 1.3 only), enforces `ALPN = b"d2-realm-proof/1"`, disables TLS session resumption/tickets,
//! and exports the 32-byte `EXPORTER-Channel-Binding` value from the authenticated TLS 1.3 session.

use std::io;
use std::path::Path;
use std::sync::Arc;

use d2_gs::d2r::{REALM_PROOF_ALPN, REALM_PROOF_EXPORTER_LABEL};
use ed25519_dalek::pkcs8::EncodePrivateKey;
use ed25519_dalek::{Signature, Signer, SigningKey};
use rcgen::{CertificateParams, DistinguishedName, DnType, PKCS_ED25519, PublicKeyData, SigningKey as RcgenSigningKey};
use rustls::server::NoServerSessionStorage;
use rustls::{ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};

/// Load one or more X.509 certificates from a PEM file in pure Rust.
pub fn load_pem_certs(path: &Path) -> Result<Vec<CertificateDer<'static>>, String> {
    let certs: Result<Vec<_>, _> = CertificateDer::pem_file_iter(path)
        .map_err(|e| format!("failed to read PEM certificates from {}: {e}", path.display()))?
        .collect();
    let certs = certs
        .map_err(|e| format!("invalid PEM certificate in {}: {e}", path.display()))?;
    if certs.is_empty() {
        return Err(format!("no certificates found in {}", path.display()));
    }
    Ok(certs)
}

/// Load a private key (PKCS#8, PKCS#1, or SEC1) from a PEM file in pure Rust.
pub fn load_pem_private_key(path: &Path) -> Result<PrivateKeyDer<'static>, String> {
    PrivateKeyDer::from_pem_file(path)
        .map_err(|e| format!("failed to read PEM private key from {}: {e}", path.display()))
}

/// Ephemeral self-signed Ed25519 server certificate + private key generated in 100% pure Rust
/// for local testing and development.
#[derive(Clone)]
pub struct EphemeralServerIdentity {
    pub cert_der: CertificateDer<'static>,
    pub key_pkcs8_der: Vec<u8>,
    pub server_name: String,
}

struct PureEd25519Key {
    signing: SigningKey,
    public_bytes: [u8; 32],
}

impl PublicKeyData for PureEd25519Key {
    fn der_bytes(&self) -> &[u8] {
        &self.public_bytes
    }

    fn algorithm(&self) -> &'static rcgen::SignatureAlgorithm {
        &PKCS_ED25519
    }
}

impl RcgenSigningKey for PureEd25519Key {
    fn sign(&self, msg: &[u8]) -> Result<Vec<u8>, rcgen::Error> {
        let sig: Signature = self.signing.sign(msg);
        Ok(sig.to_bytes().to_vec())
    }
}

impl EphemeralServerIdentity {
    /// Generate a fresh self-signed Ed25519 X.509 certificate for `dns_name` (e.g. `"localhost"`).
    pub fn generate(dns_name: &str) -> Result<Self, String> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|e| format!("entropy failure: {e}"))?;
        let signing = SigningKey::from_bytes(&seed);
        let pkcs8 = signing
            .to_pkcs8_der()
            .map_err(|e| format!("Ed25519 PKCS#8 encode failed: {e}"))?;
        let key_pkcs8_der = pkcs8.as_bytes().to_vec();

        let mut params = CertificateParams::new(vec![dns_name.to_owned()])
            .map_err(|e| format!("invalid certificate SAN '{dns_name}': {e}"))?;
        let mut serial_bytes = [0u8; 16];
        getrandom::fill(&mut serial_bytes).map_err(|e| format!("entropy failure: {e}"))?;
        serial_bytes[0] &= 0x7f;
        serial_bytes[0] |= 0x01;
        params.serial_number = Some(rcgen::SerialNumber::from_slice(&serial_bytes));
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, dns_name);
        params.distinguished_name = dn;

        let public_bytes = signing.verifying_key().to_bytes();
        let pure_key = PureEd25519Key { signing, public_bytes };
        let cert = params
            .self_signed(&pure_key)
            .map_err(|e| format!("self-signed cert generation failed: {e}"))?;

        Ok(Self {
            cert_der: cert.der().clone(),
            key_pkcs8_der,
            server_name: dns_name.to_owned(),
        })
    }

    /// Return the PKCS#8 private key wrapped as a [`PrivateKeyDer`].
    pub fn private_key_der(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_pkcs8_der.clone()))
    }
}

/// Build a pure-Rust TLS 1.3-only [`ServerConfig`] with:
/// - `ALPN = [b"d2-realm-proof/1"]`
/// - session tickets and server session storage disabled (no resumption)
pub fn build_tls_server_config(
    certs: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<Arc<ServerConfig>, String> {
    let provider = Arc::new(rustls_pure::provider());
    let mut cfg = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("TLS 1.3 server version config failed: {e}"))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("TLS server certificate config failed: {e}"))?;
    cfg.alpn_protocols = vec![REALM_PROOF_ALPN.to_vec()];
    cfg.send_tls13_tickets = 0;
    cfg.session_storage = Arc::new(NoServerSessionStorage {});
    Ok(Arc::new(cfg))
}

/// Build a pure-Rust TLS 1.3-only [`ClientConfig`] trusting `trusted_roots` and offering
/// `ALPN = [b"d2-realm-proof/1"]` (or custom `alpn` for negative ALPN tests).
pub fn build_tls_client_config(
    trusted_roots: &[CertificateDer<'static>],
    alpn: &[&[u8]],
) -> Result<Arc<ClientConfig>, String> {
    let mut roots = RootCertStore::empty();
    for cert in trusted_roots {
        roots
            .add(cert.clone())
            .map_err(|e| format!("invalid trusted root cert: {e}"))?;
    }
    let provider = Arc::new(rustls_pure::provider());
    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("TLS 1.3 client version config failed: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    cfg.resumption = rustls::client::Resumption::disabled();
    Ok(Arc::new(cfg))
}

/// Parse a DNS or IP server name for TLS client authentication.
pub fn server_name(name: &str) -> Result<ServerName<'static>, String> {
    ServerName::try_from(name.to_owned()).map_err(|e| format!("invalid TLS server name '{name}': {e}"))
}

/// Verify that a completed server TLS connection negotiated TLS 1.3 with ALPN `d2-realm-proof/1`
/// and export its 32-byte `EXPORTER-Channel-Binding` value.
pub fn export_server_channel_binding(conn: &ServerConnection) -> io::Result<[u8; 32]> {
    if conn.protocol_version() != Some(rustls::ProtocolVersion::TLSv1_3) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "realm proof requires TLS 1.3",
        ));
    }
    if conn.alpn_protocol() != Some(REALM_PROOF_ALPN) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "realm proof requires ALPN d2-realm-proof/1",
        ));
    }
    let mut binding = [0u8; 32];
    conn.export_keying_material(&mut binding, REALM_PROOF_EXPORTER_LABEL, None)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("TLS exporter failed: {e}")))?;
    Ok(binding)
}

/// Verify that a completed client TLS connection negotiated TLS 1.3 with ALPN `d2-realm-proof/1`
/// and export its 32-byte `EXPORTER-Channel-Binding` value.
pub fn export_client_channel_binding(conn: &ClientConnection) -> io::Result<[u8; 32]> {
    if conn.protocol_version() != Some(rustls::ProtocolVersion::TLSv1_3) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "realm proof requires TLS 1.3",
        ));
    }
    if conn.alpn_protocol() != Some(REALM_PROOF_ALPN) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "realm proof requires ALPN d2-realm-proof/1",
        ));
    }
    let mut binding = [0u8; 32];
    conn.export_keying_material(&mut binding, REALM_PROOF_EXPORTER_LABEL, None)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("TLS exporter failed: {e}")))?;
    Ok(binding)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    #[test]
    fn pure_rust_tls13_matches_exporter_and_rejects_wrong_alpn() {
        let identity = EphemeralServerIdentity::generate("localhost").unwrap();
        let server_cfg = build_tls_server_config(
            vec![identity.cert_der.clone()],
            identity.private_key_der(),
        )
        .unwrap();
        let good_client_cfg = build_tls_client_config(
            std::slice::from_ref(&identity.cert_der),
            &[REALM_PROOF_ALPN],
        )
        .unwrap();
        let wrong_alpn_cfg = build_tls_client_config(
            std::slice::from_ref(&identity.cert_der),
            &[b"wrong-alpn/1"],
        )
        .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        // 1. Valid TLS 1.3 handshake with matching ALPN and identical 32-byte channel binding.
        let scfg = Arc::clone(&server_cfg);
        let server_handle = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut conn = ServerConnection::new(scfg).unwrap();
            let mut tls = rustls::Stream::new(&mut conn, &mut sock);
            let mut ping = [0u8; 4];
            tls.read_exact(&mut ping).unwrap();
            assert_eq!(&ping, b"PING");
            tls.write_all(b"PONG").unwrap();
            tls.flush().unwrap();
            let cb = export_server_channel_binding(&conn).unwrap();

            // 2. Second connection with wrong ALPN must fail TLS handshake or ALPN check.
            let (mut sock2, _) = listener.accept().unwrap();
            let mut conn2 = ServerConnection::new(Arc::clone(&server_cfg)).unwrap();
            let mut tls2 = rustls::Stream::new(&mut conn2, &mut sock2);
            let mut buf = [0u8; 1];
            let read_res = tls2.read(&mut buf);
            let cb2 = export_server_channel_binding(&conn2);
            assert!(read_res.is_err() || cb2.is_err(), "wrong ALPN must be rejected");
            cb
        });

        let mut csock = TcpStream::connect(addr).unwrap();
        let mut cconn = ClientConnection::new(good_client_cfg, server_name("localhost").unwrap()).unwrap();
        let mut ctls = rustls::Stream::new(&mut cconn, &mut csock);
        ctls.write_all(b"PING").unwrap();
        ctls.flush().unwrap();
        let mut pong = [0u8; 4];
        ctls.read_exact(&mut pong).unwrap();
        assert_eq!(&pong, b"PONG");
        let client_cb = export_client_channel_binding(&cconn).unwrap();
        drop(csock);

        // 2. Wrong ALPN client connection fails closed.
        let mut csock2 = TcpStream::connect(addr).unwrap();
        let mut cconn2 = ClientConnection::new(wrong_alpn_cfg, server_name("localhost").unwrap()).unwrap();
        let mut ctls2 = rustls::Stream::new(&mut cconn2, &mut csock2);
        let _ = ctls2.write_all(b"X");
        let _ = ctls2.flush();
        let mut b = [0u8; 1];
        let _ = ctls2.read(&mut b);
        assert!(export_client_channel_binding(&cconn2).is_err());

        let server_cb = server_handle.join().unwrap();
        assert_eq!(client_cb, server_cb);
        assert_ne!(client_cb, [0u8; 32]);
    }
}
