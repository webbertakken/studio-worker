//! The gpu slot: studio-worker's place in Spinner's `gpu` pool, so an agent's model run and a studio
//! job never load the GPU at the same time.  See `docs/runtime/gpu-slot.md`.
//!
//! A pool is a folder of ticket files (`~/.spinner/slots/gpu/`); the live tickets in name order are
//! the line, and the first `slots` of them hold the pool.  A studio offer takes a slot only when one
//! is free at once ([`GpuPool::offer`]); a local request waits in line ([`GpuPool::wait`]).  Either
//! way the job holds a [`GpuTicket`] whose `Drop` gives it back.  [`GpuPool::held_by_others`] tells
//! the studio beforehand that an offer would be turned away.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const TRACE_TARGET: &str = "studio_worker::gpu_slot";

/// The pool this worker takes part in.
pub const POOL: &str = "gpu";
/// What took the ticket, as Spinner's readers see it; gaming mode never freezes this holder.
pub const HOLDER: &str = "studio-worker";
/// The environment mark a process inside a held gpu slot carries (Spinner's `slotEnvName`).
#[cfg(target_os = "linux")]
const MARK: &str = "SPINNER_SLOT_GPU";
/// A pause after writing a ticket, so a ticket written alongside it is on disk when the pool is read
/// (Spinner's `SETTLE_MS`).
const SETTLE: Duration = Duration::from_millis(50);
/// How often a waiting local request reads the line again (Spinner's `POLL_MS`).
const POLL: Duration = Duration::from_secs(1);
/// How often a waiting local request says so in the worker log (Spinner's `SAY_EVERY_MS`).
const SAY_EVERY: Duration = Duration::from_secs(30);

/// Spinner's `gpu` pool on this machine, or none when Spinner is not installed.  Cheap to clone.
#[derive(Clone, Debug, Default)]
pub struct GpuPool {
    /// `~/.spinner`; `None` is no Spinner, so every job runs as before.
    spinner_home: Option<Arc<PathBuf>>,
}

/// What a studio offer gets from the pool.
#[derive(Debug)]
pub enum OfferSlot {
    /// A free slot: the job holds it until the ticket drops.
    Taken(GpuTicket),
    /// Every slot is held; the labels of the jobs holding them.
    Full(Vec<String>),
    /// No pool to ask (no Spinner), or the ticket could not be written: the job runs without one.
    Ungated,
}

/// A ticket in the gpu pool.  Dropping it removes the ticket, and logs `end` once it held a slot.
#[derive(Debug)]
pub struct GpuTicket {
    path: PathBuf,
    log: PathBuf,
    body: Box<TicketBody>,
}

/// A ticket file's body, in Spinner's format (`TicketBody` in its slots core).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct TicketBody {
    pid: u32,
    /// The PID namespace `pid` means something in; empty from an older taker.
    #[serde(default)]
    pid_namespace: String,
    #[serde(default)]
    pool: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    holder: String,
    #[serde(default)]
    command: String,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    taken_at_ms: u64,
    #[serde(default)]
    taker_start: String,
    #[serde(default)]
    attached: bool,
    #[serde(default)]
    held_since_ms: Option<u64>,
}

/// One live ticket in the line.
struct Entry {
    name: String,
    held: bool,
    label: String,
    /// The ticket of a job this daemon runs.
    ours: bool,
}

/// Who holds the pool's slots and who waits, in ticket order (Spinner's `lineOf`): a ticket that
/// has started holds whatever the slot count says now; the rest fill the free slots in order.
fn line_of(entries: &[Entry], slots: usize) -> (Vec<&Entry>, Vec<&Entry>) {
    let held = entries.iter().filter(|e| e.held).count();
    let mut free = slots.saturating_sub(held);
    let mut holders = Vec::new();
    let mut waiting = Vec::new();
    for entry in entries {
        if entry.held {
            holders.push(entry);
        } else if free > 0 {
            holders.push(entry);
            free -= 1;
        } else {
            waiting.push(entry);
        }
    }
    (holders, waiting)
}

/// A ticket's name: 15-digit milliseconds, the taker's pid and a random suffix, so names sort in the
/// order they were taken.
fn ticket_name(now_ms: u64, pid: u32, random: &str) -> String {
    format!("{now_ms:015}-{pid}-{random}.json")
}

/// The pid a ticket's name carries; `None` when the name is not a ticket's.
fn pid_of_ticket(name: &str) -> Option<u32> {
    let stem = name.strip_suffix(".json")?;
    let mut parts = stem.splitn(3, '-');
    let ms = parts.next()?;
    let pid = parts.next()?;
    let random = parts.next()?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if ms.len() != 15 || !digits(ms) || !digits(pid) || random.is_empty() || random.contains('.') {
        return None;
    }
    pid.parse().ok()
}

/// The pool's slots: `pools.gpu.slots` in `slots.json` when it is a whole number of at least 1,
/// otherwise `gpus` (at least one).
fn slots_from(config: Option<&str>, gpus: usize) -> usize {
    let configured = config
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .and_then(|value| value["pools"][POOL]["slots"].as_u64())
        .filter(|slots| *slots >= 1);
    match configured {
        Some(slots) => slots as usize,
        None => gpus.max(1),
    }
}

/// Whether Spinner's gaming mode is on: only an explicit `"enabled": false` in the local-LLM switch.
fn gaming_mode_from(text: Option<&str>) -> bool {
    text.and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .is_some_and(|value| value.get("enabled") == Some(&serde_json::Value::Bool(false)))
}

/// What the pool gives out now.
struct Capacity {
    /// Spinner's gaming mode is on, which leaves no slot.
    gaming: bool,
    slots: usize,
}

fn capacity_of(home: &Path) -> Capacity {
    let read = |name: &str| fs::read_to_string(home.join(name)).ok();
    let gaming = gaming_mode_from(read("local-llm-enabled.json").as_deref());
    let slots = if gaming {
        0
    } else {
        slots_from(read("slots.json").as_deref(), gpu_count())
    };
    Capacity { gaming, slots }
}

