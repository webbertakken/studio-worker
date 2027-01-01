#![allow(clippy::result_large_err)]
//! A job outlives its session (`docs/architecture/flows.md`): the socket drops while a job runs,
//! the worker reconnects, and the job's stage and outcome reach the studio on the new session.
//!
//! The studio here is one port that takes both the WebSocket and the multipart upload, as the real
//! one does.  The engine is scripted: a test says when its job enters a stage and how it ends.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{anyhow, Result};
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde_json::{json, Value};
use studio_worker::config::{self, Config};
use studio_worker::engine::{Engine, EngineCapabilities};
use studio_worker::job_progress::{self, JobStage};
use studio_worker::lending::lent_runs::LentRuns;
use studio_worker::lending::program::Said;
use studio_worker::runtime::{JobOutcome, WorkerObservers};
use studio_worker::types::{ModelSource, Task, TaskKind, TaskResult};
use studio_worker::ws::session::{spawn_ws_session, SessionSchedule};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

const TIMEOUT: Duration = studio_worker::test_support::PATIENCE;

// ---------------------------------------------------------------------------
// A scripted engine
// ---------------------------------------------------------------------------

enum Step {
    Stage(&'static str, u32),
    End(Result<TaskResult>),
}

/// The script of each running test's job, by its model: an engine is built from a plain function,
/// so it finds its script here.
static SCRIPTS: LazyLock<Mutex<HashMap<String, std::sync::mpsc::Receiver<Step>>>> =
    LazyLock::new(Mutex::default);

struct ScriptedEngine;

impl Engine for ScriptedEngine {
    fn name(&self) -> &'static str {
        "scripted"
    }

    fn capabilities(&self) -> EngineCapabilities {
        let mut capabilities = EngineCapabilities::default();
        capabilities
            .supported_models_per_kind
            .insert(TaskKind::Llm, vec!["scripted".into()]);
        capabilities
    }

    fn dispatch(&self, model: &str, _task: Task) -> Result<TaskResult> {
        let script = SCRIPTS
            .lock()
            .remove(model)
            .ok_or_else(|| anyhow!("no script for {model}"))?;
        loop {
            match script.recv_timeout(TIMEOUT)? {
                Step::Stage(name, step) => job_progress::report(JobStage {
                    name: name.into(),
                    step,
                    steps: 3,
                }),
                Step::End(result) => return result,
            }
        }
    }

    fn dispatch_with_source(
        &self,
        model: &str,
        task: Task,
        _source: &ModelSource,
    ) -> Result<TaskResult> {
        self.dispatch(model, task)
    }
}

fn scripted_engine(_cfg: &Config) -> Result<Box<dyn Engine>> {
    Ok(Box::new(ScriptedEngine))
}

fn picture() -> TaskResult {
    TaskResult::Image {
        bytes: b"RIFF".to_vec(),
        ext: "webp".into(),
    }
}

fn answer() -> TaskResult {
    TaskResult::Llm {
        json: json!({ "text": "hi" }),
    }
}

// ---------------------------------------------------------------------------
// A studio that takes many connections, and uploads
// ---------------------------------------------------------------------------

type Socket = WebSocketStream<TcpStream>;

/// A multipart upload that waits for the test's answer.
struct Upload {
    path: String,
    answer: oneshot::Sender<(u16, &'static str)>,
}

struct Studio {
    url: String,
    sockets: mpsc::UnboundedReceiver<Socket>,
    uploads: mpsc::UnboundedReceiver<Upload>,
}

fn echo_subprotocol(_req: &Request, mut resp: Response) -> Result<Response, ErrorResponse> {
    resp.headers_mut().insert(
        "sec-websocket-protocol",
        HeaderValue::from_static("studio-worker-v1"),
    );
    Ok(resp)
}

async fn read_upload(stream: &mut TcpStream) -> Result<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await?);
    }
    let head = String::from_utf8(head)?;
    let length: usize = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())?
        })
        .ok_or_else(|| anyhow!("no content-length in {head}"))?;
    stream.read_exact(&mut vec![0; length]).await?;
    Ok(head
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_string())
}

