//! The road to a main in another house: through the studio, which joins a connection of this
//! computer and one of the main and can read neither.
//! Rule: docs/runtime/lend-to-spinner.md, "Through the studio".
//!
//! A [`Door`] is a port of this computer's own loopback.  Whoever calls it speaks to the main, over
//! HTTPS as on the home network.  Only this computer's own few calls go through one here: the lender
//! program opens another for its own.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::{Error, Message};

use super::TRACE_TARGET;
use crate::config::Config;

/// How long a connection waits for its other end.  Safe range 5..=30 s.
const JOIN_WITHIN: Duration = Duration::from_secs(10);
/// How much may be on its way before the other end has taken it, for the studio holds what waits.
/// Safe range 1..=16 MB.
const WINDOW: u64 = 4 * 1024 * 1024;
/// How often this end says what it took.  Safe range 64 KB..=1 MB.
const TAKEN_EVERY: u64 = 512 * 1024;
const PART: usize = 64 * 1024;
/// What the pass is for, so that no other use of the token's hash makes the same words.
const PASS_PURPOSE: &[u8] = b"studio-worker lending pass v1";

/// What opens the road for this computer.  The pass is made of its token in the studio, opens
/// nothing else there and says nothing of that token; it is a secret all the same.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoadAccess {
    /// The studio, as an origin.
    pub studio: String,
    /// This computer, as the studio knows it.
    pub worker: String,
    pub pass: String,
}

impl std::fmt::Debug for RoadAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoadAccess")
            .field("studio", &self.studio)
            .field("worker", &self.worker)
            .finish_non_exhaustive()
    }
}

impl RoadAccess {
    /// This computer's, once the studio has let it in.
    pub fn of(cfg: &Config) -> Option<Self> {
        let (worker, token) = (cfg.worker_id.as_deref()?, cfg.auth_token.as_deref()?);
        let studio = url::Url::parse(&cfg.api_base_url).ok()?;
        Some(Self {
            studio: studio.origin().ascii_serialization(),
            worker: worker.to_string(),
            pass: pass_of(token),
        })
    }
}

fn pass_of(token: &str) -> String {
    let hash = hex::encode(Sha256::digest(token.as_bytes()));
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, hash.as_bytes());
    hex::encode(ring::hmac::sign(&key, PASS_PURPOSE))
}

/// A way to the main that stands open for as long as this value lives.
pub struct Door {
    address: String,
    /// Why the last connection came to nothing, in the words of whoever knows.
    refusal: Arc<Mutex<Option<String>>>,
    _open: oneshot::Sender<()>,
}

impl Door {
    pub fn open(access: RoadAccess) -> io::Result<Self> {
        let listener = std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
        listener.set_nonblocking(true)?;
        // The main's certificate has this name, whatever the port is.
        let address = format!("https://localhost:{}", listener.local_addr()?.port());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (open, closed) = oneshot::channel::<()>();
        let refusal = Arc::new(Mutex::new(None));
        let said = refusal.clone();
        std::thread::Builder::new()
            .name("lending road".into())
            .spawn(move || {
                runtime.block_on(async {
                    tokio::select! {
                        _ = closed => {}
                        result = serve(listener, access, said) => {
                            if let Err(e) = result {
                                tracing::error!(target: TRACE_TARGET, op = "road", error = %e, "the door to the road does not open");
                            }
                        }
                    }
                });
            })?;
        Ok(Self {
            address,
            refusal,
            _open: open,
        })
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    /// Why the last connection came to nothing; `None` when it did not.
    pub fn refusal(&self) -> Option<String> {
        self.refusal.lock().clone()
    }
}

async fn serve(
    listener: std::net::TcpListener,
    access: RoadAccess,
    refusal: Arc<Mutex<Option<String>>>,
) -> io::Result<()> {
    let listener = TcpListener::from_std(listener)?;
    let access = Arc::new(access);
    loop {
        let (local, _) = listener.accept().await?;
        let (access, refusal) = (access.clone(), refusal.clone());
        tokio::spawn(async move {
            let ended = carry(local, &access).await;
            if let Err(why) = &ended {
                tracing::warn!(target: TRACE_TARGET, op = "road", worker = %access.worker, error = %why, "a connection to the main ended");
            }
            *refusal.lock() = ended.err();
        });
    }
}

/// What the studio or the other end says, beside the bytes.
#[derive(Deserialize, Default)]
struct Frame {
    #[serde(default)]
    joined: bool,
    taken: Option<u64>,
    ended: Option<String>,
}

fn frame_of(text: &str) -> Frame {
    serde_json::from_str(text).unwrap_or_default()
}

type Studio = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

/// Carry one connection until either end closes it.
async fn carry(mut local: TcpStream, access: &RoadAccess) -> Result<(), String> {
    let mut studio = tokio::time::timeout(JOIN_WITHIN, joined(access))
        .await
        .map_err(|_| "the computer it lends to does not answer".to_string())??;
    let (mut sent, mut they_took, mut took, mut said) = (0_u64, 0_u64, 0_u64, 0_u64);
    let mut part = vec![0; PART];
    let broken = |e: Error| format!("the connection to the studio broke: {e}");
    loop {
        let has_room = sent - they_took + PART as u64 <= WINDOW;
        tokio::select! {
            read = local.read(&mut part), if has_room => match read {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    sent += read as u64;
                    let bytes = Message::binary(part[..read].to_vec());
                    studio.send(bytes).await.map_err(broken)?;
                }
            },
            message = studio.next() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    if local.write_all(&bytes).await.is_err() {
                        break;
                    }
                    took += bytes.len() as u64;
                    if took - said >= TAKEN_EVERY {
                        said = took;
                        let frame = serde_json::json!({ "taken": took }).to_string();
                        studio.send(Message::text(frame)).await.map_err(broken)?;
                    }
                }
                Some(Ok(Message::Text(text))) => match frame_of(&text) {
                    Frame { ended: Some(why), .. } => return ended(&why),
                    Frame { taken: Some(taken), .. } => they_took = taken.min(sent),
                    _ => {}
                },
                Some(Ok(Message::Close(_))) | None => break,
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(broken(e)),
            },
        }
    }
    // Best effort: the studio hears of a connection that is gone as well.
    let _ = studio.close(None).await;
    Ok(())
}