/// Whether the process a ticket names is still that process (Spinner's `isTaker`): `now` is the
/// pid's start time now, `None` when it does not run, empty where it cannot be read.
fn is_taker(taker_start: &str, now: Option<&str>) -> bool {
    match now {
        None => false,
        Some(start) => taker_start.is_empty() || start.is_empty() || start == taker_start,
    }
}

/// The machine's processes, as far as this OS lets the worker read them.
trait ProcessTable {
    /// The pid's start time token; `None` when it does not run, empty where it cannot be read.
    fn start_of(&self, pid: u32) -> Option<String>;
    /// Whether any process carries `SPINNER_SLOT_GPU=<ticket>`; `None` where this cannot be read.
    fn marked(&self, ticket: &str) -> Option<bool>;
    /// The PID namespace this worker runs in; empty where there is none or it cannot be read.
    fn namespace(&self) -> String;
    /// The pid this worker knows a process by that another namespace numbered `pid`; `None` when
    /// none runs.  Only the host sees the processes of every namespace.
    fn pid_in(&self, namespace: &str, pid: u32) -> Option<u32>;
}

/// Linux: `/proc`, as Spinner reads it.
#[cfg(target_os = "linux")]
struct Proc;

#[cfg(target_os = "linux")]
impl ProcessTable for Proc {
    fn start_of(&self, pid: u32) -> Option<String> {
        match fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(line) => Some(start_from_stat(&line)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => Some(String::new()),
        }
    }

    fn marked(&self, ticket: &str) -> Option<bool> {
        let wanted = format!("{MARK}={ticket}");
        let entries = fs::read_dir("/proc").ok()?;
        Some(entries.flatten().any(|entry| {
            let name = entry.file_name();
            let is_pid = name
                .to_str()
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
            is_pid
                && fs::read(entry.path().join("environ")).is_ok_and(|environ| {
                    environ
                        .split(|b| *b == 0)
                        .any(|var| var == wanted.as_bytes())
                })
        }))
    }

    fn namespace(&self) -> String {
        fs::read_link("/proc/self/ns/pid")
            .ok()
            .and_then(|link| namespace_from_link(&link))
            .unwrap_or_default()
    }

    fn pid_in(&self, namespace: &str, pid: u32) -> Option<u32> {
        fs::read_dir("/proc").ok()?.flatten().find_map(|entry| {
            let here: u32 = entry.file_name().to_str()?.parse().ok()?;
            let link = fs::read_link(entry.path().join("ns/pid")).ok()?;
            if namespace_from_link(&link)? != namespace {
                return None;
            }
            let status = fs::read_to_string(entry.path().join("status")).ok()?;
            (innermost_pid(&status)? == pid).then_some(here)
        })
    }
}

/// The inode a `/proc/<pid>/ns/pid` link names: `4026531836` of `pid:[4026531836]`.
#[cfg(any(target_os = "linux", test))]
fn namespace_from_link(link: &Path) -> Option<String> {
    let inode = link.to_str()?.strip_prefix("pid:[")?.strip_suffix(']')?;
    Some(inode.to_string())
}

/// The pid a process has in its own namespace: the last of `NSpid` in its `/proc/<pid>/status`.
#[cfg(any(target_os = "linux", test))]
fn innermost_pid(status: &str) -> Option<u32> {
    let pids = status
        .lines()
        .find_map(|line| line.strip_prefix("NSpid:"))?;
    pids.split_whitespace().last()?.parse().ok()
}

/// The start time (field 22) of a `/proc/<pid>/stat` line, whose command name may hold spaces and
/// parentheses; empty when the line is cut short.
#[cfg(any(target_os = "linux", test))]
fn start_from_stat(line: &str) -> String {
    let after = line
        .rfind(')')
        .map_or("", |i| line.get(i + 2..).unwrap_or(""));
    after.split(' ').nth(19).unwrap_or("").trim().to_string()
}

/// macOS and Windows: another process's start time and environment cannot be read, so every ticket
/// counts as live; Spinner's own readers end the ones whose work has gone.
#[cfg(not(target_os = "linux"))]
struct Proc;

#[cfg(not(target_os = "linux"))]
impl ProcessTable for Proc {
    fn start_of(&self, _pid: u32) -> Option<String> {
        Some(String::new())
    }

    fn marked(&self, _ticket: &str) -> Option<bool> {
        None
    }

    fn namespace(&self) -> String {
        String::new()
    }

    fn pid_in(&self, _namespace: &str, _pid: u32) -> Option<u32> {
        None
    }
}

/// The host's PID namespace, the first one, which sees every process (Spinner's `HOST_PID_NAMESPACE`).
const HOST_PID_NAMESPACE: &str = "4026531836";

/// A ticket's taker, as this worker sees it.
enum Taker {
    Pid(u32),
    Gone,
    /// It runs, or ran, in a namespace this worker cannot look into.
    OutOfSight,
}

/// The taker a ticket names, by the pid this worker knows it by (Spinner's `takerHere`).
fn taker_of(body: &TicketBody, table: &dyn ProcessTable) -> Taker {
    if body.pid_namespace.is_empty() {
        return Taker::Pid(body.pid);
    }
    let own = table.namespace();
    if own.is_empty() || own == body.pid_namespace {
        return Taker::Pid(body.pid);
    }
    if own != HOST_PID_NAMESPACE {
        return Taker::OutOfSight;
    }
    table
        .pid_in(&body.pid_namespace, body.pid)
        .map_or(Taker::Gone, Taker::Pid)
}