async fn serve(
    mut stream: TcpStream,
    sockets: mpsc::UnboundedSender<Socket>,
    uploads: mpsc::UnboundedSender<Upload>,
) -> Result<()> {
    let mut first = [0; 1];
    stream.peek(&mut first).await?;
    if first == *b"G" {
        let socket = tokio_tungstenite::accept_hdr_async(stream, echo_subprotocol).await?;
        let _ = sockets.send(socket);
        return Ok(());
    }
    let path = read_upload(&mut stream).await?;
    let (answer, answered) = oneshot::channel();
    let _ = uploads.send(Upload { path, answer });
    let (status, body) = answered.await?;
    let response = format!(
        "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    Ok(())
}

impl Studio {
    async fn open() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (socket_tx, sockets) = mpsc::unbounded_channel();
        let (upload_tx, uploads) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, socket_tx.clone(), upload_tx.clone()));
            }
        });
        Self {
            url,
            sockets,
            uploads,
        }
    }

    /// The worker's next connection and its hello, not yet welcomed.
    async fn hello(&mut self) -> (Socket, Value) {
        let mut socket = tokio::time::timeout(TIMEOUT, self.sockets.recv())
            .await
            .expect("the worker did not connect")
            .unwrap();
        let hello = next(&mut socket, &["hello"]).await;
        (socket, hello)
    }

    /// The worker's next connection, welcomed with `counted` as the job the studio counts its.
    async fn welcomed(&mut self, counted: Option<&str>) -> (Socket, Value) {
        let (mut socket, hello) = self.hello().await;
        welcome(&mut socket, counted).await;
        (socket, hello)
    }

    async fn upload(&mut self) -> Upload {
        tokio::time::timeout(TIMEOUT, self.uploads.recv())
            .await
            .expect("no upload came")
            .unwrap()
    }
}

async fn send(socket: &mut Socket, frame: Value) {
    socket
        .send(Message::Text(frame.to_string().into()))
        .await
        .unwrap();
}

async fn welcome(socket: &mut Socket, counted: Option<&str>) {
    let frame = json!({
        "type": "welcome", "workerId": "w-1", "serverTime": "now",
        "currentJobId": counted, "accepts": ["progress", "lentRuns"],
    });
    send(socket, frame).await;
}

/// The next frame of one of `kinds`; every other frame is skipped.
async fn next(socket: &mut Socket, kinds: &[&str]) -> Value {
    loop {
        let message = tokio::time::timeout(TIMEOUT, socket.next())
            .await
            .unwrap_or_else(|_| panic!("no {kinds:?} frame came"))
            .expect("the socket ended")
            .expect("the socket broke");
        let Message::Text(text) = message else {
            continue;
        };
        let frame: Value = serde_json::from_str(&text).unwrap();
        if kinds.iter().any(|kind| frame["type"] == *kind) {
            return frame;
        }
    }
}

const JOB_FRAMES: &[&str] = &["accept", "reject", "progress", "completeJson", "fail"];

/// The types of the job frames that come before `count` more heartbeats do.
async fn job_frames_over_heartbeats(socket: &mut Socket, count: usize) -> Vec<Value> {
    let mut kinds = JOB_FRAMES.to_vec();
    kinds.push("heartbeat");
    let mut seen = Vec::new();
    let mut heartbeats = 0;
    while heartbeats < count {
        let frame = next(socket, &kinds).await;
        if frame["type"] == "heartbeat" {
            heartbeats += 1;
        } else {
            seen.push(frame);
        }
    }
    seen
}

// ---------------------------------------------------------------------------
// A worker on it
// ---------------------------------------------------------------------------

