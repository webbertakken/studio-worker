# Daemon and tray UI

The worker is two processes built from one binary:

- the **daemon** (`studio-worker run`) hosts everything: the studio session, the local API,
  the model host, the streaming speech listener, the auto-updater, and every job;
- the **tray UI** (`studio-worker ui`) is a client of the daemon over the
  [local API](../local-api.md). It shows what the daemon does and sends the operator's
  actions back. It never runs a job and never talks to the studio.

Closing or crashing the UI never stops a job. Stopping the daemon stops the worker.
llama.cpp runs in a [llama process](../engines/llama.md#llama-process) per model, a child of the
daemon, so a llama.cpp abort ends one job, never the daemon.

Installed, the worker always runs as the tray UI: the installers start it, its login entry
starts it at every login (unless **Start with my machine** is off), and it starts the daemon. Nothing installs the daemon on its own.
`run` is the daemon's internal entry point, the command the tray UI starts; it is hidden from
`--help` and is not an install method. The UI-less build (`--no-default-features`) exists only
so CI can test the headless core; it is not shipped.

## Terms

| Term | Meaning |
| --- | --- |
| daemon | the `run` process; one per config directory |
| daemon lock | `<config dir>/daemon.lock`, held exclusively by the running daemon |
| UI lock | `<config dir>/ui.lock`, held exclusively by the running tray UI |
| tray UI | the `ui` process: egui window + system tray, client of the daemon |
| link | the UI's view of the daemon: `connected`, `starting` or `unreachable` |
| snapshot | one `GET /daemon/status` answer: everything the UI shows except logs |
| replica | the UI's local copy of the daemon's observers, refilled from each snapshot |
| job source | where a job came from: `studio`, `local` (transient local API job), `lane` (a request on a loaded model), `stream` (a streaming speech session), `spinner` (a [test run lent to a Spinner](lend-to-spinner.md#on-the-jobs-page)) |
| job log | the log lines emitted while a job ran, kept per job |
| thumbnail | a small PNG of an image job's output, kept per job |
| launch path | the executable file the tray UI started from, recorded when it starts |
| legacy service | a headless daemon unit an older `install-service` or `setup` wrote: `minis-studio-worker.service` (systemd user unit), `gg.minis.studio-worker.plist` (LaunchAgent), `MinisStudioWorker` (scheduled task) |

## One daemon per config directory

- `run` takes the daemon lock before anything else. When another process holds it, `run`
  logs `op="daemon_lock"` "another daemon is already running for this config" and exits 0.
- The daemon's pid is in `<config dir>/daemon.pid`, beside the lock (Windows locks are
  mandatory, so the locked file itself cannot be read).
- The lock is released when the process exits, however it exits.
- The lock is advisory and per config directory: two workers with different `--config`
  directories run side by side.

## Child processes never show a window

The daemon and the tray run without a console on Windows (the daemon is started detached, the
tray from the login entry). A console program started from a process without a console opens a
console window of its own, so every child process is built by `crate::process`:

- `command(program)`: a helper the worker runs and reads (`nvidia-smi`, `powershell`, `sd-cli`,
  the llama binary, `schtasks`, `systemctl`, the installer): `CREATE_NO_WINDOW` on Windows, in the
  worker's process group.
- `detached(program)`: a process that outlives the worker (the daemon, the tray, a restart into an
  updated binary): `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW` on Windows, its
  own process group (`process_group(0)`) on Unix. A Unix restart in place `exec`s instead, so it
  uses `command`.
- `clippy.toml` disallows `std::process::Command::new` everywhere else; `cargo clippy` fails on a
  new raw spawn.

## The tray UI never shows a terminal

`studio-worker.exe` is a console program, so that its commands answer in a shell. Windows gives a
console program that is started without one, as by the login entry, a terminal window of its own:

- The manifest ([`assets/windows/studio-worker.manifest`](../../assets/windows/studio-worker.manifest),
  put in the executable by `build.rs`) sets `consoleAllocationPolicy` to `detached`. From Windows 11
  24H2 on (build 26100) no terminal opens. In a shell the worker uses the shell's console as ever.
- An older Windows does not know that policy. There `ui` leaves its console first thing
  (`console::leave_own`), which closes the terminal as soon as it opened, and logs `op="console"`. It
  leaves only a console that no other process holds, so a shell keeps its own.

## A program that hangs never holds the worker

A program stuck in a GPU driver (`nvidia-smi`, `sd-cli`) never ends, and a kill reaches it only once
the driver lets go. The worker therefore waits for no program without a limit:

- `process::output(command, patience)` answers a program's output, or `TimedOut` once it has killed it.
  A program that answers one question gets 60 s (`QUESTION`).
- `process::stream::run(command, timeout, on_line)` does the same for a job's program, and hands over
  its lines as they come. Each engine has its own limit (`RUN_TIMEOUT`): a picture by `sd-cli` 60
  minutes, a chat by `llama-cli` 30, the installer of an update 40.
- `process::kill(child)` waits 5 s (`KILL_GRACE`) for a killed program to be gone, then goes on without
  it and logs `op="kill"`.
- `process::stream::each_line` reads what a program says to the end. Bytes that are no UTF-8 are
  replaced: a reader that stops at one closes the pipe, which ends the program at its next word.
- `clippy.toml` disallows `Command::output`, `Command::status`, `Child::wait` and
  `Child::wait_with_output`, which wait without a limit.

A GPU that does not say within 10 s how much memory is free gets no job:
[admission](model-lifecycle.md#admission).

## Registration never stops local serving

- The local API, model host and stream listener start before the registration gate.
- An operator rejection no longer ends the daemon. The daemon logs the rejection
  (`op="registration"`), keeps serving locally, and waits until either it is stopped or the
  UI asks for a reset (`POST /daemon/registration/reset`). A reset clears the local
  registration state exactly like `register --reset` and starts a fresh request.
- An operator *deleting* the worker is the same: the next `/connect` gets `404 worker not
  found` (or a live socket closes `4004 worker_deleted`), the daemon clears its stale
  credentials and posts a fresh register-request, so it waits for approval again instead of
  reconnecting forever.

## Local API additions

All new routes carry the local API's existing guards (loopback `Host`, loopback `Origin`,
bearer token). Details and shapes: [local API](../local-api.md#daemon-control).

| Method | Path | Purpose |
| --- | --- | --- |
| `GET` | `/daemon/status` | the snapshot |
| `GET` | `/daemon/logs?after=<seq>` | worker log entries newer than `seq` |
| `POST` | `/daemon/pause`, `/daemon/resume` | the runtime pause toggle |
| `GET`, `PUT` | `/daemon/config` | the operator-editable config; `PUT` validates, saves, applies |
| `POST` | `/daemon/registration/reset` | clear a rejected registration and ask again |
| `POST` | `/daemon/update/check`, `/daemon/update/install` | look for a [newer version](#updates); install it |
| `POST` | `/daemon/shutdown` | stop the daemon gracefully |
| `GET` | `/jobs/:id/log` | the job's log lines |
| `GET` | `/jobs/:id/thumbnail` | the job's thumbnail (`image/png`) |

`GET /models` additionally carries each model's `since`, `loadable` (its engine has an
in-process loader, so it can be kept loaded) and, when failed, `error`.

The UI polls rather than holding a stream open: the local API serves on a small fixed pool of
threads, and a long-lived stream per UI would pin one of them for good.

## Jobs

Every job, whatever its source, is visible while it runs and after it ends.

- A running job is in the **active jobs** list; it leaves the list when it ends, on every
  exit path (a guard removes it on drop).
- A finished studio job goes into the recent-jobs ring; every other finished job goes into the
  local-jobs ring. Both rings hold 50 jobs, newest first.
- Each job carries its `source`.

### Job logs

- A job runs inside a tracing span named `job` with a `job_id` field. A tracing layer copies
  every event emitted inside such a span, or carrying a `job_id` field itself, into that job's
  log. Engine events (downloads, subprocess output, loads) therefore land in the job log
  without the engine knowing about jobs.
- The layer sees the same events as the stderr log: `RUST_LOG` filters both.
- Bounds: the logs of the 128 most recent jobs; 400 lines per job (oldest dropped, the drop
  counted); 2 000 characters per line.
- Every job logs `op="job"` "job started" and "job finished" (with its outcome and duration),
  so even a silent engine leaves a trace.

### Worker log

- The Logs page shows the daemon's worker log ring (1 000 entries): the studio session's
  breadcrumbs (`runtime::push_log`) plus every other `studio_worker` event at info and
  up, copied in by a second tracing layer.  Each entry carries the job id when it was
  emitted inside a job.
- The UI reads it incrementally: `GET /daemon/logs?after=<seq>`.

### Thumbnails

- When a job returns an image, the daemon decodes it and keeps a PNG of at most 384 px on the
  longer side: sharp on a card, and large enough to recognise when the UI shows it larger.
- Bounds: the thumbnails of the 100 most recent image jobs (the size of both job rings).
- A thumbnail that cannot be made is logged (`op="thumbnail"`) in the job's log and the job
  itself is unaffected.

### Contribution

The daemon counts what the worker gives the studio, so whoever hosts it can see it.

- It counts **completed studio jobs**, per kind. Failed jobs, and local, lane and stream jobs,
  give the studio nothing and are not counted. A studio job counts when its result was
  delivered (`JobRun::finish` with `Completed`).
- **Today** is the daemon's local calendar day; it starts over at local midnight. **Total**
  counts from the day counting began (`since`), across restarts and updates.
- **Days** is the past year, one entry per day with jobs: the jobs per kind and the time spent on
  them (`workedMs`, the sum of the jobs' own durations). It keeps the last 371 days
  (`HISTORY_DAYS`, 53 weeks), today included.
- **The studio's figure is the base of the total.** Its `welcome` carries what it counted for
  this machine across reinstalls ([machine id](machine-id.md)); the daemon adopts it (`op="tally"`
  "studio contribution adopted"), and the total is that figure plus the jobs completed since, and
  `since` the studio's first day. A kind the worker does not know is left out, with a warning. A
  studio that sends none (an older one, or a failed read) leaves the local count standing, logged.
  Today stays the daemon's own count.
- The studio's figure also lists its days (UTC) for the same 371 days, so a reinstalled worker keeps
  its year. A past day shows the larger of the two counts; today is the daemon's own; a studio day
  ahead of this machine's clock is left out. The studio knows no durations, so a day only it counted
  has no time. A studio that sends no days leaves the daemon's own.
- The tally persists in `<config dir>/job-tally.json`, written atomically on every count. A file
  of version 1 (from before the days) is read as is: its totals stay and its last day becomes the
  first of the days.
  A corrupt file (or an unknown version) is quarantined beside it as
  `job-tally.json.corrupt-<ts>` and counting starts from zero; an unreadable one is left alone
  and the daemon counts in memory only. A failed save is a warning; the count is kept in memory.
- Each count logs `op="tally"` "studio job counted" with the kind and the running sums, inside
  the job's span, so it also lands in the job log.
- `GET /daemon/status` carries it as `tally` (`today`, `total`, `since`, `days`).

## Install

Every install method ends with the tray UI running:

- **Shell installer** (Linux, macOS) and **PowerShell installer** (Windows): after installing the
  binary they run `<install dir>/studio-worker setup`, and say so. When `setup` fails they warn
  with the command to run by hand; the binary stays installed.
- **The auto-updater** on Linux and macOS runs the same shell installer with
  `STUDIO_WORKER_UPDATE=1`: the installer skips `setup`, because the running tray UI restarts itself
  on the new binary ([restart after an update](#restart-after-an-update)) and a second launch would
  pop its window up.
- **The auto-updater on Windows installs in its own process** (`self_install.rs`), never through
  PowerShell or cmd. A managed machine's Attack Surface Reduction rules ("Use advanced protection
  against ransomware") block a script host from changing an executable, and stranded a worker on
  the old version. It downloads the release's `studio-worker-<target>.zip` and refuses one that is not
  the [signed one](release-origin.md). It takes `studio-worker.exe` out of the archive,
  parks the running binary as `studio-worker.exe.old` (removed at the next start) and copies the new
  one into place, putting the old one back on any failure. Each step logs `op="self_install"` with
  `step` `download`, `verify`, `extract` or `swap`. A failure the operating system caused (access
  denied, the file in use, flagged by the antivirus, blocked by policy) reaches the worker's log,
  and so the studio, as "update blocked by the OS: <reason>"; any other reads "update failed: …".
- **When it checks and what it reports**: [updates](#updates).
- **From source** (`cargo install studio-worker`): run `studio-worker setup` once.

### Updates

The daemon keeps the worker on the newest release (`updater.rs`). Nobody can turn that off or set
it otherwise: a worker with a wrong interval or feed stays on an old version with nobody there to
see it. What an older version stored about updates in `config.toml` is ignored, and gone at the
next save.

- **On its own**: every 30 minutes (`CHECK_INTERVAL`), whether or not a job runs, it checks the
  release feed and installs what it finds. It runs beside the studio session, not inside it, so a
  worker that waits for approval, was rejected or cannot reach the studio updates all the same.
  Pre-releases and drafts do not count. A debug build checks only when asked, so a release never
  replaces the build a developer is running.
- **Only what proves where it was built**: this repository's release workflow, from a commit on `main`,
  for that very version ([release origin](release-origin.md)). That is settled before any job is made to
  wait. A release that does not prove it is left alone, and the worker goes on as it is.
- **When asked**: the Worker page's update button. `POST /daemon/update/check` looks for a newer
  version and leaves it; `POST /daemon/update/install` looks and installs. Both answer at once with
  the status; asked while the updater is at work, they change nothing.
- **Where it is** (`update` in the snapshot, by `phase`): `idle`, `checking`, `upToDate`,
  `unproven`, `available`, `waitingForJob`, `installing`, `restarting`, `checkFailed`,
  `installFailed`.
- Each check logs under `auto-update`, on the Logs page and to the studio: "up to date at <v>",
  "update available <a> -> <b>", "update <a> -> <b> was not installed: <reason>", "check failed: …", or
  the waiting lines below. The same trouble is told once, until the worker is up to date again.
- **Jobs come first**:
  - A newer version found while a job runs waits for it ("update <a> -> <b> waits for the running
    job to end"). Meanwhile the WS session turns new offers away as `busy` ("worker is installing
    an update"), which the studio requeues with no attempt counted, so the running job is the last
    (`UpdateDrain`, `observers.update_pending`).
  - It waits for [lent jobs](lend-to-spinner.md#running) in the same way (`observers.lent_jobs`): no new one is
    taken, and those that run are finished first. An install ends them, and their main starts them all over.
  - The job slot is tried every 5 s (`UPDATE_DRAIN_POLL`); once free, the updater holds it and
    installs.
  - A job still running after 30 min (`UPDATE_DRAIN_LIMIT`) is left alone: "gave up waiting"
    (warn), offers and lent jobs flow again, and the next check tries again.

### Setup

`studio-worker setup`:

1. installs (or refreshes) the tray UI's login entry, pointing at this executable, or removes it
   when `auto_start` is off; on Linux with a systemd user manager the entry starts the tray UI
   inside `studio-worker.scope` with the [memory ceiling](memory-ceiling.md);
2. starts the tray UI (`<exe> [--config <path>] ui`, inside the capped scope as the login entry
   does unless that scope is already active) detached: its own process group, no
   console, stdin closed, stdout discarded, stderr appended to `<config dir>/ui.log` (the UI writes
   its log there itself, see [log files](#log-files)). When a tray UI already runs
   for this config, the new one hands over and the running window comes forward;
3. prints what to do next (the machine name the studio admin approves, where its code is, the studio URL, where
   the local API's URL and token are written) and logs `op="setup"`.

`setup` returns once the UI is started; it never waits for it. In a build without the tray UI it
fails, naming the reason. It is idempotent.

### Legacy services

Older versions installed a headless daemon as an OS service (`install-service`, and `setup`).
`install-service`, `uninstall-service` and `run --wait-for-lock` (for supervisors) no longer exist. The
tray UI removes it when it starts, so an upgraded machine ends tray-only:

- Linux: `systemctl --user disable minis-studio-worker.service`, delete
  `~/.config/systemd/user/minis-studio-worker.service`, `systemctl --user daemon-reload`.
- macOS: delete `~/Library/LaunchAgents/gg.minis.studio-worker.plist`.
- Windows: `schtasks /Delete /TN MinisStudioWorker /F`, and delete
  `%APPDATA%\minis-studio-worker\minis-studio-worker.task.xml`.

The removal never stops a running legacy daemon: it keeps serving, the tray UI uses it, and it
does not start again at the next login (stopping it from the UI could kill the UI itself, which
an older auto-updater may have started inside that service). Each step is logged
(`op="legacy_service"`); a failed step is a warning and the UI carries on. With no legacy
service present nothing happens.

## The tray UI

### Start-up

1. Resolve the config path (the daemon owns the config; the UI never writes it; it only
   reads `start_minimised` from it before the daemon answers).
2. Record the launch path and its identity
   ([restart after an update](#restart-after-an-update)).
3. Take the UI lock (see [one tray UI per config directory](#one-tray-ui-per-config-directory)),
   or hand over to the tray UI that holds it and exit.
4. Install the [exit log](#exit-and-relaunch) (panic hook, signal listener) and clear
   `<config dir>/ui.quit`.
5. Sync the tray UI's login entry with `auto_start` (read from the config, like
   `start_minimised`): installed while on, removed while off.
6. Remove any [legacy service](#legacy-services).
7. Start the poller (below), the launch-path watch, and the `ui.log` trim
   ([log files](#log-files)).
8. Open the window, [out of the way](#out-of-the-way) while `start_minimised` is on.
   When there is no usable display (e.g. started at login before the
   graphical session accepts clients), the UI logs `op="display_wait"` with the attempt and
   the error, waits (2 s doubling to 60 s) and starts itself again in place. It never exits
   for want of a display.

A failed display connection cannot be retried inside the same process (the windowing library
allows one event loop per process and caches a failed display connection), hence the restart
in place.

### Poller

Once a second the poller:

1. reads `<config dir>/local-api.json` for the daemon's URL and token;
2. fetches the snapshot, the new log entries, the model list, the selected job's log, and any
   thumbnail it does not have yet;
3. applies them to the replica.

When the daemon cannot be reached, the link becomes `unreachable` and the replica is emptied,
so no page shows stale data. If the daemon lock stays free for 20 s (`SPAWN_GRACE`, longer than
the gap while a daemon restarts itself after an update), no daemon is running: the
poller starts one (`studio-worker --config <path> run`, detached in its own process group, output
appended to `<config dir>/daemon.log`) at most once every 10 s and logs `op="daemon_spawn"`;
a thread reaps it and logs its exit. If the lock is held, a daemon is starting or wedged,
and the link reads `starting`.

A daemon the UI started outlives the UI.

### Log files

A daemon the UI starts writes to `<config dir>/daemon.log`. The tray UI writes to
`<config dir>/ui.log` however it was started (login entry, `setup`, the daemon's relaunch, a
restart in place): `ui` opens the file before its first line (`ui_log`), in addition to stdout.
Launchers that redirect its output discard stdout and append stderr to the same file, so no
line is written twice and a panic message still lands there. Both are kept small by copy-truncate, so the live file keeps
its name (tools tail `daemon.log` by that exact path) and the processes writing to it keep their
handles:

- The daemon trims `daemon.log`, the tray UI trims `ui.log`: at start and every 60 s
  (`LOG_TRIM_INTERVAL`).
- When the live file is larger than 10 MiB (`LOG_TRIM_MAX_BYTES`): `<name>.2` becomes `<name>.3`
  (the old `.3` is dropped), `.1` becomes `.2`, the live file is copied to `<name>.1`, then
  truncated to zero. Three copies are kept (`LOG_TRIM_KEEP`).
- Writers opened the file in append mode, so their next line lands at the start of the
  truncated file; `tail -F` reports the truncation and follows on.
- Lines written between the copy and the truncation (a few milliseconds) are lost.
- At most four files of about 10 MiB each, plus what one interval writes above the limit.
- Each trim logs `op="log_trim"` (info) with the size it trimmed; a failure is a warning and
  never stops the process. A missing live file is not an error.
- Output that never reaches tracing (a panic) is in the file all the same: the trim works on the
  file, not on a logging layer.

What reaches the file:

- Every tracing event the filter lets through. Without `RUST_LOG` the filter is
  `DEFAULT_LOG_FILTER`: the worker's own info, llama.cpp's info and every warning.
- llama.cpp and ggml log through tracing (`send_logs_to_tracing`, installed before the backend
  starts), target `llama-cpp-2`, with the module in a `module` field (`llama.cpp::load_tensors`).
  Their info level carries the model loads and `offloaded N/N layers to GPU`; their debug level
  (per-layer cache setup, `CUDA Graph id N reused` on every decode, hundreds of lines per chat)
  appears only with `RUST_LOG=llama-cpp-2=debug`. Measured on a CUDA build: about 36 lines per
  chat instead of 370.

### Restart after an update

The tray UI comes back on the new binary whoever replaced it (the auto-updater, a manual
reinstall):

- At start it records its launch path (`current_exe()` then, before any update can replace the
  file; on Linux the path of a replaced running binary reads `… (deleted)` afterwards) and the
  file's identity: size and modification time, plus device and inode on Unix.
- Every second (`EXE_WATCH_INTERVAL`) it reads the identity again. While it equals the recorded
  one, nothing happens.
- When it differs, the UI waits until the same new identity has held for 3 s
  (`EXE_SETTLE`), because an installer may still be writing the file. A missing file waits
  the same way; it is logged once (`op="update_restart"`, warn).
- Then it logs `op="update_restart"` "the tray UI binary was replaced; restarting on it" and
  restarts in place from the launch path with the same arguments: `exec` on Unix, a successor
  plus exit on Windows. The successor sets `STUDIO_WORKER_UI_RESTART=update` and so waits up to
  5 s for its predecessor's UI lock, as a display restart does.
- A restart that fails is logged (error) and the UI keeps running on the old binary; it does
  not retry until the file changes again.
- The display restart starts from the launch path too.

The daemon restarts itself after its own update (`update::restart_self`); the two restarts are
independent, and the UI shows `Daemon starting` in between.

### Exit and relaunch

Every way the tray UI ends logs `op="exit"` with a `reason`: the window's event loop ended
(Quit), a hand-over to the tray UI already running, `SIGTERM` / `SIGHUP` / `SIGINT` (it then
exits with 128 + the signal number), or a panic (error, with location and message, before
the previous panic hook runs).

The housekeeping that keeps the tray alive runs in `App::logic`, which eframe calls on every
frame, the window shown or not; `App::ui` only draws. eframe skips `ui` while the window is
hidden or minimised, so a close request (`op="tuck_away"`) or a tray Quit reaching a hidden
window is still handled: the close is cancelled and the window hides, rather than the event
loop ending.

When the tray UI vanishes anyway (crashed, killed), the daemon starts it again
(`tray_watchdog`):

- The poller marks its `GET /daemon/status` with `x-studio-worker-client: tray`; the daemon
  records when it last saw that poll.
- Every 5 s the daemon checks. A tray it has seen that has been silent for 30 s
  (`ABSENT_AFTER`) has vanished: the daemon logs `op="tray_relaunch"` (warn) with the attempt
  and the silence, and starts `<exe> --config <path> ui` as `setup` does, logging the pid
  (info) or the failure (error); a thread reaps it and logs its exit (`op="tray_start"`), so a
  relaunched tray that hands over leaves no zombie.
- Attempts that bring no tray back wait 30 s, doubling to 15 minutes. A poll starts it over.
- A daemon that never saw a tray (a headless `run`) never starts one.
- Quit leaves `<config dir>/ui.quit` before stopping the daemon; while it exists the daemon logs
  once that the user quit and never relaunches. The tray UI removes it when it starts.
- Should the tray already be back (started at login), the new one hands over to it.

The Linux tray icon is a D-Bus service (ksni). It may start before the desktop has a tray, as at login:
the icon then comes as soon as the desktop does. When it ends, its D-Bus connection lost, the tray
UI keeps running, logs `op="tray"` (warn) and registers the icon again after 2 s, doubling to
5 minutes; a service that stayed up for a minute starts the backoff over. A first start that
fails (no session bus) is logged once and the UI runs without an icon.

### One tray UI per config directory

- `ui` takes `<config dir>/ui.lock` exclusively before anything else, so one config never gets
  two tray icons.
- When another tray UI holds it, the new one writes `<config dir>/ui.raise`, logs
  `op="single_instance"` "another tray UI is running for this config" and exits 0.
- The running tray UI checks for `ui.raise` every 250 ms; when it appears, it deletes it, logs
  `op="raise"` and shows, un-minimises and focuses its window.
- A tray UI that restarts itself for the display (below) waits up to 5 s for the lock its
  predecessor still holds.
- When the lock file cannot be opened, the UI logs a warning and runs without the guard.

### Out of the way

The worker is not seen until somebody opens it. The window makes way (`op="tuck_away"`) when it
starts, while **Start in the system tray** is on (config `start_minimised`, the default), and when it
is closed.

- It goes **to the tray**: hidden, with no place in the taskbar. The tray icon opens it, and so does a
  second start of `studio-worker ui`.
- It goes **to the taskbar**, minimised, only where nothing would bring it back from the tray: the
  desktop shows no tray icon, or cannot hide a window (Wayland). A desktop gets 30 s
  (`TRAY_PATIENCE`) to show its tray before a hidden window moves to the taskbar.
- The window library shows a window once, as it has painted its first frame. At the start that frame
  stays unseen and takes no focus (`ui/first_frame.rs`): on Windows the window is minimised before it is
  ever shown, so nothing is painted; under X11 the frame is transparent and has no place in the
  taskbar. On macOS and Wayland that one frame can be seen.
- Every way to open it shows, un-minimises and focuses it (`raise_window`).

### Window

The window is a calm instrument panel: a navigation rail on the left, a pulse header on top, a
status bar at the bottom, and the page in between. The header, the status bar and the rail keep
their size whatever the state, so nothing moves when a job starts or ends.

- **Rail**: Home, Jobs, Models, Worker, Logs, Config, each an icon with its name, in that order;
  `Ctrl+1` to `Ctrl+6` pick them, and each is reachable with `Tab` and activated with `Enter`
  or `Space`. The tray UI version sits at the foot of the rail.
- **Home is the page on open.**
- **Pulse header**, always present:
  - activity: `Idle`, `Paused`, or `Running <kind> · <model> · <elapsed>` (with `+N more`
    when several jobs run); the running dot breathes softly;
  - the daemon link: `Daemon connected`, `Daemon starting`, `Daemon unreachable`;
  - the studio: `Studio connected`, `Reconnecting (<n>)`, `Awaiting approval`,
    `Registration rejected`, `Studio auth failed`, …;
  - GPU memory: a bar and `≈ <loaded> / <total> GB`, the sum of the catalogue estimates of the
    models loaded (or loading, or unloading) against the device total; `unknown` while the
    daemon does not answer;
  - **Pause / Resume**, enabled while the daemon answers.
- **Status bar**: on the left the daemon version and URL (or what the UI does about a missing daemon)
  and the result of the last action (red when it failed); on the right the [meters](#meters).
  Where both do not fit on the left, the result keeps its room and the URL is cut short or left out.
  Errors are shown where they happen, never as toasts.
- **Appearance**: dark by default; Light and Follow system in Config. **Reduce motion** holds
  the breathing glow steady. Both, and the notification toggles, are UI preferences stored in
  `<config dir>/ui.toml` and applied at once (the daemon never reads them).
- Text and state colours meet WCAG 2.2 AA contrast (4.5:1 for text, 3:1 for indicators and the
  focus ring) in both themes; tests hold the palettes to it.
- While the link is not `connected`, every page except Worker shows a "daemon not reachable"
  card that says what the UI does about it; Worker shows it above the About card.

#### Meters

![The meters in the status bar](../screenshots/meters.png)

CPU, RAM, GPU, VRAM and DISK of this computer, in that order, in the status bar of every page
([`src/ui/meters/`](../../src/ui/meters/)). Every program counts, not only the worker's own.

- Each is `LABEL value` over 20 dots, one for each 5%. Hovering tells the whole story, such as
  `Memory: 41G used of 64G, 23G free`.
- **What each reads**
  - CPU: the busy share of all threads since the last reading.
  - RAM: used over total, where used is all but what a program may still take.
  - GPU and VRAM: the first NVIDIA card, from `nvidia-smi`. VRAM is what every program holds, while the
    header's GPU memory is the catalogue estimate of the worker's own loaded models.
  - DISK: how full the disk with the home folder is.
- **Colour**: green, amber from 60%, red from 85%. The disk goes by the space that is left: amber under
  100 GB, red under 50 GB, for a large disk that is 90% full may have plenty left.
- What cannot be read, such as another brand of graphics card, shows `—` and no dots, and its hover says why.
  The reason is logged once (`op="meters"`), and again when it is another.
- The tray UI reads, not the daemon, and only while its window is drawn: in the tray or minimised it asks nothing.

| Name | Value | Safe range |
| --- | --- | --- |
| `first`: from the first frame to the first reading | 250 ms | 0.2 - 1 s |
| `between`: from one reading to the next | 2 s | 1 - 10 s |
| `rest_after`: without a frame for this long it rests | 3 s | 1 - 30 s |
| `stale_after`: an older reading is not shown | 10 s | 5 - 60 s |
| `SMI_PATIENCE`: how long `nvidia-smi` may take | 3 s | 1 - 5 s |

#### Home

Home shows whoever lends the machine what it gives the studio. Everything on it answers to the
pointer and to the keyboard (`Tab`, `Enter`), and keeps its place whatever it shows.

- **Headline**: `This machine has done <total> jobs for the studio`. The total counts up when a job is
  counted. The line under it says what stands in the way (registration, paused), else the best true
  thing about today: a round number passed, its best day yet, days in a row, or the count.
- **Next round number** beside it (10, 25, 50, 100, 250, …): how many jobs are left, a bar, and on
  hover how long that takes at the past week's pace. Before the first job it is left out. While the worker is not registered,
  **See registration** stands there and opens Worker.
- **Stage**: the running job (the longest running of several), or the last finished one. Its picture
  or kind's glyph, its prompt, kind, model and time, and how long the model usually takes: the
  median of the listed finished jobs of the same kind and model, from three jobs up. A running job
  fills a bar towards that time, and until it has a picture its squares light up one by one with it
  (without a usual time, or past it, they breathe together). The picture's colour (its average, the colourful pixels counting most) tints the stage, at a lightness that keeps all
  text at WCAG AA. Clicking the stage opens the job on Jobs.
- **Last 10 jobs**: studio and local together, newest first: outcome, picture, prompt, duration, age.
  Pointing at one (or focusing it) puts it on the stage; clicking it opens Jobs with that job
  selected and scrolled into view. **All jobs** opens Jobs.
- **The past year**: the wall, a square per day, a column per week, a row per weekday, 53 weeks.
  - Brightness is the quarter a day falls in among the days with jobs, so one huge day never dims
    the rest.
  - Pointing at a square shows the day's jobs per kind and the time they took. Clicking it opens the
    day's newest studio job that is still listed. With the wall focused, the arrow keys walk it.
  - A button per kind, with its total: images, 3D models, SVG drawings, sound effects and songs from
    the first job on, muted while there are none, and any other kind once done. Pointing at one lights the wall by that kind only,
    clicking keeps it.
  - Six figures: jobs today, work given (lights the wall by time), best day, days in a row, days
    worked, and how many of the recent studio jobs finished. Pointing at one lights its days and
    explains it beside the wall's title, clicking keeps it. The last one opens the newest failed job.
  - Today's square rings when a job is counted.
- **Reduce motion** stops the counting up, the fades and the ring.

#### Jobs

- Two panes. The left pane lists the jobs; the right pane shows the selected job.
- **Now running** is always reserved at the top of the list: one card per running job, its
  border glowing softly, or an empty card of the same height when nothing runs.
- **History** below: jobs of every source together, newest first, grouped by day (`Today`,
  `Yesterday`, then the date), with `All`, `Studio` and `Local` filters showing their counts;
  the local API URL shows under the `Local` filter. A computer that ran a lent job has a `Spinner` filter as well.
- A card shows a tile (the image thumbnail, or the job kind's glyph), the prompt as its title
  (two lines at most; `No prompt` when empty), `<kind> · <model>` (a test run's repository in the model's place), `<source> · <time> ·
  <duration>` and an outcome pill (`Running`, `Done`, `Failed`).
- The detail pane shows, for the selected job: the thumbnail (click it, or press `Enter` on
  it, to see it larger), the facts (id, source, kind, model, started, finished, duration,
  outcome), the whole prompt, the failure reason, and the job's log: monospace, levels
  coloured, wrapping, selectable, with a **Copy log** button. With nothing selected it says
  how to pick a job.
- Clicking a card selects it; clicking it again clears the selection. `↑` / `↓` move the
  selection, `Esc` closes the larger image or clears the selection.

#### Models

- A memory summary on top: the device total, a bar with one segment per loaded model, and the
  sum of their estimates.
- Two groups that never reorder, each in catalogue order: **Kept in memory** (models with an
  in-process loader) and **Loaded per job** (engines that load for each job, e.g. `sd-cli`).
- Each model is one row: its state (a coloured dot and word: `loaded`, `loading`,
  `unloading`, `unloaded`, `failed`), its name and id, `<kind> · <engine> · ≈ <GB>`, a
  `resident` pin, its exclusive group, since when it is in its state, and one action of fixed
  width: **Load**, **Unload** (also while loading: the load completes first), **Retry** after a
  failure, or a disabled `Unloading…`, `Per job` (no in-process loader) or `Disabled`. A failed
  model shows its error in the row.

#### Worker

The worker's identity and health on one page (formerly Status and About):

- a hero card with the state (`Idle`, `Running`, `Paused`) and **Pause / Resume**;
- registration: `Initialising`, `Waiting for approval` (with the
  [code to compare](../architecture/overview.md#the-code-to-compare) and a copy button), `Registration rejected` (with the reason and **Reset registration**), or
  registered (the worker id, copyable);
- Studio: connection, last heartbeat, API base URL;
- Hardware: GPU runtime, VRAM total, VRAM threshold per claim, memory held by loaded models;
- Local API: its URL;
- About: tray UI and daemon versions (they differ after the daemon updated itself until the
  UI restarts), Sentry release, config path (copyable), and one button for [updates](#updates): **Check
  for updates** until a newer version is there, then **Install <version>**. The line beside it says
  where the update is; neither moves the other.

#### Logs

- A toolbar: level (`All`, `Info`, `Warn`, `Error`), search (category, message, job id),
  **Follow** (stick to the newest line) and **Copy**.
- The log as selectable monospace text: local time, level (coloured), category, message
  (wrapping) and job id.

#### Config

- One card per section: Connection, Worker (VRAM threshold, **Memory ceiling (GB)**), Models, Start-up (**Start with my
  machine**, **Start in the system tray**, both on by default; **Only utilise when I'm not using
  this computer**, experimental and off by default, see [user presence](user-presence.md)), sent to the daemon
  with **Save** (it validates, saves and applies them); and This window (appearance, reduce motion,
  notifications), applied and stored at once.
- On Windows also **Lend to Spinner**, applied at once by the daemon ([lend to Spinner](lend-to-spinner.md#the-card)).
- A footer that never changes height: Save, Reset, and the save state (`Up to date`,
  `Unsaved changes`, `Saving…`, or `Not saved: <the daemon's refusal>`).

#### Headless inspection

`STUDIO_WORKER_UI_PAGE=<page>` picks the first page and `STUDIO_WORKER_UI_JOB=<id|latest>`
selects a job once it shows up, for screenshots and headless inspection.

### Tray

- The icon is the app's mark: a brass W that is also a person cheering, on a dark tile. Only its
  dot, the head, changes colour; the W never does. The window, the rail and the Windows
  program carry the same mark, with a plain dot. One drawing makes them all (`ui/app_icon.rs`);
  [`studio-worker.ico`](../../assets/icon/studio-worker.ico) is written from it by
  `UPDATE_ICON=1 cargo test the_ico_file`, and a test holds the two equal.
- The dot says whether the worker is running, from the same pulse as the window's header, so
  the two never disagree:
  - **red** (`disconnected`) while the daemon does not answer, or the studio refuses the worker
    (auth failed, registration rejected, a fatal session error);
  - **lit**, a warm white (`busy`), while a job runs;
  - **green** (`idle`) otherwise, waiting on the studio included (approval, connecting,
    reconnecting): the worker runs and serves its local API, and the window says what it waits
    for.
- The Studio card's last heartbeat is the last one the studio acked, or the last send that
  failed (`record_heartbeat`).
- Menu: Open window, Pause/Resume (sent to the daemon), Quit. It offers Resume while the daemon is
  paused, whoever paused it, and a press does what the label says. While the worker waits to join, the
  first line and the tooltip say its code.
- Quit leaves the quit marker ([exit and relaunch](#exit-and-relaunch)), stops the daemon
  (`POST /daemon/shutdown`) and closes the UI. Closing the window only puts it
  [out of the way](#out-of-the-way).

## Autostart

- **Start with my machine** (config `auto_start`, on by default) decides whether the tray UI's
  login entry exists (Linux `.desktop`, macOS LaunchAgent, Windows `HKCU\…\Run`). While on, it is
  kept pointing at the current executable, and on Linux with a systemd user manager it starts the
  tray UI inside `studio-worker.scope` with the configured [memory ceiling](memory-ceiling.md).
- The tray UI syncs the entry at start, and after every successful Config save; `setup` syncs it
  too. A failed sync is a warning (`op="autostart"`); the UI carries on.
- The daemon is started by the UI when absent, and only by the UI. There is no OS service for
  it; a [legacy service](#legacy-services) is removed.

## Observability

| `op` | Target | When |
| --- | --- | --- |
| `daemon_lock` | `studio_worker::daemon` | lock taken, or another daemon holds it |
| `registration` | `studio_worker::runtime` | rejection wait, reset, revocation re-register |
| `control` | `studio_worker::local_api` | pause, resume, config save, reset, shutdown via the API |
| `job` | `studio_worker::job` | job started / finished |
| `thumbnail` | `studio_worker::job` | thumbnail could not be made |
| `link` | `studio_worker::daemon_link` | the UI's link to the daemon changed state |
| `daemon_spawn` | `studio_worker::daemon_link` | the UI started a daemon, failed to, or it exited |
| `action` | `studio_worker::daemon_link` | an operator action reached the daemon, or did not |
| `display_wait` | `studio_worker::ui` | no usable display yet; retrying |
| `single_instance` | `studio_worker::ui` | another tray UI holds the UI lock; this one hands over and exits |
| `console` | `studio_worker` | the tray UI left the terminal an older Windows opened for it |
| `tuck_away` | `studio_worker::ui::app` | the window went to the tray or the taskbar, and why |
| `first_frame` | `studio_worker::ui` | the first frame could not be kept unseen, or shown again after |
| `raise` | `studio_worker::ui` | a second launch asked this tray UI to show its window |
| `prefs` | `studio_worker::ui` | UI preferences could not be read or saved |
| `enable` / `ensure` / `disable` | `studio_worker::autostart` | login entry written / already current / removed / failed |
| `autostart` | `studio_worker::ui` | the tray UI could not sync its login entry |
| `setup` | `studio_worker::setup` | `setup` installed the login entry and started the tray UI, or failed to |
| `legacy_service` | `studio_worker::legacy_service` | a legacy service step ran, failed, or none was found |
| `update_restart` | `studio_worker::ui` | the launch path changed; the UI restarts on it, waits, or failed to |
| `exit` | `studio_worker::ui` | the tray UI exits, and why (event loop ended, hand-over, signal, panic) |
| `tray_relaunch` | `studio_worker::tray_watchdog` | the daemon relaunches a vanished tray UI, failed to, or the user quit it |
| `tray_start` | `studio_worker::setup` | a tray UI started by `setup` or the watchdog has exited |
| `tray` | `studio_worker::ui::tray` | the Linux tray icon service started, ended, or re-registered |
| `log_trim` | `studio_worker::log_trim` | `daemon.log` / `ui.log` trimmed, or the trim failed |
| `machine_id` | `studio_worker::machine_id` | the machine id was derived, or could not be read |
| `presence` | `studio_worker::presence` | the user presence changed, or the idle time could not be read |
| `tally` / `load` / `save` | `studio_worker::job_tally` | a studio job counted; the tally file recovered or could not be saved |
| `start` / `restart` / `process_died` / `stop` / `cancel` / `output` | `studio_worker::llama_process` | a [llama process](../engines/llama.md#llama-process) started, ended, or wrote outside its protocol |
| `lending` | `studio_worker::lending` | [lending to a Spinner](lend-to-spinner.md) went on, failed or ended |
| `kill` | `studio_worker::process` | a killed program was not gone in time; the worker went on without it |
| `memory_ceiling` | `studio_worker::memory_ceiling` | the ceiling in effect at start, the scope's limits set, the launcher unusable |