/// Whether a ticket's lease is live (Spinner's `leaseLive`): its taker runs or cannot be seen from
/// here, or, unless the work was attached, a process still carries its mark.  A body that cannot be
/// parsed is judged by its name.
fn lease_live(name: &str, body: Option<&TicketBody>, table: &dyn ProcessTable) -> bool {
    let Some(body) = body else {
        return pid_of_ticket(name).is_some_and(|pid| table.start_of(pid).is_some());
    };
    let runs = match taker_of(body, table) {
        Taker::Pid(pid) => is_taker(&body.taker_start, table.start_of(pid).as_deref()),
        Taker::Gone => false,
        Taker::OutOfSight => true,
    };
    runs || !body.attached && table.marked(name).unwrap_or(true)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn random_suffix() -> String {
    let mut bytes = [0u8; 4];
    if getrandom::fill(&mut bytes).is_err() {
        bytes = (now_ms() as u32 ^ std::process::id()).to_le_bytes();
    }
    hex::encode(bytes)
}

/// One line to Spinner's slot log, in a single write, as Spinner and other workers append to it too; a
/// failure is ignored, the log is a record, never a reason to stop a job.
fn append_log(log: &Path, event: &str, fields: serde_json::Value) {
    let mut line = serde_json::json!({ "atMs": now_ms(), "event": event });
    if let (Some(line), serde_json::Value::Object(fields)) = (line.as_object_mut(), fields) {
        line.extend(fields);
    }
    let written = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .and_then(|mut file| file.write_all(format!("{line}\n").as_bytes()));
    if let Err(err) = written {
        tracing::debug!(target: TRACE_TARGET, error = %err, "gpu slot: could not append to the slot log");
    }
}

/// The pauses of taking a ticket: after writing it, and between reads of the line.
#[derive(Clone, Copy)]
struct Pace {
    settle: Duration,
    poll: Duration,
}

const PACE: Pace = Pace {
    settle: SETTLE,
    poll: POLL,
};

/// How a job waits for its slot.
enum Waiting {
    /// A studio offer: a slot now, or none.
    Never,
    /// A local request: in line, until it holds one.
    InLine,
}

/// The outcome of taking a ticket.
enum Taking {
    Held(GpuTicket),
    Full(Vec<String>),
    Ungated(String),
}

impl GpuPool {
    /// No pool: every job runs as before.
    pub fn absent() -> Self {
        Self::default()
    }

    /// The pool under `spinner_home` (`~/.spinner`).
    pub fn at(spinner_home: PathBuf) -> Self {
        Self {
            spinner_home: Some(Arc::new(spinner_home)),
        }
    }

    /// The pool of this machine: `~/.spinner` when Spinner is installed, otherwise none.
    pub fn of_this_machine() -> Self {
        let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().join(".spinner"));
        match home {
            Some(home) if home.is_dir() => {
                tracing::info!(target: TRACE_TARGET, home = %home.display(), "gpu slot: jobs take a ticket in Spinner's gpu pool");
                Self::at(home)
            }
            _ => Self::absent(),
        }
    }

    /// Whether there is a pool to take part in.
    pub fn is_present(&self) -> bool {
        self.spinner_home.is_some()
    }

    /// The labels of the other work that would have a studio offer turned away now (none of them in
    /// Spinner's gaming mode), or `None` while an offer gets a slot.  This daemon's own jobs are no
    /// other work: the slot is free again as they end.  Leaves no ticket.
    pub fn held_by_others(&self) -> Option<Vec<String>> {
        held_by_others(self.spinner_home.as_ref()?, &Proc)
    }

    /// A studio offer's slot: taken only when one is free at once.
    pub fn offer(&self, label: &str) -> OfferSlot {
        let Some(home) = &self.spinner_home else {
            return OfferSlot::Ungated;
        };
        match take(home, label, Waiting::Never, &Proc, PACE) {
            Taking::Held(ticket) => OfferSlot::Taken(ticket),
            Taking::Full(holders) => OfferSlot::Full(holders),
            Taking::Ungated(reason) => {
                tracing::warn!(target: TRACE_TARGET, label, reason = %reason, "gpu slot: running ungated: {reason}");
                OfferSlot::Ungated
            }
        }
    }

    /// A local request's slot: a ticket in line, waited on until it holds one.  `None` runs the job
    /// without a ticket (no pool, or the ticket could not be kept).
    pub fn wait(&self, label: &str) -> Option<GpuTicket> {
        let home = self.spinner_home.as_ref()?;
        match take(home, label, Waiting::InLine, &Proc, PACE) {
            Taking::Held(ticket) => Some(ticket),
            // Waiting in line never answers `Full`.
            Taking::Full(_) => None,
            Taking::Ungated(reason) => {
                tracing::warn!(target: TRACE_TARGET, label, reason = %reason, "gpu slot: running ungated: {reason}");
                None
            }
        }
    }
}