struct Worker {
    stop: Arc<AtomicBool>,
    observers: WorkerObservers,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Worker {
    fn start(studio: &Studio, schedule: SessionSchedule) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let observers = WorkerObservers::default();
        let cfg = config::shared(Config {
            api_base_url: studio.url.clone(),
            worker_id: Some("w-1".into()),
            auth_token: Some("tok".into()),
            ..Config::default()
        });
        tokio::spawn(spawn_ws_session(
            cfg,
            stop.clone(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
            observers.clone(),
            schedule,
        ));
        Self { stop, observers }
    }

    /// How the last job ended, once it has.
    async fn outcome(&self) -> JobOutcome {
        for _ in 0..2_000 {
            if let Some(job) = self.observers.recent_jobs.lock().back() {
                return job.outcome.clone();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the job never ended");
    }
}

fn schedule() -> SessionSchedule {
    SessionSchedule {
        build_engine: scripted_engine,
        ..SessionSchedule::fast_for_tests()
    }
}

/// A script for the job `job` offers, driven by the answered sender.
fn script(job: &str) -> std::sync::mpsc::Sender<Step> {
    let (tx, rx) = std::sync::mpsc::channel();
    SCRIPTS.lock().insert(job.to_string(), rx);
    tx
}

/// Offer `job` on `socket` and wait until the worker takes it.
async fn offer(socket: &mut Socket, job: &str) {
    let claim = json!({
        "jobId": job, "gameId": "g", "assetName": "g/a", "model": job, "vramGbEstimate": 0.0,
        "task": { "kind": "llm", "messages": [], "maxTokens": 4, "temperature": 0.5 },
        "modelSource": {
            "engine": "synthetic", "files": [],
            "cliDefaults": { "cfgScale": 1.0, "steps": 8, "width": 64, "height": 64 },
        },
    });
    send(socket, json!({ "type": "offer", "claim": claim })).await;
    assert_eq!(next(socket, JOB_FRAMES).await["type"], "accept");
}

/// A worker whose job `job` runs on a first session.
async fn running(
    job: &str,
    schedule: SessionSchedule,
) -> (Studio, Worker, Socket, std::sync::mpsc::Sender<Step>) {
    let steps = script(job);
    let mut studio = Studio::open().await;
    let worker = Worker::start(&studio, schedule);
    let (mut socket, hello) = studio.welcomed(None).await;
    assert!(hello.get("currentJobId").is_none(), "{hello}");
    offer(&mut socket, job).await;
    (studio, worker, socket, steps)
}

#[tokio::test]
async fn a_running_job_is_named_and_its_stages_and_failure_go_on_the_new_session() {
    let (mut studio, worker, mut first, steps) = running("stages", schedule()).await;
    steps.send(Step::Stage("refine", 2)).unwrap();
    assert_eq!(next(&mut first, JOB_FRAMES).await["stage"], "refine");
    drop(first);

    let (mut second, hello) = studio.welcomed(Some("stages")).await;
    assert_eq!(hello["currentJobId"], "stages");
    // The stage it is in, told again: the frame before may have died with the socket.
    assert_eq!(
        next(&mut second, JOB_FRAMES).await,
        json!({ "type": "progress", "jobId": "stages", "stage": "refine", "step": 2, "steps": 3 })
    );
    steps.send(Step::Stage("texture", 3)).unwrap();
    assert_eq!(next(&mut second, JOB_FRAMES).await["stage"], "texture");
    steps.send(Step::End(Err(anyhow!("boom")))).unwrap();
    assert_eq!(
        next(&mut second, JOB_FRAMES).await,
        json!({ "type": "fail", "jobId": "stages", "error": "boom", "retryable": true })
    );
    assert_eq!(
        worker.outcome().await,
        JobOutcome::Failed {
            reason: "boom".into()
        }
    );

    // Acknowledged: a later hello names nothing.
    send(&mut second, json!({ "type": "failAck", "jobId": "stages" })).await;
    assert!(job_frames_over_heartbeats(&mut second, 3).await.is_empty());
    drop(second);
    let (_, hello) = studio.hello().await;
    assert!(hello.get("currentJobId").is_none(), "{hello}");
}

#[tokio::test]
async fn a_result_reached_while_the_studio_is_away_waits_for_it() {
    let (mut studio, worker, first, steps) = running("away", schedule()).await;
    drop(first);
    let (mut second, hello) = studio.hello().await;
    assert_eq!(hello["currentJobId"], "away");
    steps.send(Step::End(Ok(answer()))).unwrap();

    welcome(&mut second, Some("away")).await;

    let frame = next(&mut second, JOB_FRAMES).await;
    assert_eq!(frame["type"], "completeJson");
    assert_eq!(frame["result"], json!({ "text": "hi" }));
    assert_eq!(worker.outcome().await, JobOutcome::Completed);
}

#[tokio::test]
async fn an_outcome_nobody_acknowledged_is_sent_again() {
    let (mut studio, worker, mut first, steps) = running("unheard", schedule()).await;
    steps.send(Step::End(Ok(answer()))).unwrap();
    assert_eq!(next(&mut first, JOB_FRAMES).await["type"], "completeJson");
    assert_eq!(worker.outcome().await, JobOutcome::Completed);
    drop(first);

    let (mut second, hello) = studio.welcomed(Some("unheard")).await;
    assert_eq!(hello["currentJobId"], "unheard");
    assert_eq!(next(&mut second, JOB_FRAMES).await["type"], "completeJson");
    // Once per session: a second frame for an ended job would end the session.
    assert!(job_frames_over_heartbeats(&mut second, 5).await.is_empty());
}

#[tokio::test]
async fn an_upload_refused_as_the_session_dropped_is_tried_again_on_the_next() {
    let (mut studio, worker, first, steps) = running("upload", schedule()).await;
    steps.send(Step::End(Ok(picture()))).unwrap();
    let refused = studio.upload().await;
    assert!(
        refused.path.ends_with("/workers/w-1/jobs/upload/complete"),
        "{}",
        refused.path
    );
    drop(first);
    let (mut second, hello) = studio.hello().await;
    assert_eq!(hello["currentJobId"], "upload");
    let _ = refused
        .answer
        .send((409, r#"{"error":"job not claimed by this worker"}"#));
    welcome(&mut second, Some("upload")).await;

    let _ = studio.upload().await.answer.send((200, "{}"));

    assert_eq!(worker.outcome().await, JobOutcome::Completed);
    assert!(job_frames_over_heartbeats(&mut second, 3).await.is_empty());
}

#[tokio::test]
async fn an_upload_refused_on_a_live_session_fails_the_job() {
    let (mut studio, worker, mut socket, steps) = running("refused", schedule()).await;
    steps.send(Step::End(Ok(picture()))).unwrap();
    let _ = studio.upload().await.answer.send((409, "not yours"));

    let frame = next(&mut socket, JOB_FRAMES).await;
    assert_eq!(frame["type"], "fail");
    assert!(matches!(
        worker.outcome().await,
        JobOutcome::Failed { reason } if reason.contains("409")
    ));
}

#[tokio::test]
async fn a_studio_that_does_not_count_the_job_is_told_nothing_of_it() {
    let (mut studio, worker, first, steps) = running("gone", schedule()).await;
    drop(first);
    let (mut second, hello) = studio.welcomed(None).await;
    assert_eq!(hello["currentJobId"], "gone");

    steps.send(Step::Stage("texture", 3)).unwrap();
    steps.send(Step::End(Err(anyhow!("boom")))).unwrap();
    assert!(matches!(worker.outcome().await, JobOutcome::Failed { .. }));
    assert!(job_frames_over_heartbeats(&mut second, 5).await.is_empty());

    // The worker is free again on the same session.
    let _next = script("after-gone");
    offer(&mut second, "after-gone").await;
}

#[tokio::test]
async fn an_upload_is_tried_even_when_the_studio_does_not_name_the_job() {
    let (mut studio, worker, first, steps) = running("older", schedule()).await;
    drop(first);
    let (_second, _) = studio.welcomed(None).await;

    steps.send(Step::End(Ok(picture()))).unwrap();
    let _ = studio.upload().await.answer.send((200, "{}"));

    assert_eq!(worker.outcome().await, JobOutcome::Completed);
}

#[tokio::test]
async fn a_studio_that_stays_away_fails_the_job_and_frees_the_worker() {
    let away = SessionSchedule {
        studio_return_wait: Duration::from_millis(50),
        ..schedule()
    };
    let (mut studio, worker, first, steps) = running("stays-away", away).await;
    drop(first);
    let (_second, _) = studio.hello().await;

    steps.send(Step::End(Ok(picture()))).unwrap();

    assert!(matches!(
        worker.outcome().await,
        JobOutcome::Failed { reason } if reason.contains("did not come back")
    ));
}

// ---------------------------------------------------------------------------
// What it lends
// ---------------------------------------------------------------------------

fn said(line: Value) -> Said {
    serde_json::from_value(line).unwrap()
}

#[tokio::test]
async fn a_studio_hears_of_each_lent_run_and_again_after_a_reconnect() {
    let mut studio = Studio::open().await;
    let worker = Worker::start(&studio, schedule());
    let (mut first, _) = studio.welcomed(None).await;
    assert_eq!(next(&mut first, &["lentRuns"]).await["runs"], json!([]));

    let mut runs = LentRuns::new(&worker.observers, "Desk");
    runs.hear(&said(json!({
        "state": "running", "jobs": 1,
        "started": { "job": "r1", "name": "vitest", "repository": "repo" },
    })));
    let told = next(&mut first, &["lentRuns"]).await;
    assert_eq!(told["runs"][0]["id"], "r1");
    assert_eq!(told["runs"][0]["lentTo"], "Desk");
    assert!(told["runs"][0].get("endedAt").is_none(), "{told}");
    drop(first);

    let (mut second, _) = studio.welcomed(None).await;
    assert_eq!(
        next(&mut second, &["lentRuns"]).await["runs"][0]["id"],
        "r1"
    );
    runs.hear(&said(json!({
        "state": "ready", "jobs": 0, "ended": { "job": "r1", "exitCode": 0 },
    })));
    let told = next(&mut second, &["lentRuns"]).await;
    assert_eq!(told["runs"][0]["exitCode"], 0);
    assert!(told["runs"][0]["endedAt"].is_string(), "{told}");
}

#[tokio::test]
async fn a_studio_that_does_not_take_lent_runs_is_told_nothing_of_them() {
    let mut studio = Studio::open().await;
    let worker = Worker::start(&studio, schedule());
    let (mut socket, _) = studio.hello().await;
    send(
        &mut socket,
        json!({ "type": "welcome", "workerId": "w-1", "serverTime": "now", "accepts": ["progress"] }),
    )
    .await;
    let mut runs = LentRuns::new(&worker.observers, "Desk");
    runs.hear(&said(json!({
        "state": "running", "jobs": 1,
        "started": { "job": "r1", "name": "vitest", "repository": "repo" },
    })));
    for _ in 0..10 {
        let frame = next(&mut socket, &["heartbeat", "lentRuns"]).await;
        assert_eq!(frame["type"], "heartbeat");
    }
}
