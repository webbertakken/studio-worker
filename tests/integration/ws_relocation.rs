#![allow(clippy::result_large_err)]
//! A studio move by software update alone (docs/runtime/relocation.md), against two fake
//! studios on loopback: each serves the worker probe over HTTP and the worker socket on one port.
//!
//! - the old studio announces the new one, which knows the worker: it moves, is welcomed there,
//!   and the move is saved and confirmed;
//! - the new studio does not know the worker yet: it stays;
//! - the new studio knows the worker but refuses its socket: it goes back to the old studio, never
//!   ends the daemon, and does not probe the new one again at once.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde_json::json;
use studio_worker::config::{self, Config, SharedConfig};
use studio_worker::runtime::WorkerObservers;
use studio_worker::types::LogEntry;
use studio_worker::ws::session::{spawn_ws_session, SessionSchedule};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

const WAIT: Duration = Duration::from_secs(10);

/// How a fake studio answers.
#[derive(Clone)]
struct Behaviour {
    /// The URL its welcome announces.
    canonical: Option<String>,
    /// The probe's HTTP status (200 names the worker).
    probe_status: u16,
    /// Whether it welcomes the worker's socket or refuses it as unknown.
    welcomes: bool,
}

#[derive(Default)]
struct Counts {
    probes: AtomicUsize,
    sockets: AtomicUsize,
}

fn echo_subprotocol(_req: &Request, mut resp: Response) -> Result<Response, ErrorResponse> {
    resp.headers_mut().insert(
        "sec-websocket-protocol",
        HeaderValue::from_static("studio-worker-v1"),
    );
    Ok(resp)
}

async fn answer_probe(mut stream: TcpStream, status: u16) {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).await.unwrap_or(0) == 0 {
            return;
        }
        head.push(byte[0]);
    }
    let body = if status == 200 {
        json!({ "workerId": "w-test" }).to_string()
    } else {
        json!({ "error": "worker not found" }).to_string()
    };
    let response = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
}

async fn answer_socket(stream: TcpStream, behaviour: Behaviour) {
    let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(stream, echo_subprotocol).await else {
        return;
    };
    let _hello = ws.next().await;
    let frame = if behaviour.welcomes {
        let mut welcome = json!({ "type": "welcome", "workerId": "w-test", "serverTime": "now" });
        if let Some(url) = behaviour.canonical {
            welcome["canonicalUrl"] = json!(url);
        }
        welcome
    } else {
        json!({ "type": "error", "code": "auth_failed", "message": "worker not registered" })
    };
    let _ = ws.send(Message::Text(frame.to_string().into())).await;
    if !behaviour.welcomes {
        let _ = ws.close(None).await;
        return;
    }
    while let Some(Ok(_)) = ws.next().await {}
}

/// A fake studio: answers every connection by its first request line.
async fn fake_studio(behaviour: Arc<Mutex<Behaviour>>) -> (SocketAddr, Arc<Counts>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let counts = Arc::new(Counts::default());
    let served = counts.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mut first = [0u8; 256];
            let read = stream.peek(&mut first).await.unwrap_or(0);
            let line = String::from_utf8_lossy(&first[..read]).to_string();
            let now = behaviour.lock().clone();
            if line.contains("/probe ") {
                served.probes.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(answer_probe(stream, now.probe_status));
            } else {
                served.sockets.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(answer_socket(stream, now));
            }
        }
    });
    (addr, counts)
}

struct Running {
    cfg: SharedConfig,
    stop: Arc<AtomicBool>,
    config_path: std::path::PathBuf,
    session: tokio::task::JoinHandle<anyhow::Result<studio_worker::ws::session::StudioExit>>,
    dir: tempfile::TempDir,
}

fn start_worker(at: SocketAddr) -> Running {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    let cfg = config::shared(Config {
        api_base_url: format!("http://{at}/"),
        worker_id: Some("w-test".into()),
        auth_token: Some("tok-test".into()),
        auto_update_enabled: false,
        ws_reconnect_attempts: Some(5),
        ..Config::default()
    });
    let observers = WorkerObservers::default();
    *observers.config_path.lock() = Some(config_path.clone());
    let stop = Arc::new(AtomicBool::new(false));
    let session = tokio::spawn(spawn_ws_session(
        cfg.clone(),
        stop.clone(),
        Arc::new(Mutex::new(Vec::<LogEntry>::new())),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        observers,
        SessionSchedule::fast_for_tests(),
    ));
    Running {
        cfg,
        stop,
        config_path,
        session,
        dir,
    }
}

