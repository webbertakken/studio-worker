# Lend to Spinner

A computer can lend its processor to a Spinner on the same network, so that its long test runs run
here instead.
studio-worker is what starts and stops that on Windows: one switch, one code to paste, and it keeps
itself up to date afterwards.

It has nothing to do with the studio. Lent jobs never pass through it, nor through this worker's own
job queue, its gate or its GPU.

## Terms

| Term | Meaning |
| --- | --- |
| main | the Spinner this computer lends to |
| lender | this computer, as the main knows it |
| lender code | what the main hands out to let one lender in: `spinner-lend-` and 30 minutes to use it |
| lender program | Spinner's own program, which takes the jobs and runs them, in a Linux environment |
| environment | the WSL distribution `Spinner-Lender`, made from an image the main serves |
| keeper | the thread of the daemon that brings all of this about ([`src/lending/`](../../src/lending/)) |

## On which computers

Windows only. On another platform the daemon has no keeper, `GET /daemon/status` carries no `lending`,
and the Config page has no card.

`STUDIO_WORKER_WSL_TOOLS=<folder>` names a folder with stand-ins called `wsl`, `sc` and `powershell`,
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

## Running

The keeper starts `wsl.exe -d Spinner-Lender --cd / --exec /usr/local/sbin/spinner-lend`, without a window, and speaks to
it in lines of JSON.

- It says `{"main":{"address","ca","token"}}` once, then `{"take":true}` or `{"take":false}` whenever that changes, and
  `{"stop":true}` at the end.
- It hears `{"state":"connecting"|"ready"|"running"|"refused","jobs":n,"detail"?}`.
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
  ([when the auto-updater checks](daemon-and-tray.md)).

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
| `IMAGE_TIMEOUT` | 10 min | 5 - 30 min |

`IMAGE_TIMEOUT` is for one silence, not for the whole image: the main builds its program before it answers the first time.

## Tests

| What | Where |
| --- | --- |
| a code, whole, broken and of another kind | `src/lending/lender_code.rs` |
| the secret goes to the named certificate alone; the answers of a main | `src/lending/main_link.rs` |
| what WSL says, in UTF-8 and UTF-16 | `src/lending/wsl.rs` |
| the whole way, with a main and stand-ins for Windows' programs | `tests/integration/lend_to_spinner.rs` |
| when the computer is kept awake, and that Windows is asked | `src/lending/awake.rs` |
| the state line and the card | `src/ui/pages/lending.rs` |
