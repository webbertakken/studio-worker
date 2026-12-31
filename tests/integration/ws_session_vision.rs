#![allow(clippy::result_large_err)]
//! A studio `llm` offer carrying `images` (the Glimpse pre-screen's shape), end to end through
//! the real WS session, GPU-free:
//!
//! 1. a model whose source carries a vision projector reads the pictures, fetched from the
//!    studio's own job-input URLs, and the answer comes back on `completeJson`;
//! 2. a model without a projector refuses the task with a permanent `fail`, so no answer is ever
//!    given about pictures the model did not see;
//! 3. an input outside the address rules (`docs/runtime/job-inputs.md`) fails the job without a
//!    request to it, and the studio learns only that it could not be fetched.
//!
//! The fake studio serves its WebSocket and its job inputs on one port, as the real one does.
//! The synthetic engine stands in for the vision model: it reads every picture and says what it
//! saw.
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde_json::json;
use studio_worker::config::{self, Config};
use studio_worker::runtime::WorkerObservers;
use studio_worker::types::LogEntry;
use studio_worker::ws::session::{spawn_ws_session, SessionSchedule};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const TIMEOUT: Duration = studio_worker::test_support::PATIENCE;
const WEBP: &[u8] = include_bytes!("../fixtures/lossy-vp8.webp");

fn echo_subprotocol(_req: &Request, mut resp: Response) -> Result<Response, ErrorResponse> {
    resp.headers_mut().insert(
        "sec-websocket-protocol",
        HeaderValue::from_static("studio-worker-v1"),
    );
    Ok(resp)
}

fn source(with_projector: bool) -> serde_json::Value {
    let mut files = vec![json!({
        "role": "model",
        "url": "https://models.invalid/m.gguf",
        "filename": "m.gguf"
    })];
    if with_projector {
        files.push(json!({
            "role": "text-encoder-vision",
            "url": "https://models.invalid/m-mmproj.gguf",
            "filename": "m-mmproj.gguf"
        }));
    }
    json!({
        "engine": "synthetic",
        "files": files,
        "cliDefaults": { "cfgScale": 1.0, "steps": 8, "width": 1024, "height": 1024 }
    })
}

fn screening_offer(job_id: &str, images: Vec<String>, with_projector: bool) -> Message {
    let frame = json!({
        "type": "offer",
        "claim": {
            "jobId": job_id,
            "gameId": "glimpse",
            "assetName": "glimpse/screen",
            "model": "vision-model",
            "vramGbEstimate": 1.0,
            "task": {
                "kind": "llm",
                "messages": [{"role": "user", "content": "Image 1 is the full picture."}],
                "jsonSchema": {"type": "object"},
                "images": images
            },
            "modelSource": source(with_projector)
        }
    });
    Message::Text(frame.to_string().into())
}

async fn collect_frames(
    ws: &mut WebSocketStream<TcpStream>,
    expected: &[&str],
) -> Result<HashMap<String, serde_json::Value>> {
    let mut bucket: HashMap<String, serde_json::Value> = HashMap::new();
    while bucket.len() < expected.len() {
        let item = tokio::time::timeout(TIMEOUT, ws.next())
            .await?
            .ok_or_else(|| anyhow::anyhow!("stream ended early"))??;
        if let Message::Text(t) = item {
            let frame: serde_json::Value = serde_json::from_str(&t)?;
            if let Some(kind) = frame["type"].as_str() {
                if expected.contains(&kind) {
                    bucket.insert(kind.to_string(), frame);
                }
            }
        }
    }
    Ok(bucket)
}

/// One answer of the fake studio's HTTP side: a status line and headers, then a body.
type Answer = (String, Vec<u8>);

fn picture() -> Answer {
    ("200 OK\r\ncontent-type: image/webp".into(), WEBP.to_vec())
}

fn redirect_to(location: &str) -> Answer {
    (format!("302 Found\r\nlocation: {location}"), Vec::new())
}

/// The request head, left in the socket for whoever serves the connection.
async fn peek_head(stream: &TcpStream) -> String {
    let mut buffer = vec![0u8; 8192];
    loop {
        let read = stream.peek(&mut buffer).await.unwrap_or(0);
        let head = String::from_utf8_lossy(&buffer[..read]).into_owned();
        if read == 0 || head.contains("\r\n\r\n") {
            return head;
        }
        tokio::task::yield_now().await;
    }
}

async fn answer_http(mut stream: TcpStream, head: &str, answers: &HashMap<String, Answer>) {
    let path = head.split(' ').nth(1).unwrap_or_default();
    let (status, body) = answers
        .get(path)
        .cloned()
        .unwrap_or_else(|| ("404 Not Found".into(), Vec::new()));
    let mut request = vec![0u8; head.len()];
    let _ = stream.read_exact(&mut request).await;
    let head = format!(
        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&body).await;
}

/// Serve the studio on `listener` until dropped: job inputs over HTTP, and the worker's socket,
/// handed out once it is upgraded.
fn serve_studio(
    listener: TcpListener,
    answers: HashMap<String, Answer>,
) -> mpsc::UnboundedReceiver<WebSocketStream<TcpStream>> {
    let (sockets, workers) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let head = peek_head(&stream).await;
            if head.to_ascii_lowercase().contains("upgrade: websocket") {
                let ws = tokio_tungstenite::accept_hdr_async(stream, echo_subprotocol).await;
                if ws.is_ok_and(|ws| sockets.send(ws).is_err()) {
                    return;
                }
            } else {
                answer_http(stream, &head, &answers).await;
            }
        }
    });
    workers
}

