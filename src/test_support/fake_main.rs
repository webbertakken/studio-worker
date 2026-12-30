//! A Spinner that lets one computer lend to it, as far as that computer can tell: HTTPS on
//! loopback with a certificate of its own, the three routes studio-worker calls, and a memory of
//! who called what.

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use parking_lot::Mutex;

use crate::lending::lender_code::{LenderCode, LENDER_CODE_PREFIX};
use crate::lending::main_link::fingerprint_of;
use crate::lending::wire::Main;
use crate::stt_stream::tls::StreamCertificate;

/// What the fake main is called.
pub const MAIN_NAME: &str = "Desk";
const TOKEN: &str = "spn_lender-0123_token";
const SECRET: &str = "a-secret-of-the-fake-main";

/// One call it received.
#[derive(Debug, Clone)]
pub struct Call {
    /// `POST /api/swarm/lenders`.
    pub route: String,
    /// The bearer token that came along.
    pub token: Option<String>,
    pub body: Vec<u8>,
}

/// One answer it gives.
#[derive(Debug, Clone)]
pub struct Answer {
    status: u16,
    body: Vec<u8>,
    /// Its name: a caller that has it already is answered 304.
    etag: Option<String>,
}

impl Answer {
    pub fn json(status: u16, body: &str) -> Self {
        Self::text(status, body)
    }
    pub fn text(status: u16, body: &str) -> Self {
        Self {
            status,
            body: body.as_bytes().to_vec(),
            etag: None,
        }
    }
}

struct Shared {
    calls: Mutex<Vec<Call>>,
    answers: Mutex<HashMap<String, Answer>>,
    closed: AtomicBool,
}

/// The fake main; it ends with this value.
pub struct FakeMain {
    address: String,
    certificate: StreamCertificate,
    shared: Arc<Shared>,
}

impl FakeMain {
    pub fn start() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let certificate = StreamCertificate::load_or_create(dir.path()).expect("certificate");
        let tls = certificate.server_config().expect("tls");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = format!("https://{}", listener.local_addr().expect("address"));
        let shared = Arc::new(Shared {
            calls: Mutex::default(),
            answers: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
        });
        let main = Self {
            address,
            certificate,
            shared: shared.clone(),
        };
        let credential = main.credential();
        main.answer(
            "POST /api/swarm/lenders",
            Answer::json(
                200,
                &serde_json::json!({
                    "ok": true,
                    "machineId": "0123",
                    "token": credential.token,
                    "ca": credential.ca,
                    "main": { "address": credential.address, "name": credential.name },
                })
                .to_string(),
            ),
        );
        main.names_its_image(Some("image-1"));
        main.answer(
            "POST /api/swarm/lending/leave",
            Answer::json(200, r#"{"ok":true}"#),
        );
        std::thread::spawn(move || {
            for connection in listener.incoming() {
                if shared.closed.load(Ordering::SeqCst) {
                    return;
                }
                let (Ok(connection), Ok(tls)) =
                    (connection, rustls::ServerConnection::new(tls.clone()))
                else {
                    continue;
                };
                let shared = shared.clone();
                std::thread::spawn(move || serve(connection, tls, &shared));
            }
        });
        main
    }

    /// Serve the image under this name from now on, or without one as an older Spinner does.
    pub fn names_its_image(&self, name: Option<&str>) {
        self.answer(
            "GET /api/swarm/lending/image",
            Answer {
                status: 200,
                body: self.image(),
                etag: name.map(String::from),
            },
        );
    }

    /// Serve another image from now on.
    pub fn serves_the_image(&self, image: &[u8]) {
        let body = image.to_vec();
        self.answer(
            "GET /api/swarm/lending/image",
            Answer {
                status: 200,
                body,
                etag: Some("image-2".into()),
            },
        );
    }

    /// Give `answer` to `route` (`GET /path`) from now on.
    pub fn answer(&self, route: &str, answer: Answer) {
        self.shared.answers.lock().insert(route.into(), answer);
    }

    pub fn address(&self) -> String {
        self.address.clone()
    }