/// A connection to the main, once the studio has joined the two.
async fn joined(access: &RoadAccess) -> Result<Studio, String> {
    let away = |why: &dyn std::fmt::Display| format!("the studio cannot be reached: {why}");
    let url = format!(
        "{}/graphics/api/workers/{}/lending/lend",
        access.studio.replacen("http", "ws", 1),
        access.worker
    );
    let mut request = url.into_client_request().map_err(|e| away(&e))?;
    let bearer = HeaderValue::try_from(format!("Bearer {}", access.pass)).map_err(|e| away(&e))?;
    request.headers_mut().insert("Authorization", bearer);
    let mut studio = match tokio_tungstenite::connect_async(request).await {
        Ok((studio, _)) => studio,
        Err(Error::Http(answer)) => {
            let body = answer.body().as_deref().unwrap_or_default();
            return Err(refused(answer.status().as_u16(), body));
        }
        Err(e) => return Err(away(&e)),
    };
    while let Some(message) = studio.next().await {
        if let Message::Text(text) = message.map_err(|e| away(&e))? {
            match frame_of(&text) {
                Frame { joined: true, .. } => return Ok(studio),
                Frame {
                    ended: Some(why), ..
                } => return ended(&why).and(Err(why)),
                _ => {}
            }
        }
    }
    Err("the studio closed the connection".into())
}

/// Why the studio ended a connection: `left` is an end as it should be.
fn ended(why: &str) -> Result<(), String> {
    match why {
        "left" => Ok(()),
        code => Err(words_for(code).unwrap_or(code).to_string()),
    }
}

/// What the studio's refusal means to whoever sits at this computer.
fn refused(status: u16, body: &[u8]) -> String {
    #[derive(Deserialize)]
    struct Said {
        code: String,
    }
    let code = serde_json::from_slice(body).map_or(String::new(), |Said { code }| code);
    match (words_for(&code), status) {
        (Some(words), _) => words.to_string(),
        // One of before this way, which knows no such address.
        (None, 404) => "the studio does not know this way yet".to_string(),
        (None, status) => format!("the studio answered {status}"),
    }
}

fn words_for(code: &str) -> Option<&'static str> {
    Some(match code {
        "not-allowed" => "the owner of the studio has not let this computer lend yet",
        "main-away" => "the computer it lends to is away",
        "too-many" => "this computer has too many connections open",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS_OF_A_TOKEN: &str =
        "c599edf8715790934f09e0f817796d614fef7ca6fbc51d8aedc3eaf8d1e7817b";

    /// The studio makes the same words of the hash that it keeps (its `lendingPass.ts`).
    #[test]
    fn the_pass_is_made_of_the_token_and_shows_nothing_of_it() {
        let cfg = Config {
            api_base_url: "https://studio.takken.io/".into(),
            worker_id: Some("w".into()),
            auth_token: Some("a token".into()),
            ..Config::default()
        };
        let access = RoadAccess::of(&cfg).unwrap();
        assert_eq!(access.studio, "https://studio.takken.io");
        assert_eq!(access.pass, PASS_OF_A_TOKEN);
        assert!(!format!("{access:?}").contains(PASS_OF_A_TOKEN));
        let stranger = Config {
            auth_token: None,
            ..cfg
        };
        assert_eq!(RoadAccess::of(&stranger), None);
    }

    #[test]
    fn a_refusal_is_said_in_words_for_whoever_sits_there() {
        let said =
            |status, code: &str| refused(status, format!(r#"{{"code":"{code}"}}"#).as_bytes());
        assert!(said(403, "not-allowed").contains("has not let this computer lend"));
        assert!(said(503, "main-away").contains("is away"));
        assert_eq!(
            refused(404, b"nope"),
            "the studio does not know this way yet"
        );
        assert_eq!(said(500, "odd"), "the studio answered 500");
        assert_eq!(ended("left"), Ok(()));
        assert!(ended("not-allowed").unwrap_err().contains("not let"));
        assert_eq!(ended("odd"), Err("odd".into()));
    }
}