/// Run one worker against a fake studio at `listener`, offer it `jobs` in turn, and return the frame
/// that ended each.
async fn run_jobs(
    listener: TcpListener,
    answers: HashMap<String, Answer>,
    jobs: Vec<(Message, &'static str)>,
) -> Vec<serde_json::Value> {
    let addr = listener.local_addr().unwrap();
    let mut workers = serve_studio(listener, answers);
    let cfg = Config {
        api_base_url: format!("http://{addr}"),
        worker_id: Some("w-test".into()),
        auth_token: Some("tok-test".into()),
        ws_reconnect_attempts: Some(1),
        ..Config::default()
    };
    let stop = Arc::new(AtomicBool::new(false));
    let session = tokio::spawn({
        let stop = stop.clone();
        async move {
            spawn_ws_session(
                config::shared(cfg),
                stop,
                Arc::new(Mutex::new(Vec::<LogEntry>::new())),
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicBool::new(false)),
                WorkerObservers::default(),
                SessionSchedule::fast_for_tests(),
            )
            .await
        }
    });
    let script = async {
        let mut ws = workers.recv().await.expect("the worker connects");
        let _hello = ws.next().await.expect("a hello").unwrap();
        ws.send(Message::Text(
            json!({"type":"welcome","workerId":"w-test","serverTime":"now"})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        let mut ends = Vec::new();
        for (offer, end) in jobs {
            ws.send(offer).await.unwrap();
            let mut frames = collect_frames(&mut ws, &["accept", end]).await.unwrap();
            ends.push(frames.remove(end).unwrap());
        }
        ws.close(None).await.unwrap();
        ends
    };
    let ends = tokio::time::timeout(TIMEOUT, script)
        .await
        .expect("the studio's script timed out");
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = tokio::time::timeout(TIMEOUT, session)
        .await
        .expect("session loop timed out");
    ends
}

async fn studio_listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    (listener, origin)
}

/// Another server on this machine, holding a picture no job may read: it fails its test when it
/// hears any request.
async fn neighbour() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(WEBP))
        .expect(0)
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn a_screening_offer_is_read_by_a_vision_model_and_refused_by_any_other() {
    let (listener, origin) = studio_listener().await;
    let paths: Vec<String> = (0..2)
        .map(|i| format!("/glimpse/api/job-input/p-1/job-vl/{i}"))
        .collect();
    let images: Vec<String> = paths.iter().map(|p| format!("{origin}{p}")).collect();
    let answers = paths.into_iter().map(|p| (p, picture())).collect();

    let ends = run_jobs(
        listener,
        answers,
        vec![
            (
                screening_offer("job-vl", images.clone(), true),
                "completeJson",
            ),
            (screening_offer("job-text", images, false), "fail"),
        ],
    )
    .await;

    let answer = ends[0]["result"]["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or_default();
    assert!(answer.contains("(read 2 images: "), "{answer}");
    assert_eq!(ends[1]["jobId"], "job-text");
    assert_eq!(ends[1]["retryable"], false, "{}", ends[1]);
    assert!(
        ends[1]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("reads no images"),
        "{}",
        ends[1]
    );
}

#[tokio::test]
async fn an_input_on_this_machine_that_is_not_the_studios_is_never_requested() {
    let neighbour = neighbour().await;
    let (listener, _) = studio_listener().await;
    let input = format!("{}/marker.webp", neighbour.uri());

    let ends = run_jobs(
        listener,
        HashMap::new(),
        vec![(screening_offer("job-1", vec![input], true), "fail")],
    )
    .await;

    assert_eq!(ends[0]["retryable"], false, "{}", ends[0]);
    let error = ends[0]["error"].as_str().unwrap();
    assert!(error.contains("input image 1 of 1"), "{error}");
    assert!(!error.contains("127.0.0.1"), "{error}");
}

#[tokio::test]
async fn a_studio_input_that_redirects_to_this_machine_is_not_followed() {
    let neighbour = neighbour().await;
    let (listener, origin) = studio_listener().await;
    let answers = HashMap::from([(
        "/input".to_string(),
        redirect_to(&format!("{}/marker.webp", neighbour.uri())),
    )]);

    let ends = run_jobs(
        listener,
        answers,
        vec![(
            screening_offer("job-1", vec![format!("{origin}/input")], true),
            "fail",
        )],
    )
    .await;

    assert_eq!(
        ends[0]["error"], "input image 1 of 1 could not be fetched",
        "{}",
        ends[0]
    );
}

#[tokio::test]
async fn the_studio_is_not_told_what_an_input_address_answered() {
    let (listener, origin) = studio_listener().await;

    let ends = run_jobs(
        listener,
        HashMap::new(),
        vec![(
            screening_offer("job-1", vec![format!("{origin}/gone")], true),
            "fail",
        )],
    )
    .await;

    assert_eq!(
        ends[0]["error"], "input image 1 of 1 could not be fetched",
        "{}",
        ends[0]
    );
    assert_eq!(ends[0]["retryable"], true, "{}", ends[0]);
}
