//! Wireless mode: a TLS listener on the network, paired by QR code.
//!
//! The QR code carries the PC's address, the SHA-256 of its certificate (the
//! phone accepts no other) and a secret token (the PC accepts no phone
//! without it). USB through `adb reverse` is unaffected.

use anyhow::{bail, Context, Result};
use ring::digest::{digest, SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use std::io::Write;
use std::net::{IpAddr, UdpSocket};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::server::TlsStream;
use tokio_rustls::TlsAcceptor;
use tracing::{info, warn};

use crate::config;

pub const TOKEN_LEN: usize = 32;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(8);
/// Give up on a phone that stopped acknowledging data (left the network).
const DEAD_LINK_TIMEOUT: Duration = Duration::from_secs(10);
/// Unauthenticated connections being handled at once.
const MAX_PENDING: usize = 8;

/// The wireless port sits next to the USB one.
pub fn port_for(usb_port: u16) -> u16 {
    usb_port.checked_add(1).unwrap_or(usb_port - 1)
}

/// The PC's certificate, key and pairing token.
pub struct Identity {
    cert: Vec<u8>,
    key: Vec<u8>,
    token: [u8; TOKEN_LEN],
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut f| f.write_all(data))
        .with_context(|| format!("writing {}", path.display()))
}

fn dir() -> Result<PathBuf> {
    Ok(config::config_dir()?.join("wifi"))
}

impl Identity {
    fn generate() -> Result<Self> {
        let made = rcgen::generate_simple_self_signed(vec!["kdesk".to_string()])?;
        let mut token = [0u8; TOKEN_LEN];
        if SystemRandom::new().fill(&mut token).is_err() {
            bail!("no random numbers available");
        }
        Ok(Self {
            cert: made.cert.der().to_vec(),
            key: made.signing_key.serialize_der(),
            token,
        })
    }

    fn load_from(dir: &Path) -> Option<Self> {
        Some(Self {
            cert: std::fs::read(dir.join("cert.der")).ok()?,
            key: std::fs::read(dir.join("key.der")).ok()?,
            token: std::fs::read(dir.join("token")).ok()?.try_into().ok()?,
        })
    }

    fn save_to(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        write_private(&dir.join("cert.der"), &self.cert)?;
        write_private(&dir.join("key.der"), &self.key)?;
        write_private(&dir.join("token"), &self.token)
    }

    /// The saved identity, made on first use.
    pub fn load_or_create() -> Result<Self> {
        let dir = dir()?;
        if let Some(found) = Self::load_from(&dir) {
            return Ok(found);
        }
        let made = Self::generate()?;
        made.save_to(&dir)?;
        Ok(made)
    }

    /// What the QR code says.
    pub fn pairing_uri(&self, host: IpAddr, port: u16) -> String {
        format!(
            "kdesk://pair?h={host}&p={port}&f={}&t={}",
            hex(digest(&SHA256, &self.cert).as_ref()),
            hex(&self.token)
        )
    }

    fn acceptor(&self) -> Result<TlsAcceptor> {
        let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(self.cert.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone())),
            )?;
        Ok(TlsAcceptor::from(Arc::new(config)))
    }
}

/// Unpair every phone. A new identity is made the next time one is needed.
pub fn forget() -> Result<()> {
    match std::fs::remove_dir_all(dir()?) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// The address this PC uses on the local network.
pub fn lan_address() -> Result<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    // Connecting a UDP socket sends nothing; it only picks the route.
    socket
        .connect("10.255.255.255:9")
        .context("this PC doesn't seem to be on a network")?;
    Ok(socket.local_addr()?.ip())
}