/// See [`GpuPool::held_by_others`].  An offer's ticket is the last in line, so it holds a slot only
/// while the line is shorter than the slots.
fn held_by_others(home: &Path, table: &dyn ProcessTable) -> Option<Vec<String>> {
    let others: Vec<Entry> = match read_line(&home.join("slots").join(POOL), "", table) {
        Ok(entries) => entries.into_iter().filter(|e| !e.ours).collect(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(err) => {
            // An offer runs without a ticket then, and warns of it.
            tracing::debug!(target: TRACE_TARGET, error = %err, "gpu slot: cannot read the gpu pool");
            return None;
        }
    };
    let Capacity { slots, .. } = capacity_of(home);
    if others.len() < slots {
        return None;
    }
    let (holders, _) = line_of(&others, slots);
    Some(holders.iter().map(|e| e.label.clone()).collect())
}

/// Write a ticket in the pool, then hold a slot, wait for one, or give the ticket back.
fn take(
    home: &Path,
    label: &str,
    waiting: Waiting,
    table: &dyn ProcessTable,
    pace: Pace,
) -> Taking {
    let slots_dir = home.join("slots");
    let dir = slots_dir.join(POOL);
    let log = slots_dir.join("log.jsonl");
    let pid = std::process::id();
    let cwd = std::env::current_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_default();
    let taken_at_ms = now_ms();
    let name = ticket_name(taken_at_ms, pid, &random_suffix());
    let path = dir.join(&name);
    let body = TicketBody {
        pid,
        pid_namespace: table.namespace(),
        pool: POOL.to_string(),
        label: label.to_string(),
        holder: HOLDER.to_string(),
        command: std::env::args().collect::<Vec<_>>().join(" "),
        cwd: cwd.clone(),
        taken_at_ms,
        taker_start: table.start_of(pid).unwrap_or_default(),
        attached: false,
        held_since_ms: None,
    };
    let written = fs::create_dir_all(&dir).and_then(|()| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.write_all(serde_json::to_string(&body)?.as_bytes())
    });
    if let Err(err) = written {
        return Taking::Ungated(format!("cannot write a ticket in {}: {err}", dir.display()));
    }
    let job = || serde_json::json!({ "pool": POOL, "label": label, "pid": pid, "cwd": cwd });
    let mut ticket = GpuTicket {
        path,
        log,
        body: Box::new(body),
    };
    if matches!(waiting, Waiting::InLine) {
        append_log(&ticket.log, "queued", job());
    }
    std::thread::sleep(pace.settle);

    let started = Instant::now();
    let mut said = started;
    let mut waited = false;
    loop {
        let Capacity { gaming, slots } = capacity_of(home);
        let entries = match read_line(&dir, &name, table) {
            Ok(entries) => entries,
            Err(err) => {
                let reason = format!("cannot read the gpu pool: {err}");
                if matches!(waiting, Waiting::InLine) {
                    append_log(&ticket.log, "ungated", job_with(job(), "reason", &reason));
                }
                // The ticket goes with the drop: the job runs without one.
                return Taking::Ungated(reason);
            }
        };
        let (holders, in_line) = line_of(&entries, slots);
        if holders.iter().any(|e| e.name == name) {
            let now = now_ms();
            ticket.body.held_since_ms = Some(now);
            if let Err(err) = replace(&ticket.path, &ticket.body) {
                tracing::warn!(target: TRACE_TARGET, error = %err, "gpu slot: could not mark the ticket held; it still holds");
            }
            let waited_ms = now.saturating_sub(taken_at_ms);
            let mut start = job();
            start["waitedMs"] = waited_ms.into();
            start["waited"] = waited.into();
            append_log(&ticket.log, "start", start);
            if waited {
                tracing::info!(target: TRACE_TARGET, label, waited_ms, "gpu slot: got a gpu slot after {}s", waited_ms / 1000);
            }
            return Taking::Held(ticket);
        }
        let Some(place) = in_line.iter().position(|e| e.name == name) else {
            let reason = "its ticket was removed".to_string();
            append_log(&ticket.log, "ungated", job_with(job(), "reason", &reason));
            return Taking::Ungated(reason);
        };
        let labels: Vec<String> = holders.iter().map(|e| e.label.clone()).collect();
        if matches!(waiting, Waiting::Never) {
            // Never in line: the ticket goes with the drop, without a trace in the log.
            return Taking::Full(labels);
        }
        if !waited || said.elapsed() >= SAY_EVERY {
            let why = if gaming {
                "gaming mode is on, so no heavy work starts until it ends".to_string()
            } else {
                format!(
                    "{} of {slots} in use ({})",
                    holders.len(),
                    labels.join(", ")
                )
            };
            tracing::info!(target: TRACE_TARGET, label, place = place + 1, "gpu slot: waiting for a gpu slot: {why}, {} in line", place + 1);
            said = Instant::now();
        }
        waited = true;
        std::thread::sleep(pace.poll);
    }
}

fn job_with(mut job: serde_json::Value, key: &str, value: &str) -> serde_json::Value {
    job[key] = value.into();
    job
}

/// The pool's live tickets in name order; `own` counts live whatever the table says.
fn read_line(dir: &Path, own: &str, table: &dyn ProcessTable) -> std::io::Result<Vec<Entry>> {
    let mut names: Vec<String> = fs::read_dir(dir)?
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| pid_of_ticket(name).is_some())
        .collect();
    names.sort();
    Ok(names
        .into_iter()
        .filter_map(|name| {
            let body = fs::read_to_string(dir.join(&name))
                .ok()
                .and_then(|text| serde_json::from_str::<TicketBody>(&text).ok());
            let live = name == own || lease_live(&name, body.as_ref(), table);
            live.then(|| Entry {
                held: body.as_ref().is_some_and(|b| b.held_since_ms.is_some()),
                ours: body
                    .as_ref()
                    .is_some_and(|b| b.pid == std::process::id() && b.holder == HOLDER),
                label: body.map(|b| b.label).unwrap_or_default(),
                name,
            })
        })
        .collect())
}

/// Rewrite a ticket whole: a temporary file beside it, then a rename.
fn replace(path: &Path, body: &TicketBody) -> std::io::Result<()> {
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    fs::write(&temp, serde_json::to_string(body)?)?;
    fs::rename(&temp, path)
}

/// GPUs the kernel lists (NVIDIA on Linux); 0 where that cannot be read, which counts as one.
fn gpu_count() -> usize {
    fs::read_dir("/proc/driver/nvidia/gpus").map_or(0, |entries| entries.count())
}

impl GpuTicket {
    /// The job this ticket is for.
    pub fn label(&self) -> &str {
        &self.body.label
    }
}

