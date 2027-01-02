# Lend to Spinner

A computer can lend its processor to a Spinner, so that its long test runs run here instead.
That Spinner is on the same network, or in another house and reached [through the studio](#through-the-studio).
studio-worker is what starts and stops that on Windows: one switch, one code to paste, and it keeps
itself up to date afterwards.

Lent jobs never pass through this worker's own job queue, its gate or its GPU, and are no jobs of the studio.
They are [listed on the Jobs page](#on-the-jobs-page) all the same, for whoever sits at this computer.
The studio can read nothing that goes along the road, also where it is the way to the main.
It hears three things of a computer that lends: [which jobs it runs](#what-the-studio-is-told), its [mishaps](#mishaps),
and how it does under a job ([readings](#readings)).

## Terms

| Term | Meaning |
| --- | --- |
| main | the Spinner this computer lends to |
| lender | this computer, as the main knows it |
| lender code | what the main hands out to let one lender in: `spinner-lend-`, and 30 minutes to use it, or 24 hours in another house |
| road | the way to a main in another house: a connection of each computer, which the studio joins |
| lender program | Spinner's own program, which takes the jobs and runs them, in a Linux environment |
| environment | the WSL distribution `Spinner-Lender`, made from an image the main serves |
| mishap | a hang, a crash or a hardware error that Windows wrote down in its System log |
| reading | how this computer does at one moment: its load, its clock, its memory and its heat |
| keeper | the thread of the daemon that brings all of this about ([`src/lending/`](../../src/lending/)) |

## On which computers

Windows only. On another platform the daemon has no keeper, `GET /daemon/status` carries no `lending`,
and the Config page has no card.

`STUDIO_WORKER_WSL_TOOLS=<folder>` names a folder with stand-ins called `wsl`, `sc`, `powershell` and `wevtutil`,
which are used in place of Windows' own. With it the keeper runs on every platform: that is how the
tests and the screenshots work.

## The card

Config has a card **Lend to Spinner**, applied and stored at once.

- **Lend to Spinner**: the switch, off by default. Someone at this computer turns it on; nothing else does.
- **Lender code**, with **Join**: shown while the switch is on and this computer has not joined a main.
  It is pasted with the keyboard or the field's right-click menu, as in every text field of the window.
- **Only when I'm not using this computer**: off by default. It reads the [user presence](user-presence.md).
- **State**: one line that says what it does now, or what it needs. A text that is no lender code is told there at
  once, and stays in the field.
- A button when the state asks for one: **Install** for Windows Subsystem for Linux, and, once lending is off,
  **Remove the Linux environment**.

![The card, from the lender code to a running job, and off again](../screenshots/lend-to-spinner.png)

## What it goes through

Every step looks at what is there first, so a step that is done costs a moment and a daemon that starts
again goes on where it was.

| Phase | What happens | Goes on when |
| --- | --- | --- |
| `off` | nothing; `detail` says why when it turned itself off | the switch |
| `needs_code` | waits for a lender code; `detail` says what was wrong with the last | a code |
| `joining` | redeems the code ([below](#joining)) | |
| `needs_wsl` | WSL is missing, and asks before anything is installed | **Install** |
| `installing_wsl` | `wsl --install --no-distribution`, as an administrator, which Windows asks for | |
| `needs_restart` | WSL is there, and Windows wants a restart first | the restart; the daemon starts at login |
| `fetching` | fetches the image from the main, about 200 MB; `detail` counts | |
| `importing` | `wsl --import Spinner-Lender <folder> <image> --version 2` | |
| `connecting` | the lender program starts; the first time it installs what jobs need | |
| `ready` | it waits for jobs | |
| `held_back` | it takes no jobs: the worker is paused, or this computer is in use | |
| `running` | it runs `jobs` jobs | |
| `trying_again` | a step failed; `detail` says what, and it tries again by itself | time |
| `leaving` | the program stops, and the main is told | |
| `removing` | `wsl --unregister Spinner-Lender` | |

- WSL is there when `wsl --version` answers and Windows has the `vmcompute` service (`sc query vmcompute`),
  which comes with WSL's Windows component. Neither depends on Windows' language.
- When that service is still missing after an installation, Windows needs a restart for it.
- `wsl` prints UTF-16 unless `WSL_UTF8=1` is in its environment, which is always set.
- The environment lives in `spinner-lender` in the per-user local data folder, or beside a config
  named with `--config`. No other distribution is read, changed or stopped.
- The image is deleted once it is imported. An environment someone removed by hand is made again.
- The main names its image (`ETag`), and the name is kept in `config.toml` once it is imported. Before each start of the
  program the main is asked for the image unless it still has that name (`If-None-Match`).
  When it has another, that one is fetched, the old environment goes, and the new one is imported.
  A main that is away, or that names no image, changes nothing.

## Joining

A lender code is `spinner-lend-` and the base64url of `{ "v": 1, "a": [addresses], "s": secret, "f": fingerprint }`.
Whitespace in it is dropped, for a code pasted out of a chat gathers line breaks.

- The keeper calls `POST <address>/api/swarm/lenders` with `{ secret, lender: { name, cores, memoryBytes } }`, on each
  address in turn until one answers.
- It accepts **only** a certificate whose SHA-256 is the fingerprint of the code, before a byte of the
  secret is sent. The handshake proves that the main holds that certificate's key.
- The main answers `{ ok, token, ca, main: { address, name } }`, or `{ ok: false, error }`, whose `error` is shown as it is.
- From then on only `ca` is trusted, and nothing else: no public authority, no redirect, no proxy.

What the main answered is kept in `config.toml` with this worker's other credentials (`[lending.main]`).
The token and the certificate are never in a log, nor in an answer of the local API.
The code is kept in memory only, until it is used.

## Through the studio

A code for a computer in another house is `spinner-lend-` and the base64url of
`{ "v": 2, "w": "studio", "a": [studio], "s": secret, "f": fingerprint }`.
A worker of before this way calls it a code of a newer kind, and asks to be updated first.

- The owner of the studio first allows it, on this computer's card there: **May lend to**.
  Until then the card here says so, and it goes on by itself once it is allowed.
- Every call this computer makes to the main goes by a **door** ([`src/lending/road.rs`](../../src/lending/road.rs)): a port of
  its own loopback, each connection to which is a WebSocket to the studio
  (`GET /graphics/api/workers/<id>/lending/lend`), which the studio joins with one of the main.
- **What goes along is HTTPS between this computer and the main**, with the same certificate as on the home network.
  The studio sees who calls, when, and how many bytes.
- The door opens for one step (joining, the image, leaving) and closes after it.
  The lender program opens one of its own, for it runs in the Linux environment: it hears `road` with its main.
- What opens the road is the **pass**: the hexadecimal HMAC-SHA256 of `studio-worker lending pass v1` under the hexadecimal
  SHA-256 of this worker's token in the studio. The token itself never enters the Linux environment.
- The main asks the studio-worker beside it for a pass of its own: `GET /daemon/lending/pass` of the
  [local API](../local-api.md) answers `{ studio, worker, pass }`, on every platform.
- The studio holds what is on its way, so no more than 4 MB is, that the other end has not taken (default).
- The card names the main and the way: `Ready for work from Desk, through the studio`.

## Running

The keeper starts `wsl.exe -d Spinner-Lender --cd / --exec /usr/local/sbin/spinner-lend`, without a window, and speaks to
it in lines of JSON.

- It says `{"main":{"address","ca","token","road"?}}` once, then `{"take":true}` or `{"take":false}` whenever that changes, and
  `{"stop":true}` at the end.
- It hears `{"state":"connecting"|"ready"|"running"|"refused","jobs":n,"detail"?,"started"?,"ended"?}`.
  `started` (`job`, `name`, `repository`) and `ended` (`job`, and `exitCode` or `why`) name the job that began or
  ended with that state. A program that is older than the worker leaves them out.
- It takes jobs unless the worker is [paused](pause-resume.md), or **Only when I'm not using this computer** is on and
  somebody is, or may be. A job that runs is finished either way.
- What the program says on standard error goes to `<config dir>/lender.log`, kept small like
  [`daemon.log`](daemon-and-tray.md#log-files).

How it ends says what comes next:

| It ends | The keeper |
| --- | --- |
| with 75 | starts it again at once: a newer program has taken its place |
| after it said `refused` | turns lending off and shows its `detail` |
| in any other way | starts it again after 1 s, doubling to 5 minutes, and says why |

- A program that ran for a minute has settled, and starts the wait over. So does a new wish of the person.
- A replacement that ends with 75 before it has settled counts as failing.
- The daemon's end closes the program's standard input, and so ends it: its jobs start again on the main.
  A daemon that updated itself starts the program again.
- An update waits for the jobs that run, as it does for the worker's own, and none is taken meanwhile
  ([updates](daemon-and-tray.md#updates)).

## On the Jobs page

Whoever sits at this computer sees what it runs for the main, as with every other job
([`src/lending/lent_runs.rs`](../../src/lending/lent_runs.rs)).

- A lent job has the source `spinner` and the kind `tests`. Its title is the name of the run, and it names its
  repository where another job names its model.
- It is listed as running from `started` to `ended`, so the header, the tray and Home say that this computer works.
- Exit code 0 is `Done`. Any other is `Failed` with the code, and so is a job without one, with the reason.
- A job whose program stops, for whatever reason, is `Failed`: it runs again on the main.
- It is kept in the memory of the daemon with the other jobs that are not the studio's, and gone when the daemon ends.
- Its command, its folder and its output are told to nobody here, nor to the studio.
  It does not count as a contribution to the studio.

## What the studio is told

The studio's Jobs page shows how busy each machine is, so this worker tells it what it lends.

- Of each job: its id, its name, its repository, the name of the main, when it began and ended, and its exit code or why
  it has none. There only the studio's owner reads the name, the repository and the reason; the others see "Lent run".
- It tells all that runs now, and each end once: as it connects, at every change, and each minute while a job runs.
  So the studio knows that a job is over once it is named no more, or nothing is heard for three minutes.
- After a reconnect it tells the last 32 that ended again, for a studio that was away.
- The frame is `lentRuns`, sent only to a studio whose `welcome` lists it: an older one ends the session on a frame it does
  not know.

## Awake

A computer that is asleep lends nothing, and the main does not wake it.
So Windows does not put this computer to sleep by itself for as long as it lends, and the card says so.
Its screen may go off, and whoever puts it to sleep or shuts it down does so as ever.

It may sleep again:

- once the worker is paused and no lent job runs;
- once lending is off, or waits for somebody to do something;
- once the main has been out of reach for 30 minutes. A main that restarts, a new Linux environment and an update of the
  worker all take less.

The keeper asks this of Windows with `SetThreadExecutionState` ([`src/lending/awake.rs`](../../src/lending/awake.rs)).
That holds for the thread that asked and ends with it, so a daemon that breaks keeps nothing awake.
`powercfg /requests` lists it.

## Mishaps

A computer that hangs under lent jobs cannot say so, and nobody may be there to see it.
Windows writes it down at its next start, so the worker reads that and tells the studio ([`src/lending/mishaps.rs`](../../src/lending/mishaps.rs)).
The card says that it does.

- It looks once each time the daemon starts, and only on a computer that lends and has joined a main.
- It asks `wevtutil`, which reads the System and the Application log for whoever is signed in and needs no administrator.
- It tells each mishap once: `mishaps_told` in `config.toml` is the time of the last one. The first look goes back 30 days.
- A version that looks for more, or tells more, looks back 30 days once more: `mishaps_look` is the look that was told.
- The same mishap over and over is one line, with how often and from when to when.
- With nothing to tell, and when the log cannot be read, it says that.

| Written by | Number | What happened |
| --- | --- | --- |
| `Microsoft-Windows-Kernel-Power` | 41 | Windows starts, and did not shut down before |
| `EventLog` | 6008 | the same, with the last moment Windows was alive |
| `Microsoft-Windows-WER-SystemErrorReporting` | 1001 | a blue screen |
| `Microsoft-Windows-WHEA-Logger` | 1, 17, 18, 19, 20, 46, 47 | the processor, the memory or a PCIe device reported an error |
| `Display` | 4101 | the graphics driver hung and was started again |
| `nvlddmkm` | 13, 14, 153 | NVIDIA's driver reported an error of the graphics card, or started it again |
| `Windows Error Reporting`, of a `LiveKernelEvent` alone | 1001 | a driver hung and was started again, the graphics driver above all; the code says how. `0x124` is a fatal hardware error |
| `volmgr` | 46, 161 | Windows crashed, and could not write down why |
| `disk` | 7, 11, 51, 153, 154, 157 | a disk has a bad block, reported an error, did not answer in time, or was gone |
| `storahci`, `stornvme`, `iaStorA`, `iaStorAC`, `iaStorAVC`, `iaStorVD`, `secnvme` | 11, 129 | the same, told by the driver of the disk: Windows' own, Intel's and Samsung's |

Windows sends one report of a hardware error (`0x124`) again and again, for weeks. So the studio is also told when its
dump was written, by the computer's own clock: each dump is one error, and one line. It is told once, however often Windows
reports it after that: each look reads the reports of the last 30 days, and leaves out a dump that was reported before the last look.
Its `source` says which way the error came, by Microsoft's [list](https://learn.microsoft.com/en-us/windows-hardware/drivers/debugger/bug-check-0x124---whea-uncorrectable-error):
0 is the processor, 4 is PCIe, and 7 was found at a start. For 0 the `status` is what the processor said of it.

No line of a disk is no proof of a good one: a disk that is gone takes the log with it.
So of each hang the studio is also told the last 8 things Windows wrote before it, whatever they are.
They say whether the computer slept (`Microsoft-Windows-Kernel-Power` 42), and how long it could still write.
Behind them stand the last 4 times that the screens went off or on (`Microsoft-Windows-Kernel-Power` 566), and why.
The reason is a number of Windows' [`POWER_MONITOR_REQUEST_REASON`](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/ne-wdm-power_monitor_request_reason):
12 is that nobody was there, 31 and 32 are a key and the mouse. So a hang with the screens off can be told from one with them on.

Each time the daemon starts, the studio is also told how the processor may rest (`Microsoft-Windows-Kernel-Processor-Power` 55),
of every start of Windows in the last 30 days. The firmware decides that, so a change of its `C-States` is a new line.
An `IdleStateCount` of 1 is a processor that halts and stays on, and more are ways to switch parts of it off.

What the studio is told, and nothing else of an event:

- who wrote it, its number and its time;
- what `BugcheckCode`, `param1`, `ErrorSource`, `ErrorType`, `MCABank`, `MciStat`, `SleepInProgress`,
  `SystemSleepTransitionsToOn`, `LongPowerButtonPressDetected` and `WHEABootErrorCount` hold, if it is a number, or yes or no;
- of the screens (566), what `Reason` and `NextSessionType` hold; of a driver that hung, its code (`P1`);
- of the processor (55), what `IdleStateCount`, `NominalFrequency` and `MaximumPerformancePercent` hold;
- when the power button was held (41), and when Windows was last alive (6008);
- what NVIDIA's driver says of its card (`nvlddmkm`), without the path of the card;
- of the newest 4 hardware errors that end a computer (`Microsoft-Windows-WHEA-Logger` 1, 18, 20 and 46), the record the
  hardware left, in hexadecimal. It names the part in numbers, and what they mean differs from one computer to the next,
  so it is read where it arrives. A long one comes in several lines, and at most 8,000 bytes of it.

It is a line of the worker's log with the category `mishap`, which goes the way of
[every line](../architecture/flows.md#8-log-shipping):

```text
Microsoft-Windows-Kernel-Power 41 at 2026-01-31T02:05:12Z: BugcheckCode 0, SleepInProgress 0, power button at 2026-01-31T02:04:50Z
Before it started at 2026-01-31T02:05:10Z, Windows wrote last: Service Control Manager 7040 at 2026-01-31T01:12:40Z, Microsoft-Windows-Kernel-Power 42 at 2026-01-31T01:30:02Z. Its screens changed last: at 2026-01-31T01:12:38Z (Reason 12, NextSessionType 0)
```

## Readings

A computer that hangs under load has no last words of its own, so they have to be with the studio before it hangs
([`src/lending/readings.rs`](../../src/lending/readings.rs)).

- **While a lent job runs**, and up to a minute after it, a reading every 5 seconds: the load of the processor, its real
  clock, what limits it, the memory that is free, the heat of the board where Windows knows it, and the graphics card's
  heat, power, load and clock.
- **Once each time the daemon starts, what the computer is made of**: board and firmware, processor, each memory module with
  the speed it is rated for and the one it runs at, graphics card and driver, Windows and since when it is up.
  No serial number and no name of a person or a computer is among it.
- PowerShell is asked, by classes that need no administrator and whose names are the same in every language.
  Windows tells nobody but an administrator how hot its processor is, so a processor that slows down is the only sign of that.
- When it does not work, that is told once, and nothing is asked again until the daemon starts anew.

They are lines of the worker's log with the category `reading`:

```text
memory DIMM_A1: 16 GB CMK32GX4M2D3600C18, rated 3600, runs at 3600 MT/s and 1350 mV
processor 97% at 4700 MHz, limited to 100% (flags 0), 21034 MB of memory free, board 28 C, graphics 41, 21.50 W, 0 %, 300 MHz
```

## Turning it off

The program is told to stop and has 10 seconds for it.
Then the main is told (`POST <main>/api/swarm/lending/leave`), and the token and the certificate are dropped, also when the
main cannot be reached: it then lists this computer until someone forgets it there, and the state says so.
Turning it on again takes a new code. To hold back for a while there is **Pause**.

The environment stays, up to 40 GB of it, until someone presses **Remove the Linux environment**.

## Observability

Everything logs `op="lending"` on `studio_worker::lending` with a `step`:

- `phase`: another phase, with its `detail`;
- `wish`: the person changed something;
- `joined`, `fetched`, `started`, `take`, `ended`, `left`, `removed`: a step went as it should;
- `awake`: Windows was asked to stay awake, or no longer;
- `failed`: a step did not, with the wait before the next try; `refused`: lending turned itself off.

A line names the main and never a token, a code or a certificate.

## Constants

| Name | Value | Safe range |
| --- | --- | --- |
| tick: a look at pause, presence and the switch | 1 s | 0.2 - 5 s |
| first and longest wait after a failure | 1 s, 5 min | 0.5 - 10 s, 1 - 30 min |
| settled | 60 s | 10 s - 5 min |
| stop grace | 10 s | 5 - 60 s |
| awake without the main | 30 min | 10 min - 2 h |
| `CALL_TIMEOUT` | 10 s | 5 - 60 s |
| `LOOK_BACK`: how far the first look for mishaps goes back | 30 days | 1 - 30 days |
| `MOST`: events read of one writer, the newest first | 500 | 100 - 5000 |
| `LAST_WORDS`: events told from before a hang | 8 | 3 - 20 |
| `LAST_CHANGES`: changes of the screens told from before a hang | 4 | 1 - 10 |
| `MOST_HANGS`: hangs whose last words are told, the newest first | 10 | 1 - 20 |
| `MOST_RECORDS`: hardware errors whose record is told, the newest first | 4 | 1 - 10 |
| `RECORD_LENGTH`: digits told of one record | 16,000 | 4,000 - 64,000 |
| `RECORD_LINE`: digits told in one line, which the studio keeps up to 4,000 characters of | 3,800 | 1,000 - 3,800 |
| between two readings; `AT_A_TIME`: readings by one PowerShell | 5 s; 12 | 2 - 30 s; 6 - 60 |
| `SILENCE`: how long PowerShell may say nothing | 60 s | 30 s - 5 min |
| `IMAGE_TIMEOUT` | 10 min | 5 - 30 min |

`IMAGE_TIMEOUT` is for one silence, not for the whole image: the main builds its program before it answers the first time.

## Tests

| What | Where |
| --- | --- |
| a code, whole, broken and of another kind | `src/lending/lender_code.rs` |
| the pass, and what the studio's refusals mean here | `src/lending/road.rs` |
| the secret goes to the named certificate alone; the answers of a main | `src/lending/main_link.rs` |
| what is listed of a lent job, what of one that failed, and when the studio is told what | `src/lending/lent_runs.rs` |
| what WSL says, in UTF-8 and UTF-16 | `src/lending/wsl.rs` |
| the whole way, with a main and stand-ins for Windows' programs | `tests/integration/lend_to_spinner.rs` |
| when the computer is kept awake, and that Windows is asked | `src/lending/awake.rs` |
| what is read of an event and what is not, and that Windows answers | `src/lending/mishaps.rs` |
| when a reading is taken and told, and that Windows answers | `src/lending/readings.rs` |
| the state line and the card | `src/ui/pages/lending.rs` |