async fn until(what: &str, check: impl Fn() -> bool) {
    tokio::time::timeout(WAIT, async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
}

/// Stop the worker; answers its config and keeps its folder (the saved config) alive.
async fn stop(running: Running) -> (Config, tempfile::TempDir) {
    let Running {
        cfg,
        stop,
        session,
        dir,
        ..
    } = running;
    stop.store(true, Ordering::SeqCst);
    let exit = tokio::time::timeout(WAIT, session)
        .await
        .expect("the session stops")
        .expect("the session task ends");
    assert!(exit.is_ok(), "the daemon never ends over a move: {exit:?}");
    let snapshot = cfg.lock().clone();
    (snapshot, dir)
}

fn behaviour(
    canonical: Option<String>,
    probe_status: u16,
    welcomes: bool,
) -> Arc<Mutex<Behaviour>> {
    Arc::new(Mutex::new(Behaviour {
        canonical,
        probe_status,
        welcomes,
    }))
}

#[tokio::test(flavor = "multi_thread")]
async fn moves_to_the_announced_studio_that_knows_it_and_confirms_there() {
    let (new_addr, new) = fake_studio(behaviour(None, 200, true)).await;
    let new_url = format!("http://{new_addr}");
    let (old_addr, old) = fake_studio(behaviour(Some(new_url.clone()), 200, true)).await;
    let running = start_worker(old_addr);
    let cfg = running.cfg.clone();

    until("welcomed at the new studio", || {
        new.sockets.load(Ordering::SeqCst) >= 1 && cfg.lock().relocated_from.is_none()
    })
    .await;
    let path = running.config_path.clone();
    let (after, _kept) = stop(running).await;

    assert_eq!(after.api_base_url, format!("{new_url}/"));
    assert_eq!(after.relocated_from, None);
    assert_eq!(old.sockets.load(Ordering::SeqCst), 1);
    let (saved, _) = config::load(Some(&path.to_string_lossy())).unwrap();
    assert_eq!(saved.api_base_url, format!("{new_url}/"));
    assert_eq!(saved.relocated_from, None, "the confirmed move is saved");
    assert_eq!(saved.auth_token.as_deref(), Some("tok-test"), "no re-login");
}

#[tokio::test(flavor = "multi_thread")]
async fn stays_when_the_announced_studio_does_not_know_it() {
    let (new_addr, new) = fake_studio(behaviour(None, 404, true)).await;
    let (old_addr, old) =
        fake_studio(behaviour(Some(format!("http://{new_addr}")), 200, true)).await;
    let running = start_worker(old_addr);

    until("probed", || new.probes.load(Ordering::SeqCst) >= 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (after, _kept) = stop(running).await;

    assert_eq!(after.api_base_url, format!("http://{old_addr}/"));
    assert_eq!(after.relocated_from, None);
    assert_eq!(new.sockets.load(Ordering::SeqCst), 0);
    assert_eq!(
        old.sockets.load(Ordering::SeqCst),
        1,
        "the session stays up"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn goes_back_when_the_new_studio_refuses_its_socket_and_waits_before_trying_again() {
    let (new_addr, new) = fake_studio(behaviour(None, 200, false)).await;
    let (old_addr, old) =
        fake_studio(behaviour(Some(format!("http://{new_addr}")), 200, true)).await;
    let running = start_worker(old_addr);

    until("back at the old studio", || {
        old.sockets.load(Ordering::SeqCst) >= 2
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let path = running.config_path.clone();
    let (after, _kept) = stop(running).await;

    assert_eq!(
        new.sockets.load(Ordering::SeqCst),
        1,
        "it tried the new studio once"
    );
    assert_eq!(
        new.probes.load(Ordering::SeqCst),
        1,
        "no second probe during the cooldown"
    );
    assert_eq!(after.api_base_url, format!("http://{old_addr}/"));
    assert_eq!(after.relocated_from, None);
    let (saved, _) = config::load(Some(&path.to_string_lossy())).unwrap();
    assert_eq!(saved.api_base_url, format!("http://{old_addr}/"));
    assert_eq!(
        saved.worker_id.as_deref(),
        Some("w-test"),
        "credentials kept"
    );
}
