//! The studio as a computer that lends to a main in another house can tell: it joins that
//! computer's connection with the main, and reads nothing of what goes along.

use std::net::SocketAddr;
use std::sync::Arc;

use futures_util::{SinkExt as _, StreamExt as _};
use parking_lot::Mutex;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::Message;

/// Who may come in, and what for.
#[derive(Default)]
struct Shared {
    /// The refusal everybody is given: its status and its code.
    refusal: Mutex<Option<(u16, &'static str)>>,
    /// The path and the bearer of each connection.
    asked: Mutex<Vec<(String, String)>>,
    /// Everything that went along.
    seen: Mutex<Vec<u8>>,
}

/// The fake studio; it ends with this value.
pub struct FakeStudio {
    pub address: String,
    shared: Arc<Shared>,
    _open: oneshot::Sender<()>,
}

impl FakeStudio {
    /// A studio whose one main is at `main`, an `https` address on loopback.
    pub fn before(main: &str) -> Self {
        let main: SocketAddr = main
            .trim_start_matches("https://")
            .parse()
            .expect("the main's address");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let address = format!("http://{}", listener.local_addr().expect("address"));
        let shared = Arc::new(Shared::default());
        let (open, closed) = oneshot::channel::<()>();
        let theirs = shared.clone();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            runtime.block_on(async {
                let listener = TcpListener::from_std(listener).expect("listener");
                let serve = async {
                    while let Ok((lender, _)) = listener.accept().await {
                        tokio::spawn(join(lender, main, theirs.clone()));
                    }
                };
                tokio::select! { _ = closed => {}, () = serve => {} }
            });
        });
        Self {
            address,
            shared,
            _open: open,
        }
    }

    /// Turn everybody away from now on, or nobody.
    pub fn refuses(&self, refusal: Option<(u16, &'static str)>) {
        *self.shared.refusal.lock() = refusal;
    }

    /// The path and the bearer of each connection so far.
    pub fn asked(&self) -> Vec<(String, String)> {
        self.shared.asked.lock().clone()
    }

    /// Whether these words went along for the studio to read.
    pub fn has_seen(&self, words: &str) -> bool {
        let seen = self.shared.seen.lock();
        seen.windows(words.len())
            .any(|part| part == words.as_bytes())
    }
}

/// Join one connection of a lender with the main, until either ends it.
async fn join(lender: TcpStream, main: SocketAddr, shared: Arc<Shared>) {
    // The size is the library's.
    #[allow(clippy::result_large_err)]
    let let_in = |request: &Request, response: Response| {
        let bearer = request.headers().get("authorization");
        let bearer = bearer.and_then(|value| value.to_str().ok());
        shared.asked.lock().push((
            request.uri().path().to_string(),
            bearer.unwrap_or_default().to_string(),
        ));
        match *shared.refusal.lock() {
            None => Ok(response),
            Some((status, code)) => {
                let body = Some(format!(r#"{{"error":"no","code":"{code}"}}"#));
                let mut refused = ErrorResponse::new(body);
                *refused.status_mut() = status.try_into().expect("a status");
                Err(refused)
            }
        }
    };
    let Ok(mut lender) = tokio_tungstenite::accept_hdr_async(lender, let_in).await else {
        return;
    };
    let mut main = TcpStream::connect(main).await.expect("the main is there");
    let mut said = lender.send(Message::text(r#"{"joined":true}"#)).await;
    let (mut part, mut taken) = (vec![0; 64 * 1024], 0);
    while said.is_ok() {
        tokio::select! {
            read = main.read(&mut part) => match read {
                Ok(read) if read > 0 => {
                    shared.seen.lock().extend_from_slice(&part[..read]);
                    said = lender.send(Message::binary(part[..read].to_vec())).await;
                }
                _ => {
                    let _ = lender.send(Message::text(r#"{"ended":"left"}"#)).await;
                    // What it still says is heard out: a connection cut short loses what was on its way.
                    let _ = lender.close(None).await;
                    while let Some(Ok(_)) = lender.next().await {}
                    break;
                }
            },
            message = lender.next() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    shared.seen.lock().extend_from_slice(&bytes);
                    if main.write_all(&bytes).await.is_err() {
                        break;
                    }
                    taken += bytes.len();
                    said = lender.send(Message::text(format!(r#"{{"taken":{taken}}}"#))).await;
                }
                Some(Ok(Message::Text(_))) => {}
                _ => break,
            },
        }
    }
}
