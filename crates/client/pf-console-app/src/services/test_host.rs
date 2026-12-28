//! A host's management port for tests: HTTPS on loopback that keeps every request it read and
//! answers what the test says. A UDP socket beside it stands in for the host's stream port, so
//! a test can say that no request dialled that one. `pf-client-core`'s `tests/mgmt_requests.rs`
//! includes this file by its path.
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use punktfunk_core::quic::endpoint::{fingerprint_of_pem, generate_identity_mldsa87};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};

/// One request as the host read it.
#[derive(Clone, Debug)]
pub(crate) struct Asked {
    /// The method and the target: `GET /api/v1/library`.
    pub(crate) line: String,
    /// Names in lower case.
    headers: Vec<(String, String)>,
    pub(crate) body: String,
    /// The fingerprint of the certificate the client presented.
    pub(crate) device: Option<[u8; 32]>,
}

impl Asked {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        let found = self.headers.iter().find(|(n, _)| n == name);
        found.map(|(_, value)| value.as_str())
    }
}

/// A whole answer: `status`, a body of `kind`, and a close.
pub(crate) fn reply(status: u16, kind: &str, body: impl AsRef<[u8]>) -> Vec<u8> {
    let body = body.as_ref();
    let mut all = format!(
        "HTTP/1.1 {status} Said\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    all.extend_from_slice(body);
    all
}

pub(crate) fn json(status: u16, body: impl ToString) -> Vec<u8> {
    reply(status, "application/json", body.to_string())
}

pub(crate) struct TestHost {
    pub(crate) port: u16,
    /// The fingerprint of the certificate it answers under.
    pub(crate) pin: [u8; 32],
    pub(crate) stream_port: u16,
    stream: UdpSocket,
    asked: Arc<Mutex<Vec<Asked>>>,
}

impl TestHost {
    /// A host that sends back the bytes `answer` gives for each request. No bytes is no
    /// answer: the connection stays open.
    pub(crate) fn start(answer: impl Fn(&Asked) -> Vec<u8> + Send + 'static) -> TestHost {
        punktfunk_core::tls::install_default_provider();
        // The certificate a host shows every app that presents its own ML-DSA-87 one.
        let (cert, key) = generate_identity_mldsa87().expect("a host identity");
        let leaf = CertificateDer::from_pem_slice(cert.as_bytes()).expect("its certificate");
        let secret = PrivateKeyDer::from_pem_slice(key.as_bytes()).expect("its key");
        let tls = rustls::ServerConfig::builder()
            .with_client_cert_verifier(Arc::new(AnyDevice))
            .with_single_cert(vec![leaf], secret)
            .expect("a server config");
        let tls = Arc::new(tls);
        let pin = fingerprint_of_pem(&cert).expect("the host's pin");
        TestHost::listen(pin, answer, move |tcp| {
            let conn = rustls::ServerConnection::new(tls.clone()).expect("a server session");
            Socket::Tls(Box::new(rustls::StreamOwned::new(conn, tcp)))
        })
    }

    /// A server on the public internet, which speaks HTTP and has no pin.
    pub(crate) fn public(answer: impl Fn(&Asked) -> Vec<u8> + Send + 'static) -> TestHost {
        punktfunk_core::tls::install_default_provider();
        TestHost::listen([0; 32], answer, Socket::Plain)
    }

    fn listen(
        pin: [u8; 32],
        answer: impl Fn(&Asked) -> Vec<u8> + Send + 'static,
        open: impl Fn(TcpStream) -> Socket + Send + 'static,
    ) -> TestHost {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        let port = listener.local_addr().expect("its address").port();
        let stream = UdpSocket::bind("127.0.0.1:0").expect("a stream port");
        stream.set_nonblocking(true).expect("a socket to poll");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        std::thread::spawn(move || {
            let mut unanswered = Vec::new();
            for tcp in listener.incoming() {
                let tcp = tcp.expect("a connection");
                let _ = tcp.set_read_timeout(Some(Duration::from_secs(10)));
                let mut socket = open(tcp);
                // A client that refuses the certificate ends the handshake inside this read.
                let Some(request) = read_request(&mut socket) else {
                    continue;
                };
                seen.lock().unwrap().push(request.clone());
                let answer = answer(&request);
                if answer.is_empty() {
                    unanswered.push(socket);
                    continue;
                }
                // A client may stop reading: a cover past its cap.
                let _ = socket.stream().write_all(&answer);
                socket.close();
            }
        });
        TestHost {
            port,
            pin,
            stream_port: stream.local_addr().expect("its address").port(),
            stream,
            asked,
        }
    }

    pub(crate) fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap().clone()
    }

    /// Every request's method and target, in the order they came.
    pub(crate) fn lines(&self) -> Vec<String> {
        self.asked().into_iter().map(|a| a.line).collect()
    }

    /// Whether anything was sent to the stream port.
    pub(crate) fn stream_port_dialled(&self) -> bool {
        self.stream.recv(&mut [0; 2048]).is_ok()
    }
}

trait Stream: Read + Write {}
impl<S: Read + Write> Stream for S {}

enum Socket {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ServerConnection, TcpStream>>),
}

impl Socket {
    fn stream(&mut self) -> &mut dyn Stream {
        match self {
            Socket::Plain(tcp) => tcp,
            Socket::Tls(tls) => tls,
        }
    }

    fn device(&self) -> Option<[u8; 32]> {
        let Socket::Tls(tls) = self else {
            return None;
        };
        let leaf = tls.conn.peer_certificates()?.first()?;
        Some(punktfunk_core::tls::cert_fingerprint(leaf))
    }

    fn close(mut self) {
        if let Socket::Tls(tls) = &mut self {
            tls.conn.send_close_notify();
        }
        let _ = self.stream().flush();
    }
}

fn read_request(socket: &mut Socket) -> Option<Asked> {
    let mut got = Vec::new();
    let mut more = |got: &mut Vec<u8>| {
        let mut chunk = [0; 4096];
        let n = socket.stream().read(&mut chunk).ok().filter(|n| *n > 0)?;
        got.extend_from_slice(&chunk[..n]);
        Some(())
    };
    let end = loop {
        if let Some(at) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        more(&mut got)?;
    };
    let head = String::from_utf8_lossy(&got[..end]).into_owned();
    let (line, headers) = head.split_once("\r\n")?;
    let headers: Vec<_> = headers
        .split("\r\n")
        .filter_map(|h| h.split_once(": "))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.to_string()))
        .collect();
    let length = headers.iter().find(|(name, _)| name == "content-length");
    let length: usize = length.map_or(0, |(_, value)| value.parse().expect("a length"));
    while got.len() < end + 4 + length {
        more(&mut got)?;
    }
    Some(Asked {
        line: line.strip_suffix(" HTTP/1.1")?.to_string(),
        headers,
        body: String::from_utf8_lossy(&got[end + 4..]).into_owned(),
        device: socket.device(),
    })
}

/// Takes any client certificate whose key the client holds. The test reads which one it was.
#[derive(Debug)]
struct AnyDevice;

fn algorithms() -> rustls::crypto::WebPkiSupportedAlgorithms {
    let provider = rustls::crypto::CryptoProvider::get_default().expect("the TLS provider");
    provider.signature_verification_algorithms
}

impl ClientCertVerifier for AnyDevice {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &algorithms())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &algorithms())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        algorithms().supported_schemes()
    }
}