impl Drop for GpuTicket {
    fn drop(&mut self) {
        match fs::remove_file(&self.path) {
            Ok(()) => {
                // A ticket that never held a slot was never a job: no `end`.
                let Some(since) = self.body.held_since_ms else {
                    return;
                };
                let held_ms = now_ms().saturating_sub(since);
                append_log(
                    &self.log,
                    "end",
                    serde_json::json!({
                        "pool": POOL,
                        "label": self.body.label,
                        "pid": self.body.pid,
                        "cwd": self.body.cwd,
                        "heldMs": held_ms,
                        "exitCode": null,
                    }),
                );
                tracing::debug!(target: TRACE_TARGET, label = %self.body.label, held_ms, "gpu slot: gave the gpu slot back");
            }
            // Removed by someone else (by hand, or a reader that judged it ended): they logged it.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                tracing::warn!(target: TRACE_TARGET, error = %err, path = %self.path.display(), "gpu slot: could not remove a finished ticket");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    /// A process table the test writes: pids with their start times, and the tickets marked.
    #[derive(Default)]
    struct Table {
        starts: HashMap<u32, String>,
        marks: Option<HashSet<String>>,
        namespace: String,
        /// The host pids of the processes in the sandbox, by the pid they have there.
        sandboxed: HashMap<u32, u32>,
    }

    impl Table {
        /// This process runs with start `1`, and the environment can be read.
        fn with_self() -> Self {
            Self {
                starts: HashMap::from([(std::process::id(), "1".to_string())]),
                marks: Some(HashSet::new()),
                namespace: HOST_PID_NAMESPACE.into(),
                sandboxed: HashMap::new(),
            }
        }

        fn in_namespace(mut self, namespace: &str) -> Self {
            self.namespace = namespace.into();
            self
        }

        /// A process that `SANDBOX` numbers `pid` and the host `host_pid`.
        fn sandboxed(mut self, pid: u32, host_pid: u32, start: &str) -> Self {
            self.sandboxed.insert(pid, host_pid);
            self.running(host_pid, start)
        }

        fn running(mut self, pid: u32, start: &str) -> Self {
            self.starts.insert(pid, start.to_string());
            self
        }
    }

    impl ProcessTable for Table {
        fn start_of(&self, pid: u32) -> Option<String> {
            self.starts.get(&pid).cloned()
        }

        fn marked(&self, ticket: &str) -> Option<bool> {
            self.marks.as_ref().map(|marks| marks.contains(ticket))
        }

        fn namespace(&self) -> String {
            self.namespace.clone()
        }

        fn pid_in(&self, namespace: &str, pid: u32) -> Option<u32> {
            assert_eq!(namespace, SANDBOX);
            self.sandboxed.get(&pid).copied()
        }
    }

    /// A slot whose holder gives it back right after the first look at the line saw it taken.
    struct FreedOnceSeenTaken {
        table: Table,
        holder: u32,
        ticket: PathBuf,
    }

    impl ProcessTable for FreedOnceSeenTaken {
        fn start_of(&self, pid: u32) -> Option<String> {
            if pid == self.holder {
                fs::remove_file(&self.ticket).unwrap();
            }
            self.table.start_of(pid)
        }

        fn marked(&self, ticket: &str) -> Option<bool> {
            self.table.marked(ticket)
        }

        fn namespace(&self) -> String {
            self.table.namespace()
        }

        fn pid_in(&self, namespace: &str, pid: u32) -> Option<u32> {
            self.table.pid_in(namespace, pid)
        }
    }

    /// The PID namespace of an agent's sandbox.
    const SANDBOX: &str = "4026533885";

    const QUICK: Pace = Pace {
        settle: Duration::ZERO,
        poll: Duration::from_millis(1),
    };

    /// A ticket taken inside an agent's sandbox.
    fn sandboxed_body(pid: u32, label: &str, start: &str, held: bool) -> TicketBody {
        TicketBody {
            pid_namespace: SANDBOX.into(),
            ..body(pid, label, start, held)
        }
    }

    fn body(pid: u32, label: &str, start: &str, held: bool) -> TicketBody {
        TicketBody {
            pid,
            pid_namespace: String::new(),
            pool: POOL.into(),
            label: label.into(),
            holder: "spinner slot".into(),
            command: "bash run.sh".into(),
            cwd: "/tmp".into(),
            taken_at_ms: 1,
            taker_start: start.into(),
            attached: false,
            held_since_ms: held.then_some(1),
        }
    }

    /// A Spinner home with one ticket in the gpu pool, named to sort before any taken now.
    fn home_with(tickets: &[(&str, TicketBody)]) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("slots").join(POOL);
        fs::create_dir_all(&dir).unwrap();
        for (name, body) in tickets {
            fs::write(dir.join(name), serde_json::to_string(body).unwrap()).unwrap();
        }
        home
    }

    fn pool_dir(home: &tempfile::TempDir) -> PathBuf {
        home.path().join("slots").join(POOL)
    }

    fn tickets_in(home: &tempfile::TempDir) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(pool_dir(home))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn log_events(home: &tempfile::TempDir) -> Vec<serde_json::Value> {
        fs::read_to_string(home.path().join("slots").join("log.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn entry(name: &str, held: bool) -> Entry {
        Entry {
            name: name.into(),
            held,
            label: name.into(),
            ours: false,
        }
    }

    fn names(entries: &[&Entry]) -> Vec<String> {
        entries.iter().map(|e| e.name.clone()).collect()
    }

    /// Spinner and every worker of the machine append to one log, so a line goes in whole.
    #[test]
    fn lines_of_many_writers_never_mix_in_the_log() {
        let home = tempfile::tempdir().unwrap();
        let log = home.path().join("log.jsonl");
        std::thread::scope(|scope| {
            for writer in 0..8 {
                let log = &log;
                scope.spawn(move || {
                    for turn in 0..50 {
                        let fields = serde_json::json!({ "label": "an image", "writer": writer, "turn": turn });
                        append_log(log, "queued", fields);
                    }
                });
            }
        });

        let lines = fs::read_to_string(&log).unwrap();
        let read = lines
            .lines()
            .filter(|line| serde_json::from_str::<serde_json::Value>(line).is_ok());
        assert_eq!(read.count(), 400);
    }

    #[test]
    fn a_started_ticket_holds_and_the_rest_fill_the_free_slots_in_order() {
        let entries = [entry("a", false), entry("b", true), entry("c", false)];
        let (holders, waiting) = line_of(&entries, 2);
        assert_eq!(names(&holders), ["a", "b"]);
        assert_eq!(names(&waiting), ["c"]);
    }

    #[test]
    fn a_started_ticket_keeps_its_slot_when_the_pool_shrinks() {
        let entries = [entry("a", true), entry("b", true), entry("c", false)];
        let (holders, waiting) = line_of(&entries, 1);
        assert_eq!(names(&holders), ["a", "b"]);
        assert_eq!(names(&waiting), ["c"]);
    }

    #[test]
    fn ticket_names_sort_in_the_order_they_were_taken_and_carry_the_pid() {
        let name = ticket_name(1_797_000_000_000, 4242, "ab12");
        assert_eq!(name, "001797000000000-4242-ab12.json");
        assert!(ticket_name(9, 1, "x") < ticket_name(10, 1, "x"));
        assert_eq!(pid_of_ticket(&name), Some(4242));
    }

    #[test]
    fn only_a_ticket_shaped_name_is_a_ticket() {
        for name in [
            "001797000000000-4242-ab12.json.77.tmp",
            "01797000000000-4242-ab12.json",
            "001797000000000-x-ab12.json",
            "001797000000000-4242-.json",
            "001797000000000-4242-a.b.json",
            "log.jsonl",
        ] {
            assert_eq!(pid_of_ticket(name), None, "{name}");
        }
    }

    #[test]
    fn the_slots_are_the_configured_ones_or_one_per_gpu() {
        assert_eq!(slots_from(Some(r#"{"pools":{"gpu":{"slots":3}}}"#), 1), 3);
        assert_eq!(slots_from(Some(r#"{"pools":{"gpu":{"slots":0}}}"#), 2), 2);
        assert_eq!(slots_from(Some(r#"{"pools":{"gpu":{"slots":"2"}}}"#), 1), 1);
        assert_eq!(slots_from(Some(r#"{"pools":{"cpu":{"slots":4}}}"#), 1), 1);
        assert_eq!(slots_from(Some("not json"), 2), 2);
        assert_eq!(slots_from(None, 0), 1, "no GPU listed still counts as one");
    }

    #[test]
    fn only_an_explicit_enabled_false_is_gaming_mode() {
        assert!(gaming_mode_from(Some(r#"{"enabled":false}"#)));
        assert!(!gaming_mode_from(Some(r#"{"enabled":true}"#)));
        assert!(!gaming_mode_from(Some("{}")));
        assert!(!gaming_mode_from(Some("[false]")));
        assert!(!gaming_mode_from(Some("broken")));
        assert!(!gaming_mode_from(None));
    }

    #[test]
    fn a_recycled_pid_is_not_the_taker() {
        assert!(is_taker("100", Some("100")));
        assert!(!is_taker("100", Some("200")));
        assert!(is_taker("", Some("200")), "an unknown start trusts the pid");
        assert!(
            is_taker("100", Some("")),
            "an unreadable start trusts the pid"
        );
        assert!(!is_taker("100", None));
    }

    #[test]
    fn the_start_time_is_field_22_even_after_a_command_with_spaces_and_parentheses() {
        let fields: Vec<String> = (3..=25).map(|n| format!("f{n}")).collect();
        let line = format!("42 (a (b) c) {}", fields.join(" "));
        assert_eq!(start_from_stat(&line), "f22");
        assert_eq!(start_from_stat("42 (short) S 1"), "");
        assert_eq!(start_from_stat("garbage"), "");
    }

    #[test]
    fn a_lease_lives_while_its_taker_runs_or_its_mark_does() {
        let mut table = Table::with_self().running(7, "50");
        let dead_taker = body(8, "x", "50", true);
        assert!(lease_live("t", Some(&body(7, "x", "50", true)), &table));
        assert!(
            !lease_live("t", Some(&body(7, "x", "49", true)), &table),
            "recycled pid"
        );
        assert!(!lease_live("t", Some(&dead_taker), &table));
        table.marks.as_mut().unwrap().insert("t".into());
        assert!(
            lease_live("t", Some(&dead_taker), &table),
            "marked work outlives its taker"
        );
        let attached = TicketBody {
            attached: true,
            ..dead_taker.clone()
        };
        assert!(
            !lease_live("t", Some(&attached), &table),
            "attached work has no mark"
        );
        table.marks = None;
        assert!(
            lease_live("u", Some(&dead_taker), &table),
            "unreadable marks count as live"
        );
    }

    #[test]
    fn the_host_judges_a_sandboxed_ticket_by_the_host_pid_of_its_taker() {
        let ticket = sandboxed_body(7, "x", "50", true);
        let live = |table: &Table| lease_live("t", Some(&ticket), table);

        assert!(live(&Table::with_self().sandboxed(7, 5007, "50")));
        assert!(
            !live(&Table::with_self().running(7, "50")),
            "pid 7 of the host is another process"
        );
        assert!(
            !live(&Table::with_self().sandboxed(7, 5007, "49")),
            "recycled host pid"
        );

        let mut marked = Table::with_self();
        marked.marks.as_mut().unwrap().insert("t".into());
        assert!(live(&marked), "marked work outlives its taker");
    }

    #[test]
    fn a_ticket_of_a_namespace_out_of_sight_lives() {
        let attached = TicketBody {
            attached: true,
            ..sandboxed_body(7, "x", "50", true)
        };
        let elsewhere = Table::with_self().in_namespace("4026533999");
        assert!(lease_live("t", Some(&attached), &elsewhere));
    }

    #[test]
    fn a_ticket_of_the_same_sandbox_is_judged_by_its_own_pid() {
        let ticket = sandboxed_body(7, "x", "50", true);
        let inside = Table::with_self().in_namespace(SANDBOX);
        assert!(!lease_live("t", Some(&ticket), &inside));
        assert!(lease_live("t", Some(&ticket), &inside.running(7, "50")));
    }

    #[test]
    fn a_ticket_or_a_worker_without_a_namespace_goes_by_the_pid_alone() {
        let older = body(7, "x", "50", true);
        let host = Table::with_self().running(7, "50");
        assert!(lease_live("t", Some(&older), &host));

        let ticket = sandboxed_body(7, "x", "50", true);
        assert!(lease_live("t", Some(&ticket), &host.in_namespace("")));
    }

    #[test]
    fn an_unparseable_ticket_lives_while_the_pid_in_its_name_runs() {
        let table = Table::with_self().running(7, "50");
        assert!(lease_live("001797000000000-7-ab.json", None, &table));
        assert!(!lease_live("001797000000000-8-ab.json", None, &table));
        assert!(!lease_live("not-a-ticket", None, &table));
    }

    #[test]
    fn an_offer_takes_a_free_slot_and_gives_it_back_when_the_job_ends() {
        let home = home_with(&[]);
        let Taking::Held(ticket) = take(
            home.path(),
            "qwen image",
            Waiting::Never,
            &Table::with_self(),
            QUICK,
        ) else {
            panic!("a free pool must hand out its slot");
        };
        let names = tickets_in(&home);
        assert_eq!(names.len(), 1);
        let written: TicketBody =
            serde_json::from_str(&fs::read_to_string(pool_dir(&home).join(&names[0])).unwrap())
                .unwrap();
        assert_eq!(written.pid, std::process::id());
        assert_eq!(written.holder, HOLDER);
        assert_eq!(written.label, "qwen image");
        assert_eq!(written.taker_start, "1");
        assert_eq!(written.pid_namespace, HOST_PID_NAMESPACE);
        assert!(!written.attached);
        assert!(written.held_since_ms.is_some());
        assert_eq!(ticket.label(), "qwen image");

        drop(ticket);
        assert!(tickets_in(&home).is_empty());
        let events = log_events(&home);
        let kinds: Vec<&str> = events
            .iter()
            .map(|e| e["event"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["start", "end"], "an offer is never queued");
        assert_eq!(events[0]["waited"], false);
        assert_eq!(events[1]["label"], "qwen image");
        assert_eq!(events[1]["exitCode"], serde_json::Value::Null);
    }

    #[test]
    fn an_offer_is_turned_away_while_an_agent_holds_the_slot() {
        let home = home_with(&[(
            "000000000000001-7-aa.json",
            body(7, "Pixal3D 1024", "50", true),
        )]);
        let table = Table::with_self().running(7, "50");
        let Taking::Full(holders) = take(home.path(), "qwen image", Waiting::Never, &table, QUICK)
        else {
            panic!("a full pool must turn the offer away");
        };
        assert_eq!(holders, ["Pixal3D 1024"]);
        assert_eq!(
            tickets_in(&home),
            ["000000000000001-7-aa.json"],
            "the offer leaves no ticket"
        );
        assert!(
            log_events(&home).is_empty(),
            "a turned-away offer writes no line"
        );
    }

    /// A server a sandboxed agent attached carries no mark, so only its pid tells that it runs.
    #[test]
    fn an_offer_is_turned_away_while_a_sandboxed_agent_holds_the_slot() {
        let attached = TicketBody {
            attached: true,
            ..sandboxed_body(7, "Pixal3D 1024", "50", true)
        };
        let home = home_with(&[("000000000000001-7-aa.json", attached)]);
        let table = Table::with_self().sandboxed(7, 5007, "50");
        assert_eq!(held(&home, &table), Some(vec!["Pixal3D 1024".to_string()]));
    }

    /// Spinner's readers look for this name; one inside a sandbox ends a ticket without it.
    #[test]
    fn a_ticket_names_its_namespace_as_spinner_reads_it() {
        let written = serde_json::to_value(sandboxed_body(7, "x", "50", true)).unwrap();
        assert_eq!(written["pidNamespace"], SANDBOX);
    }

    #[test]
    fn a_ticket_whose_work_has_ended_holds_nothing_and_is_left_for_spinner() {
        let home = home_with(&[("000000000000001-7-aa.json", body(7, "gone", "50", true))]);
        let table = Table::with_self();
        assert!(matches!(
            take(home.path(), "qwen image", Waiting::Never, &table, QUICK),
            Taking::Held(_)
        ));
        assert!(tickets_in(&home).contains(&"000000000000001-7-aa.json".to_string()));
    }

    #[test]
    fn gaming_mode_turns_every_offer_away() {
        let home = home_with(&[]);
        fs::write(
            home.path().join("local-llm-enabled.json"),
            r#"{"enabled":false}"#,
        )
        .unwrap();
        let Taking::Full(holders) =
            take(home.path(), "x", Waiting::Never, &Table::with_self(), QUICK)
        else {
            panic!("gaming mode leaves no free slot");
        };
        assert!(holders.is_empty());
    }

    /// The pool's answer before an offer comes, beside what an offer would get.
    fn held(home: &tempfile::TempDir, table: &Table) -> Option<Vec<String>> {
        let said = held_by_others(home.path(), table);
        let offered = take(home.path(), "x", Waiting::Never, table, QUICK);
        assert_eq!(said.is_some(), matches!(offered, Taking::Full(_)));
        said
    }

    #[test]
    fn a_pool_an_agent_holds_is_held_by_others_until_the_slot_is_free() {
        let ticket = "000000000000001-7-aa.json";
        let home = home_with(&[(ticket, body(7, "Pixal3D 1024", "50", true))]);
        let table = Table::with_self().running(7, "50");
        assert_eq!(held(&home, &table), Some(vec!["Pixal3D 1024".to_string()]));
        assert_eq!(tickets_in(&home), [ticket], "a look leaves no ticket");

        fs::remove_file(pool_dir(&home).join(ticket)).unwrap();
        assert_eq!(held(&home, &table), None);
    }

    #[test]
    fn an_agent_waiting_for_its_first_look_already_holds_the_free_slot() {
        let home = home_with(&[("000000000000001-7-aa.json", body(7, "next", "50", false))]);
        let table = Table::with_self().running(7, "50");
        assert_eq!(held(&home, &table), Some(vec!["next".to_string()]));
    }

    #[test]
    fn a_ticket_whose_work_has_ended_is_no_other_work() {
        let home = home_with(&[("000000000000001-7-aa.json", body(7, "gone", "50", true))]);
        assert_eq!(held(&home, &Table::with_self()), None);
    }

    #[test]
    fn gaming_mode_is_other_work_without_a_name() {
        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join("local-llm-enabled.json"),
            r#"{"enabled":false}"#,
        )
        .unwrap();
        assert_eq!(held(&home, &Table::with_self()), Some(vec![]));
    }

    #[test]
    fn this_workers_own_job_is_no_other_work() {
        let home = home_with(&[]);
        let table = Table::with_self().running(7, "50");
        let Taking::Held(_job) = take(home.path(), "qwen image", Waiting::Never, &table, QUICK)
        else {
            panic!("a free pool must take the offer");
        };
        assert_eq!(held_by_others(home.path(), &table), None);

        fs::write(
            home.path().join("slots.json"),
            r#"{"pools":{"gpu":{"slots":2}}}"#,
        )
        .unwrap();
        let agent = pool_dir(&home).join("000000000000001-7-aa.json");
        fs::write(
            agent,
            serde_json::to_string(&body(7, "agent", "50", true)).unwrap(),
        )
        .unwrap();
        assert_eq!(
            held_by_others(home.path(), &table),
            None,
            "a slot is free once the job ends"
        );
    }

    #[test]
    fn a_pool_that_cannot_be_read_or_is_absent_is_held_by_nobody() {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join("slots"), "a file where the folder goes").unwrap();
        assert_eq!(held(&home, &Table::with_self()), None);
        assert_eq!(GpuPool::absent().held_by_others(), None);
    }

    #[test]
    fn the_configured_slots_let_two_jobs_hold_at_once() {
        let home = home_with(&[("000000000000001-7-aa.json", body(7, "agent", "50", true))]);
        fs::write(
            home.path().join("slots.json"),
            r#"{"pools":{"gpu":{"slots":2}}}"#,
        )
        .unwrap();
        let table = Table::with_self().running(7, "50");
        assert!(matches!(
            take(home.path(), "x", Waiting::Never, &table, QUICK),
            Taking::Held(_)
        ));
    }

    #[test]
    fn a_local_request_waits_in_line_until_the_slot_frees() {
        let first = "000000000000001-7-aa.json";
        let home = home_with(&[(first, body(7, "agent", "50", true))]);
        let table = FreedOnceSeenTaken {
            table: Table::with_self().running(7, "50"),
            holder: 7,
            ticket: pool_dir(&home).join(first),
        };
        let pace = Pace {
            poll: Duration::from_millis(30),
            ..QUICK
        };
        let Taking::Held(ticket) = take(home.path(), "local image", Waiting::InLine, &table, pace)
        else {
            panic!("a local request must get the slot once it frees");
        };
        drop(ticket);
        let events = log_events(&home);
        let kinds: Vec<&str> = events
            .iter()
            .map(|e| e["event"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["queued", "start", "end"]);
        assert_eq!(events[1]["waited"], true);
        assert!(events[1]["waitedMs"].as_u64().unwrap() >= 30);
    }

    #[test]
    fn a_local_request_whose_ticket_is_removed_runs_ungated() {
        let first = "000000000000001-7-aa.json";
        let home = home_with(&[(first, body(7, "agent", "50", true))]);
        let dir = pool_dir(&home);
        let remover = std::thread::spawn(move || loop {
            let own: Vec<PathBuf> = fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .filter(|p| !p.ends_with(first))
                .collect();
            if let Some(own) = own.first() {
                fs::remove_file(own).unwrap();
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        });
        let table = Table::with_self().running(7, "50");
        let Taking::Ungated(reason) =
            take(home.path(), "local image", Waiting::InLine, &table, QUICK)
        else {
            panic!("a removed ticket must let the job run ungated");
        };
        remover.join().unwrap();
        assert_eq!(reason, "its ticket was removed");
        let kinds: Vec<String> = log_events(&home)
            .iter()
            .map(|e| e["event"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(kinds, ["queued", "ungated"]);
    }

    #[test]
    fn a_pool_that_cannot_be_written_runs_the_job_ungated() {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join("slots"), "a file where the folder goes").unwrap();
        let Taking::Ungated(reason) =
            take(home.path(), "x", Waiting::Never, &Table::with_self(), QUICK)
        else {
            panic!("an unwritable pool must not stop the job");
        };
        assert!(reason.starts_with("cannot write a ticket in"), "{reason}");
    }

    #[test]
    fn without_spinner_every_job_runs_as_before() {
        let pool = GpuPool::absent();
        assert!(!pool.is_present());
        assert!(matches!(pool.offer("x"), OfferSlot::Ungated));
        assert!(pool.wait("x").is_none());
    }

    #[test]
    fn the_pool_api_takes_and_gives_back_a_ticket_on_this_machine() {
        let home = home_with(&[]);
        let pool = GpuPool::at(home.path().to_path_buf());
        assert!(pool.is_present());
        let OfferSlot::Taken(ticket) = pool.offer("offer") else {
            panic!("a free pool must take the offer");
        };
        assert!(
            matches!(pool.offer("second"), OfferSlot::Full(_)),
            "this daemon's own ticket is live"
        );
        drop(ticket);
        let ticket = pool
            .wait("local")
            .expect("a free pool must hand out its slot");
        drop(ticket);
        assert!(tickets_in(&home).is_empty());
    }

    #[test]
    fn an_unwritable_pool_runs_offers_and_local_requests_ungated() {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join("slots"), "a file where the folder goes").unwrap();
        let pool = GpuPool::at(home.path().to_path_buf());
        assert!(matches!(pool.offer("x"), OfferSlot::Ungated));
        assert!(pool.wait("x").is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn proc_finds_a_process_by_its_namespace_and_the_pid_it_has_there() {
        let namespace = Proc.namespace();
        assert!(
            !namespace.is_empty() && namespace.bytes().all(|b| b.is_ascii_digit()),
            "{namespace}"
        );
        let own = std::process::id();
        assert_eq!(Proc.pid_in(&namespace, own), Some(own));
        assert_eq!(Proc.pid_in(&namespace, u32::MAX), None);
        assert_eq!(Proc.pid_in("1", own), None, "no such namespace");
    }

    #[test]
    fn a_namespace_goes_by_the_inode_its_link_names() {
        let named = |link: &str| namespace_from_link(Path::new(link));
        assert_eq!(named("pid:[4026531836]").as_deref(), Some("4026531836"));
        assert_eq!(named("net:[4026531836]"), None);
        assert_eq!(named("pid:4026531836"), None);
    }

    #[test]
    fn the_pid_a_namespace_gave_is_the_last_of_nspid() {
        let status = |pids: &str| format!("Name:\tvitest\nPid:\t20\nNSpid:\t{pids}\nThreads:\t1\n");
        assert_eq!(innermost_pid(&status("20")), Some(20));
        assert_eq!(innermost_pid(&status("20\t7")), Some(7));
        assert_eq!(innermost_pid(&status("")), None);
        assert_eq!(innermost_pid("Name:\tan older kernel\n"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn proc_reads_start_times_and_marks() {
        let own = Proc.start_of(std::process::id()).unwrap();
        assert!(
            !own.is_empty() && own.bytes().all(|b| b.is_ascii_digit()),
            "{own}"
        );
        assert_eq!(Proc.start_of(u32::MAX), None);

        let ticket = format!("000000000000001-1-{}.json", random_suffix());
        assert_eq!(Proc.marked(&ticket), Some(false));
        let mut child = crate::process::command("sleep")
            .arg("5")
            .env(MARK, &ticket)
            .spawn()
            .unwrap();
        let seen = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(5));
            Proc.marked(&ticket) == Some(true)
        });
        crate::process::kill(&mut child).unwrap();
        assert!(seen, "a process carrying the mark keeps the lease");
    }
}