    /// The calls so far, in order.
    pub fn calls(&self) -> Vec<Call> {
        self.shared.calls.lock().clone()
    }

    /// The routes called so far, in order.
    pub fn routes(&self) -> Vec<String> {
        self.calls().into_iter().map(|call| call.route).collect()
    }

    pub fn code(&self) -> LenderCode {
        LenderCode {
            addresses: vec![self.address()],
            secret: SECRET.into(),
            fingerprint: fingerprint_of(self.certificate.der()),
            through_studio: false,
        }
    }

    /// The code as a person pastes it.
    pub fn pasted_code(&self) -> String {
        let LenderCode {
            addresses,
            secret,
            fingerprint,
            ..
        } = self.code();
        Self::pasted(&serde_json::json!({ "v": 1, "a": addresses, "s": secret, "f": fingerprint }))
    }

    /// The code for a computer in another house, which goes through this studio.
    pub fn pasted_code_through(&self, studio: &str) -> String {
        let LenderCode {
            secret,
            fingerprint,
            ..
        } = self.code();
        Self::pasted(&serde_json::json!({
            "v": 2, "w": "studio", "a": [studio], "s": secret, "f": fingerprint,
        }))
    }

    fn pasted(body: &serde_json::Value) -> String {
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(body.to_string());
        format!("{LENDER_CODE_PREFIX}{encoded}")
    }

    /// What a computer that joined it holds.
    pub fn credential(&self) -> Main {
        Main {
            through_studio: false,
            name: MAIN_NAME.into(),
            address: self.address(),
            token: TOKEN.into(),
            ca: self.certificate.pem().into(),
        }
    }

    /// The Linux environment's image it serves: a few parts long.
    pub fn image(&self) -> Vec<u8> {
        (0..600_000_u32).map(|n| (n % 251) as u8).collect()
    }
}

impl Drop for FakeMain {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        // Wakes the thread that waits for the next connection.
        let _ = TcpStream::connect(self.address.trim_start_matches("https://"));
    }
}

/// One request on one connection.  A caller that hangs up half-way is nobody's concern.
fn serve(connection: TcpStream, tls: rustls::ServerConnection, shared: &Shared) {
    let mut stream = BufReader::new(rustls::StreamOwned::new(tls, connection));
    let Some((call, has)) = read_call(&mut stream) else {
        return;
    };
    let answer = shared.answers.lock().get(&call.route).cloned();
    let answer = answer.unwrap_or(Answer::text(404, "no such route"));
    let named = answer.etag.as_ref();
    let head = named.map_or(String::new(), |name| format!("etag: {name}\r\n"));
    let (status, body) = match named.is_some() && answer.etag == has {
        true => (304, Vec::new()),
        false => (answer.status, answer.body),
    };
    shared.calls.lock().push(call);
    let stream = stream.get_mut();
    let head = format!(
        "HTTP/1.1 {status} .\r\n{head}content-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(&body))
        .and_then(|()| stream.flush());
    stream.conn.send_close_notify();
    let _ = stream.flush();
}

type TlsReader = BufReader<rustls::StreamOwned<rustls::ServerConnection, TcpStream>>;

/// A call, and the name of what the caller has already.
fn read_call(stream: &mut TlsReader) -> Option<(Call, Option<String>)> {
    let line = |stream: &mut TlsReader| {
        let mut text = String::new();
        stream.read_line(&mut text).ok().filter(|read| *read > 0)?;
        Some(text.trim_end().to_string())
    };
    let first = line(stream)?;
    let route = first.rsplit_once(' ')?.0.to_string();
    let (mut token, mut has, mut length) = (None, None, 0);
    loop {
        let header = line(stream)?;
        let Some((name, value)) = header.split_once(": ") else {
            break;
        };
        match name.to_ascii_lowercase().as_str() {
            "authorization" => token = value.strip_prefix("Bearer ").map(str::to_string),
            "if-none-match" => has = Some(value.to_string()),
            "content-length" => length = value.parse().ok()?,
            _ => {}
        }
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).ok()?;
    Some((Call { route, token, body }, has))
}