/// The URI to show as a QR code for a server on `usb_port`.
pub fn pairing_uri(usb_port: u16) -> Result<String> {
    Ok(Identity::load_or_create()?.pairing_uri(lan_address()?, port_for(usb_port)))
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

async fn authenticate(
    stream: TcpStream,
    acceptor: TlsAcceptor,
    token: [u8; TOKEN_LEN],
) -> Result<TlsStream<TcpStream>> {
    stream.set_nodelay(true)?;
    socket2::SockRef::from(&stream).set_tcp_user_timeout(Some(DEAD_LINK_TIMEOUT))?;
    socket2::SockRef::from(&stream).set_tcp_keepalive(
        &socket2::TcpKeepalive::new()
            .with_time(Duration::from_secs(5))
            .with_interval(Duration::from_secs(2)),
    )?;
    let mut tls = acceptor.accept(stream).await?;
    let mut offered = [0u8; TOKEN_LEN];
    tls.read_exact(&mut offered).await?;
    if !same(&offered, &token) {
        bail!("wrong pairing token");
    }
    Ok(tls)
}

/// Phones that connected over the network and proved they are paired.
pub struct Listener {
    ready: mpsc::Receiver<(TlsStream<TcpStream>, String)>,
    task: tokio::task::JoinHandle<()>,
}

impl Listener {
    pub async fn bind(port: u16) -> Result<Self> {
        Self::bind_with(("0.0.0.0", port), &Identity::load_or_create()?).await
    }

    async fn bind_with(addr: (&str, u16), identity: &Identity) -> Result<Self> {
        let listener = TcpListener::bind(addr)
            .await
            .with_context(|| format!("binding port {} for wireless", addr.1))?;
        Ok(Self::serve(listener, identity.acceptor()?, identity.token))
    }

    fn serve(listener: TcpListener, acceptor: TlsAcceptor, token: [u8; TOKEN_LEN]) -> Self {
        let (tx, ready) = mpsc::channel(1);
        let task = tokio::spawn(async move {
            let slots = Arc::new(tokio::sync::Semaphore::new(MAX_PENDING));
            loop {
                let (stream, peer) = match listener.accept().await {
                    Ok(x) => x,
                    Err(e) => {
                        warn!("wireless accept failed: {e}");
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                };
                let Ok(slot) = slots.clone().try_acquire_owned() else {
                    continue;
                };
                let (tx, acceptor) = (tx.clone(), acceptor.clone());
                // Off the accept loop, so a slow stranger can't hold it up.
                tokio::spawn(async move {
                    let _slot = slot;
                    let attempt = authenticate(stream, acceptor, token);
                    match tokio::time::timeout(HANDSHAKE_TIMEOUT, attempt).await {
                        Ok(Ok(tls)) => {
                            info!("paired phone connected from {peer}");
                            // Busy with another phone: drop this one, it retries.
                            let _ = tx.try_send((tls, peer.to_string()));
                        }
                        Ok(Err(e)) => warn!("rejected {peer}: {e:#}"),
                        Err(_) => warn!("rejected {peer}: too slow"),
                    }
                });
            }
        });
        Self { ready, task }
    }

    /// The next paired phone.
    pub async fn accept(&mut self) -> Option<(TlsStream<TcpStream>, String)> {
        self.ready.recv().await
    }

    /// Throw away phones that queued up while another one was being served.
    pub fn drain(&mut self) {
        while self.ready.try_recv().is_ok() {}
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;
    use tokio_rustls::rustls::{ClientConfig, RootCertStore};
    use tokio_rustls::TlsConnector;

    async fn connect(identity: &Identity, port: u16, token: &[u8]) {
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from(identity.cert.clone()))
            .unwrap();
        let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let mut tls = TlsConnector::from(Arc::new(config))
            .connect("kdesk".try_into().unwrap(), tcp)
            .await
            .unwrap();
        tls.write_all(token).await.unwrap();
        tls.flush().await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    async fn accepted(right_token: bool) -> bool {
        let identity = Identity::generate().unwrap();
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = tcp.local_addr().unwrap().port();
        let mut listener = Listener::serve(tcp, identity.acceptor().unwrap(), identity.token);
        let token = if right_token {
            identity.token
        } else {
            [0; TOKEN_LEN]
        };
        connect(&identity, port, &token).await;
        tokio::time::timeout(Duration::from_millis(500), listener.accept())
            .await
            .is_ok()
    }

    #[tokio::test]
    async fn paired_phone_gets_in() {
        assert!(accepted(true).await);
    }

    #[tokio::test]
    async fn stranger_is_rejected() {
        assert!(!accepted(false).await);
    }

    #[test]
    fn identity_survives_a_save() {
        let dir = std::env::temp_dir().join(format!("kdesk-wifi-{}", std::process::id()));
        let made = Identity::generate().unwrap();
        made.save_to(&dir).unwrap();
        let back = Identity::load_from(&dir).unwrap();
        let ip: IpAddr = "192.168.1.2".parse().unwrap();
        assert_eq!(made.pairing_uri(ip, 7421), back.pairing_uri(ip, 7421));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn port_next_door() {
        assert_eq!(port_for(7420), 7421);
        assert_eq!(port_for(65535), 65534);
    }
}
