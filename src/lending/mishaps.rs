//! What Windows wrote down of a hang, a crash or a hardware error.  A computer that hangs says
//! nothing, so at its next start its own log is the only one that knows.
//!
//! Only numbers, times and codes leave this computer, never the text of an event, but for what
//! NVIDIA's driver says of its card.
//! Rule: docs/runtime/lend-to-spinner.md, "Mishaps".

use std::fmt;
use std::path::PathBuf;

use jiff::civil::{Date, DateTime, Time};
use jiff::{tz::TimeZone, SignedDuration, Timestamp};
use quick_xml::events::{BytesStart, Event as Xml};

use super::wsl::QUESTION;
use super::{Lending, TRACE_TARGET};
use crate::moment::{to_the_millisecond, to_the_second};
use crate::process::{one_line, run};

/// NVIDIA's driver, under its own name.
const NVIDIA: &str = "nvlddmkm";
/// Who writes a mishap in Windows' System log, and under which numbers.
const MISHAPS: [(&str, &[u32]); 15] = [
    // Windows starts, and did not shut down before.
    ("Microsoft-Windows-Kernel-Power", &[41]),
    // The same, with the last moment it was alive.
    ("EventLog", &[6008]),
    // It ended with a blue screen.
    ("Microsoft-Windows-WER-SystemErrorReporting", &[1001]),
    // It crashed, and could not write down why.
    ("volmgr", &[46, 161]),
    // The processor, the memory or a PCIe device reported an error.
    (
        "Microsoft-Windows-WHEA-Logger",
        &[1, 17, 18, 19, 20, 46, 47],
    ),
    // The graphics driver hung and was started again.
    ("Display", &[4101]),
    // NVIDIA's driver reported an error of the graphics card, or started it again.
    (NVIDIA, &[13, 14, 153]),
    // A disk has a bad block, reported an error, did not answer in time, or was gone.
    ("disk", &[7, 11, 51, 153, 154, 157]),
    // The same, told by the driver of the disk: Windows' own, Intel's and Samsung's.
    ("storahci", &[129]),
    ("stornvme", &[11, 129]),
    ("iaStorA", &[129]),
    ("iaStorAC", &[129]),
    ("iaStorAVC", &[129]),
    ("iaStorVD", &[129]),
    ("secnvme", &[11, 129]),
];

/// Who reports, in Windows' Application log, that a driver hung and was started again without a word
/// in the System log: the graphics driver above all.  The code says which way it hung.
const REPORTS: &str = "Windows Error Reporting";
/// What such a report says first when no driver hung, but the hardware reported a fatal error.
/// Windows sends one report again and again, so only its dump tells one error from the next.
const HARDWARE_REPORT: &str = "code 0x124";
/// How the code begins that says when the dump of a hardware error was written.
const DUMPED: &str = "dumped at";
/// Who writes that the screens went off or on, and why, and under which number.
const SCREENS: (&str, u32) = ("Microsoft-Windows-Kernel-Power", 566);

/// Who writes at each start, for each logical processor, how it may rest and how fast it may run.
/// The firmware decides that, so a changed setting shows here.
const PROCESSOR: (&str, &[u32]) = ("Microsoft-Windows-Kernel-Processor-Power", &[55]);

/// Raised with every change of what is looked for or told: the next look then goes back all of
/// [`LOOK_BACK`] again.
const LOOK: u32 = 5;
/// How far such a first look goes back.  Safe range 1..=30 days.
const LOOK_BACK: SignedDuration = SignedDuration::from_hours(30 * 24);
/// How many events of one writer are read, the newest first: a failing part writes thousands.
/// Safe range 100..=5000.
const MOST: usize = 500;
/// How many of the events before a hang are told.  Safe range 3..=20.
const LAST_WORDS: usize = 8;
/// How many changes of the screens before a hang are told.  Safe range 1..=10.
const LAST_CHANGES: usize = 4;
/// Of how many hangs the last words are told, the newest first.  Safe range 1..=20.
const MOST_HANGS: usize = 10;

/// The hardware errors that end a computer.  Their records are told whole: the numbers in them name
/// the part, and what they mean differs from one computer to the next.
const FATAL: [u32; 4] = [1, 18, 20, 46];
/// Of how many of those the record is told, the newest first.  Safe range 1..=10.
const MOST_RECORDS: usize = 4;
/// How much of a record is told, in hexadecimal digits.  Safe range 4,000..=64,000.
const RECORD_LENGTH: usize = 16_000;
/// How much of it goes in one line.  With the words before it, a line stays within the 4,000
/// characters that the studio keeps of a message.  Safe range 1,000..=3,800, in whole bytes.
const RECORD_LINE: usize = 3_800;

/// The fields of an event that hold a code.  No other is read, but for the two times below.
const CODES: [&str; 15] = [
    "BugcheckCode",
    // Whether it was falling asleep or waking up, and how often it had woken since it started.
    "SleepInProgress",
    "SystemSleepTransitionsToOn",
    // Whether somebody held the power button until it went off.
    "LongPowerButtonPressDetected",
    "WHEABootErrorCount",
    "ErrorSource",
    "ErrorType",
    "MCABank",
    "MciStat",
    // The code of a blue screen, with its parameters behind it.
    "param1",
    // Why the screens went off or on (Windows' `POWER_MONITOR_REQUEST_REASON`: 12 is that nobody
    // was there, 31 and 32 are a key and the mouse), and what came of it.
    "Reason",
    "NextSessionType",
    // In how many ways the processor may rest: 1 is that it halts and stays on. And its clock in
    // MHz, with how far over that it may go.
    "IdleStateCount",
    "NominalFrequency",
    "MaximumPerformancePercent",
];

/// Windows' System and Application logs, which whoever is signed in may read.
#[derive(Debug, Clone)]
pub struct WindowsLog {
    wevtutil: PathBuf,
}

/// One kind of mishap, however often it came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mishap {
    writer: String,
    number: u32,
    codes: Vec<String>,
    /// What the hardware left of an error, in hexadecimal.
    record: Option<String>,
    first: Timestamp,
    last: Timestamp,
    times: usize,
}

impl Mishap {
    /// Whether both report one hardware error, which only its dump can tell.
    fn is_same_dump(&self, other: &Self) -> bool {
        self.codes == other.codes && self.codes.iter().any(|code| code.starts_with(DUMPED))
    }
}

impl fmt::Display for Mishap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.writer, self.number)?;
        match self.times {
            1 => write!(f, " at {}", to_the_second(self.last))?,
            times => write!(
                f,
                ", {times} times from {} to {}",
                to_the_second(self.first),
                to_the_second(self.last)
            )?,
        }
        if !self.codes.is_empty() {
            write!(f, ": {}", self.codes.join(", "))?;
        }
        Ok(())
    }
}

/// What Windows wrote just before a hang: whether it slept, and how long it could still write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastWords {
    /// When Windows started after it.
    start: Timestamp,
    /// The newest first.
    events: Vec<Mishap>,
    /// When the screens went off or on before it, the newest first.
    screens: Vec<Mishap>,
}

impl fmt::Display for LastWords {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let start = to_the_second(self.start);
        let words: Vec<_> = self
            .events
            .iter()
            .rev()
            .map(|event| {
                format!(
                    "{} {} at {}",
                    event.writer,
                    event.number,
                    to_the_second(event.last)
                )
            })
            .collect();
        let words = words.join(", ");
        write!(
            f,
            "Before it started at {start}, Windows wrote last: {words}"
        )?;
        if self.screens.is_empty() {
            return Ok(());
        }
        let changes: Vec<_> = self
            .screens
            .iter()
            .rev()
            .map(|change| {
                format!(
                    "at {} ({})",
                    to_the_second(change.last),
                    change.codes.join(", ")
                )
            })
            .collect();
        write!(f, ". Its screens changed last: {}", changes.join(", "))
    }
}

/// Tell the studio, by `tell` with a level and a line, what Windows wrote down since it was told
/// last.
pub fn tell_the_studio(lending: &Lending, log: &WindowsLog, tell: &dyn Fn(&str, &str)) {
    let earliest = Timestamp::now() - LOOK_BACK;
    let kept = lending.kept();
    let after = kept
        .mishaps_told
        .filter(|_| kept.mishaps_look == LOOK)
        .map_or(earliest, |told| told.max(earliest));
    let found = match log.mishaps_after(after) {
        Ok(found) => found,
        Err(why) => return tell("warn", &format!("Windows' log could not be read: {why}")),
    };
    match log.processor_since(earliest) {
        Ok(starts) => {
            for start in starts {
                tell("info", &start.to_string());
            }
        }
        Err(why) => tell(
            "warn",
            &format!("How the processor may rest could not be read: {why}"),
        ),
    }
    let Some(newest) = found.iter().map(|mishap| mishap.last).max() else {
        let since = to_the_second(after);
        return tell(
            "info",
            &format!("Windows wrote down no hang and no hardware error since {since}"),
        );
    };
    let starts = starts_after_a_hang(&found);
    let records = records(&found);
    for mishap in kinds(found) {
        tell("warn", &mishap.to_string());
    }
    for line in records {
        tell("info", &line);
    }
    for start in starts {
        match log.last_words(start) {
            Ok(words) => tell("info", &words.to_string()),
            Err(why) => {
                let start = to_the_second(start);
                tell(
                    "warn",
                    &format!("Nothing is known of before {start}: {why}"),
                );
            }
        }
    }
    let told = lending.keep(|kept| {
        kept.mishaps_told = Some(newest);
        kept.mishaps_look = LOOK;
    });
    if let Err(why) = told {
        tracing::warn!(target: TRACE_TARGET, op = "lending", step = "failed", error = %why, "the studio will be told of the same mishaps again");
    }
}

impl WindowsLog {
    pub fn new(wevtutil: PathBuf) -> Self {
        Self { wevtutil }
    }

    /// Every mishap after `after`, each by itself, but for a hardware error that Windows had
    /// reported by then and reports again.
    pub fn mishaps_after(&self, after: Timestamp) -> Result<Vec<Mishap>, String> {
        let mut found = self.read(&MISHAPS, after)?;
        // Only the reports before `after` tell which errors were known by then.
        let earliest = after.min(Timestamp::now() - LOOK_BACK);
        let reported = question(REPORTS, &[1001], earliest);
        let reports = format!("*[System[{reported}] and EventData[Data='LiveKernelEvent']]");
        let (known, mut new): (Vec<_>, Vec<_>) = self
            .ask("Application", MOST, &reports)?
            .into_iter()
            .partition(|report| report.last <= after);
        new.retain(|report| !known.iter().any(|known| report.is_same_dump(known)));
        found.extend(new);
        Ok(found)
    }

    /// How the processor might rest at each start after `after`: one line for each setting it had.
    pub fn processor_since(&self, after: Timestamp) -> Result<Vec<Mishap>, String> {
        Ok(kinds(self.read(&[PROCESSOR], after)?))
    }

    /// What Windows wrote last before the start that noticed a hang at `noticed`.
    pub fn last_words(&self, noticed: Timestamp) -> Result<LastWords, String> {
        let first_of_a_start =
            "Provider[@Name='Microsoft-Windows-Kernel-General'] and (EventID=12)";
        // The question is asked in milliseconds.
        let until = to_the_millisecond(noticed + SignedDuration::from_millis(1));
        let started = self.newest(
            1,
            &format!("{first_of_a_start} and TimeCreated[@SystemTime<='{until}']"),
        )?;
        let start = started.first().ok_or("its start is not in the log")?.last;
        let events = self.newest(
            LAST_WORDS,
            &format!("TimeCreated[@SystemTime<'{}']", to_the_millisecond(start)),
        )?;
        if events.is_empty() {
            return Err("the log begins there".into());
        }
        let (writer, number) = SCREENS;
        let screens = self.newest(
            LAST_CHANGES,
            &format!(
                "Provider[@Name='{writer}'] and (EventID={number}) and TimeCreated[@SystemTime<'{}']",
                to_the_millisecond(start)
            ),
        )?;
        Ok(LastWords {
            start,
            events,
            screens,
        })
    }

    fn read(&self, sought: &[(&str, &[u32])], after: Timestamp) -> Result<Vec<Mishap>, String> {
        let mut found = Vec::new();
        for (writer, numbers) in sought {
            found.extend(self.newest(MOST, &question(writer, numbers, after))?);
        }
        // The question is asked in milliseconds.
        found.retain(|event| event.last > after);
        Ok(found)
    }

    /// The newest `most` events of the System log that fit `question`, the newest first.
    fn newest(&self, most: usize, question: &str) -> Result<Vec<Mishap>, String> {
        self.ask("System", most, &format!("*[System[{question}]]"))
    }

    fn ask(&self, log: &str, most: usize, question: &str) -> Result<Vec<Mishap>, String> {
        let mut command = crate::process::command(&self.wevtutil);
        command
            .args(["qe", log, "/rd:true", "/f:xml", "/e:Events"])
            .arg(format!("/c:{most}"))
            .arg(format!("/q:{question}"));
        events_in(&run(command, QUESTION)?)
    }
}

/// In the XPath that Windows' log is asked in.
fn question(writer: &str, numbers: &[u32], after: Timestamp) -> String {
    let numbers: Vec<_> = numbers.iter().map(|n| format!("EventID={n}")).collect();
    format!(
        "Provider[@Name='{writer}'] and ({}) and TimeCreated[@SystemTime>='{}']",
        numbers.join(" or "),
        to_the_millisecond(after)
    )
}

/// When Windows noticed that it had not shut down, the newest first.
fn starts_after_a_hang(events: &[Mishap]) -> Vec<Timestamp> {
    let mut starts: Vec<_> = events
        .iter()
        .filter(|event| event.number == 41)
        .map(|event| event.last)
        .collect();
    starts.sort_unstable_by(|one, other| other.cmp(one));
    starts.truncate(MOST_HANGS);
    starts
}

/// The records of the newest fatal errors, each in as many lines as it needs.
fn records(events: &[Mishap]) -> Vec<String> {
    let mut fatal: Vec<_> = events
        .iter()
        .filter(|event| FATAL.contains(&event.number))
        .filter_map(|event| Some((event, event.record.as_deref()?)))
        .collect();
    fatal.sort_by_key(|(event, _)| std::cmp::Reverse(event.last));
    fatal.truncate(MOST_RECORDS);
    let lines_of = |(event, record): (&Mishap, &str)| {
        let told = &record[..record.len().min(RECORD_LENGTH)];
        let parts = told.len().div_ceil(RECORD_LINE);
        let of = format!(
            "The record of {} {} at {}, {} bytes",
            event.writer,
            event.number,
            to_the_second(event.last),
            record.len() / 2
        );
        (0..parts)
            .map(|part| {
                let from = part * RECORD_LINE;
                let digits = &told[from..told.len().min(from + RECORD_LINE)];
                format!("{of}, part {} of {parts}: {digits}", part + 1)
            })
            .collect::<Vec<_>>()
    };
    fatal.into_iter().flat_map(lines_of).collect()
}

/// Every event in what `wevtutil` printed, each as a mishap that came once.
fn events_in(xml: &str) -> Result<Vec<Mishap>, String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut events = Vec::new();
    let mut event = Noted::default();
    // The element, or the name it has, whose text comes next.
    let mut field = String::new();
    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Xml::Start(tag) | Xml::Empty(tag) => match tag.local_name().as_ref() {
                "Event" => event = Noted::default(),
                "Provider" => event.writer = attribute(&tag, "Name").unwrap_or_default(),
                "TimeCreated" => event.at = attribute(&tag, "SystemTime"),
                "Data" => field = attribute(&tag, "Name").unwrap_or_default(),
                name => name.clone_into(&mut field),
            },
            Xml::Text(text) => event.note(&field, text.trim()),
            Xml::End(tag) if tag.local_name().as_ref() == "Event" => {
                events.push(std::mem::take(&mut event).mishap()?);
            }
            Xml::Eof => return Ok(events),
            _ => {}
        }
    }
}

fn attribute(tag: &BytesStart<'_>, name: &str) -> Option<String> {
    let found = tag.try_get_attribute(name).ok()??;
    Some(found.value.into_owned())
}

/// What is kept of an event while it is read.
#[derive(Default)]
struct Noted {
    writer: String,
    number: u32,
    at: Option<String>,
    codes: Vec<String>,
    record: Option<String>,
}

impl Noted {
    fn note(&mut self, field: &str, text: &str) {
        match field {
            "EventID" => self.number = text.parse().unwrap_or_default(),
            "PowerButtonTimestamp" => self.note_time("power button", file_time(text)),
            "Binary" if self.writer == "EventLog" => {
                self.note_time("last alive", last_alive(text));
            }
            "RawData" if is_hexadecimal(text) => self.record = Some(text.into()),
            // The path of the card is the first, and says nothing.
            "" if self.writer == NVIDIA && !text.is_empty() && !text.starts_with('\\') => {
                self.codes.push(one_line(text));
            }
            "P1" if self.writer == REPORTS && is_hexadecimal(text) => {
                self.codes.push(format!("code 0x{text}"));
            }
            // Which way the error came (0 is the processor, 4 is PCIe, 7 is told at a start), and the
            // two halves of what the processor said of it.
            "P2" | "P4" | "P5" if self.is_hardware_report() && is_hexadecimal(text) => {
                match (field, self.codes.last_mut()) {
                    ("P2", _) => self.codes.push(format!("source 0x{text}")),
                    ("P4", _) => self.codes.push(format!("status 0x{text}")),
                    (_, Some(status)) => status.push_str(&format!(" and 0x{text}")),
                    _ => {}
                }
            }
            "AttachedFiles" if self.is_hardware_report() => {
                self.codes.extend(dumped(text).map(|at| {
                    let at = at.strftime("%Y-%m-%d %H:%M");
                    format!("{DUMPED} {at} by its own clock")
                }));
            }
            "Reason" | "NextSessionType" if (self.writer.as_str(), self.number) != SCREENS => {}
            _ if CODES.contains(&field) => {
                let code = text.split(' ').next().filter(|code| is_code(code));
                self.codes
                    .extend(code.map(|code| format!("{field} {code}")));
            }
            _ => {}
        }
    }

    fn is_hardware_report(&self) -> bool {
        self.writer == REPORTS
            && self
                .codes
                .first()
                .is_some_and(|code| code == HARDWARE_REPORT)
    }

    fn note_time(&mut self, what: &str, at: Option<Timestamp>) {
        self.codes
            .extend(at.map(|at| format!("{what} at {}", to_the_second(at))));
    }

    fn mishap(self) -> Result<Mishap, String> {
        let at = self.at.unwrap_or_default();
        let at = at
            .parse()
            .map_err(|e| format!("an event has no time ({at:?}): {e}"))?;
        Ok(Mishap {
            writer: self.writer,
            number: self.number,
            codes: self.codes,
            record: self.record,
            first: at,
            last: at,
            times: 1,
        })
    }
}

fn is_hexadecimal(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|digit| digit.is_ascii_hexdigit())
}

/// Yes or no, or a number: decimal, or hexadecimal behind `0x`, and no longer than 64 bits are.
fn is_code(text: &str) -> bool {
    match text.strip_prefix("0x") {
        Some(digits) => u64::from_str_radix(digits, 16).is_ok(),
        None => text.parse::<u64>().is_ok() || text.parse::<bool>().is_ok(),
    }
}

/// When the dump among `files` was written, which Windows puts in its name: `WHEA-20261228-0410.dmp`.
fn dumped(files: &str) -> Option<DateTime> {
    const MOMENT: &str = "20261228-0410";
    let (dump, _) = files.split_once(".dmp")?;
    let moment = dump.get(dump.len().checked_sub(MOMENT.len())?..)?;
    DateTime::strptime("%Y%m%d-%H%M", moment).ok()
}

/// A time as Windows counts it, in units of 100 ns since 1601.  Zero is none.
fn file_time(text: &str) -> Option<Timestamp> {
    const SECONDS_UNTIL_1970: i64 = 11_644_473_600;
    let units = text.parse::<i64>().ok().filter(|units| *units > 0)?;
    Timestamp::from_second(units / 10_000_000 - SECONDS_UNTIL_1970).ok()
}

/// The second of the two times in event 6008, the one in UTC: year, month, day of the week, day,
/// hour, minute, second and millisecond, two bytes each.
fn last_alive(hexadecimal: &str) -> Option<Timestamp> {
    let part = |index: usize| {
        let bytes = hexadecimal.get(32 + index * 4..36 + index * 4)?;
        let number = u16::from_str_radix(bytes, 16).ok()?.swap_bytes();
        i16::try_from(number).ok()
    };
    let small = |index| i8::try_from(part(index)?).ok();
    let date = Date::new(part(0)?, small(1)?, small(3)?).ok()?;
    let time = Time::new(small(4)?, small(5)?, small(6)?, 0).ok()?;
    TimeZone::UTC.to_timestamp(date.to_datetime(time)).ok()
}

/// The events of one kind as one, in the order in which the first of each came.
fn kinds(mut events: Vec<Mishap>) -> Vec<Mishap> {
    events.sort_by_key(|event| event.first);
    let mut kinds: Vec<Mishap> = Vec::new();
    for event in events {
        let same = |kind: &&mut Mishap| {
            (&kind.writer, kind.number, &kind.codes) == (&event.writer, event.number, &event.codes)
        };
        match kinds.iter_mut().find(same) {
            Some(kind) => {
                kind.last = event.last;
                kind.times += 1;
            }
            None => kinds.push(event),
        }
    }
    kinds
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As `wevtutil` prints them, one to a line.
    const HUNG: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-Kernel-Power' Guid='{331c3b3a-2005-44c2-ac5e-77220c37d6b4}'/><EventID>41</EventID><Version>8</Version><Level>1</Level><Task>63</Task><Opcode>0</Opcode><Keywords>0x8000400000000002</Keywords><TimeCreated SystemTime='2026-12-26T02:05:12.1234567Z'/><EventRecordID>4242</EventRecordID><Correlation/><Execution ProcessID='4' ThreadID='8'/><Channel>System</Channel><Computer>GUEST-PC</Computer><Security UserID='S-1-5-18'/></System><EventData><Data Name='BugcheckCode'>0</Data><Data Name='BugcheckParameter1'>0x7ff</Data><Data Name='SleepInProgress'>0</Data><Data Name='PowerButtonTimestamp'>131728546170882432</Data><Data Name='BootAppStatus'>0</Data></EventData></Event>";
    const LAST_ALIVE: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='EventLog'/><EventID Qualifiers='32768'>6008</EventID><Level>2</Level><TimeCreated SystemTime='2024-09-05T02:18:31.1043333Z'/><Computer>GUEST-PC</Computer><Security/></System><EventData><Data>10:16:20 PM</Data><Data>\u{200e}9/\u{200e}4/\u{200e}2024</Data><Data></Data><Data></Data><Data>712223</Data><Data></Data><Data></Data><Binary>E8070900030004001600100014007003E80709000400050002001000140070033C0000003C000000000000000000000000000000000000000100000000000000</Binary></EventData></Event>";
    const BLUE_SCREEN: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-WER-SystemErrorReporting' Guid='{abce23e7-de45-4366-8631-84fa6c525952}' EventSourceName='BugCheck'/><EventID Qualifiers='16384'>1001</EventID><TimeCreated SystemTime='2026-12-24T10:00:00.0000000Z'/><Computer>GUEST-PC</Computer></System><EventData><Data Name='param1'>0x00000124 (0x0000000000000000, 0xffffbb072f3c18f8, 0x0, 0x0)</Data><Data Name='param2'>C:\\Users\\Someone\\MEMORY.DMP</Data><Data Name='param3'>43576c62-3a70-4361-81b3-ce8ec3902f11</Data></EventData></Event>";

    /// The fields of Windows 11 behind those of `HUNG`.
    const NEWER: &str = "<Data Name='SystemSleepTransitionsToOn'>3</Data><Data Name='BugcheckInfoFromEFI'>false</Data><Data Name='LongPowerButtonPressDetected'>true</Data><Data Name='LidState'>3</Data><Data Name='WHEABootErrorCount'>2</Data>";

    fn hardware(at: &str, status: &str) -> String {
        format!("<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-WHEA-Logger' Guid='{{c26c4f3c-3f66-4e99-8f8a-39405cfed220}}'/><EventID>19</EventID><TimeCreated SystemTime='{at}'/><Computer>GUEST-PC</Computer></System><EventData><Data Name='ErrorSource'>1</Data><Data Name='ApicId'>6</Data><Data Name='MCABank'>0</Data><Data Name='MciStat'>{status}</Data><Data Name='ErrorType'>Someone's words</Data><Data Name='Length'>936</Data><Data Name='RawData'>435045521002</Data></EventData></Event>")
    }

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn told(events: &[&str]) -> Vec<String> {
        let xml = format!("<Events>{}</Events>", events.join("\r\n"));
        kinds(events_in(&xml).unwrap())
            .iter()
            .map(Mishap::to_string)
            .collect()
    }

    #[test]
    fn a_hang_that_the_power_button_ended_tells_when() {
        assert_eq!(
            told(&[HUNG]),
            [
                "Microsoft-Windows-Kernel-Power 41 at 2026-12-26T02:05:12Z: BugcheckCode 0, \
              SleepInProgress 0, power button at 2018-06-07T14:16:57Z"
            ]
        );
        let untouched = HUNG.replace("131728546170882432", "0");
        assert_eq!(
            told(&[&untouched]),
            [
                "Microsoft-Windows-Kernel-Power 41 at 2026-12-26T02:05:12Z: BugcheckCode 0, \
              SleepInProgress 0"
            ]
        );
    }

    #[test]
    fn a_hang_tells_of_sleep_of_hardware_errors_and_of_a_long_press() {
        let newer = HUNG
            .replace("131728546170882432", "0")
            .replace("</EventData>", &format!("{NEWER}</EventData>"));
        assert_eq!(
            told(&[&newer]),
            [
                "Microsoft-Windows-Kernel-Power 41 at 2026-12-26T02:05:12Z: BugcheckCode 0, \
              SleepInProgress 0, SystemSleepTransitionsToOn 3, LongPowerButtonPressDetected true, \
              WHEABootErrorCount 2"
            ]
        );
    }

    #[test]
    fn every_start_after_a_hang_is_known_the_newest_first() {
        let earlier = HUNG.replace("2026-12-26T02", "2026-12-24T02");
        let xml = format!("<Events>{earlier}{LAST_ALIVE}{HUNG}</Events>");
        assert_eq!(
            starts_after_a_hang(&events_in(&xml).unwrap()),
            [
                at("2026-12-26T02:05:12.1234567Z"),
                at("2026-12-24T02:05:12.1234567Z")
            ]
        );
    }

    #[test]
    fn the_last_words_are_told_in_the_order_of_time_without_their_text() {
        let slept = HUNG.replace(">41<", ">42<").replace("02:05:12", "01:02:03");
        let xml = format!("<Events>{slept}{BLUE_SCREEN}</Events>");
        let words = LastWords {
            start: at("2026-12-26T02:05:10Z"),
            events: events_in(&xml).unwrap(),
            screens: Vec::new(),
        };
        assert_eq!(
            words.to_string(),
            "Before it started at 2026-12-26T02:05:10Z, Windows wrote last: \
             Microsoft-Windows-WER-SystemErrorReporting 1001 at 2026-12-24T10:00:00Z, \
             Microsoft-Windows-Kernel-Power 42 at 2026-12-26T01:02:03Z"
        );
    }

    fn screens(at: &str, reason: &str) -> String {
        format!("<Event><System><Provider Name='Microsoft-Windows-Kernel-Power'/><EventID>566</EventID><TimeCreated SystemTime='{at}'/></System><EventData><Data Name='BootId'>47</Data><Data Name='Reason'>{reason}</Data><Data Name='PreviousSessionType'>1</Data><Data Name='NextSessionType'>0</Data><Data Name='MonitorReason'>{reason}</Data></EventData></Event>")
    }

    #[test]
    fn the_last_words_say_when_the_screens_changed_and_why() {
        let changes = [
            screens("2026-12-28T00:59:24Z", "12"),
            screens("2026-12-27T23:59:02Z", "32"),
        ];
        let words = LastWords {
            start: at("2026-12-28T03:09:50Z"),
            events: events_in(&format!("<Events>{BLUE_SCREEN}</Events>")).unwrap(),
            screens: events_in(&format!("<Events>{}</Events>", changes.concat())).unwrap(),
        };
        assert_eq!(
            words.to_string(),
            "Before it started at 2026-12-28T03:09:50Z, Windows wrote last: \
             Microsoft-Windows-WER-SystemErrorReporting 1001 at 2026-12-24T10:00:00Z. \
             Its screens changed last: at 2026-12-27T23:59:02Z (Reason 32, NextSessionType 0), \
             at 2026-12-28T00:59:24Z (Reason 12, NextSessionType 0)"
        );
    }

    /// One logical processor as a start of Windows found it.
    fn processor(at: &str, number: u32, idle_states: u32) -> String {
        format!("<Event><System><Provider Name='Microsoft-Windows-Kernel-Processor-Power'/><EventID>55</EventID><TimeCreated SystemTime='{at}'/></System><EventData><Data Name='Group'>0</Data><Data Name='Number'>{number}</Data><Data Name='IdleStateCount'>{idle_states}</Data><Data Name='IdleImplementation'>1</Data><Data Name='NominalFrequency'>3600</Data><Data Name='MaximumPerformancePercent'>100</Data><Data Name='MinimumPerformancePercent'>22</Data></EventData></Event>")
    }

    #[test]
    fn a_processor_that_may_no_longer_sleep_deeply_is_a_line_of_its_own() {
        assert_eq!(
            told(&[
                &processor("2026-12-28T21:31:50Z", 0, 3),
                &processor("2026-12-28T21:31:50Z", 1, 3),
                &processor("2026-12-30T00:17:25Z", 0, 3),
                &processor("2026-12-30T17:24:17Z", 0, 1),
            ]),
            [
                "Microsoft-Windows-Kernel-Processor-Power 55, 3 times from 2026-12-28T21:31:50Z to \
                 2026-12-30T00:17:25Z: IdleStateCount 3, NominalFrequency 3600, \
                 MaximumPerformancePercent 100",
                "Microsoft-Windows-Kernel-Processor-Power 55 at 2026-12-30T17:24:17Z: \
                 IdleStateCount 1, NominalFrequency 3600, MaximumPerformancePercent 100",
            ]
        );
    }

    #[test]
    fn the_reason_of_any_other_event_is_not_told() {
        let other = screens("2026-12-28T00:59:24Z", "12").replace(">566<", ">109<");
        assert_eq!(
            told(&[&other]),
            ["Microsoft-Windows-Kernel-Power 109 at 2026-12-28T00:59:24Z"]
        );
    }

    #[test]
    fn a_part_that_hung_and_was_started_again_tells_its_code_alone() {
        let report = "<Event><System><Provider Name='Windows Error Reporting' Guid='{0ead09bd-2157-539a-8d6d-c87f95b64d70}'/><EventID>1001</EventID><TimeCreated SystemTime='2025-08-31T22:29:51.0375554Z'/></System><EventData><Data Name='Bucket'></Data><Data Name='BucketType'>0</Data><Data Name='EventName'>LiveKernelEvent</Data><Data Name='CabId'>0</Data><Data Name='P1'>1b8</Data><Data Name='P2'>ffff8507af98e010</Data><Data Name='AttachedFiles'>C:\\Users\\Someone\\WATCHDOG.dmp</Data></EventData></Event>";
        assert_eq!(
            told(&[report]),
            ["Windows Error Reporting 1001 at 2025-08-31T22:29:51Z: code 0x1b8"]
        );
        let program = report.replace(">1b8<", ">someone.exe<");
        assert_eq!(
            told(&[&program]),
            ["Windows Error Reporting 1001 at 2025-08-31T22:29:51Z"]
        );
    }

    /// A fatal hardware error that Windows reports, with whatever `files` it attached.
    fn hardware_report(at: &str, source: &str, files: &str) -> String {
        format!("<Event><System><Provider Name='Windows Error Reporting'/><EventID>1001</EventID><TimeCreated SystemTime='{at}'/></System><EventData><Data Name='EventName'>LiveKernelEvent</Data><Data Name='P1'>124</Data><Data Name='P2'>{source}</Data><Data Name='P3'>ffff8507af98e010</Data><Data Name='P4'>be000000</Data><Data Name='P5'>800400</Data><Data Name='P6'>10_0_26300</Data><Data Name='AttachedFiles'>{files}</Data></EventData></Event>")
    }

    #[test]
    fn a_report_of_a_hardware_error_says_which_way_it_came_and_when_it_was_dumped() {
        let files = "\n\\\\?\\C:\\WINDOWS\\LiveKernelReports\\WHEA\\WHEA-20260912-1412.dmp\n\\\\?\\C:\\Users\\Someone\\WER-1-0.sysdata.xml";
        let told_of = "code 0x124, source 0x0, status 0xbe000000 and 0x800400";
        assert_eq!(
            told(&[&hardware_report("2026-11-30T04:45:25Z", "0", files)]),
            [format!(
                "Windows Error Reporting 1001 at 2026-11-30T04:45:25Z: {told_of}, \
                 dumped at 2026-09-12 14:12 by its own clock"
            )]
        );
        for unknown in ["", "C:\\Users\\Someone\\é.dmp", "WHEA-20269912-1412.dmp"] {
            assert_eq!(
                told(&[&hardware_report("2026-11-30T04:45:25Z", "0", unknown)]),
                [format!(
                    "Windows Error Reporting 1001 at 2026-11-30T04:45:25Z: {told_of}"
                )]
            );
        }
    }

    #[test]
    fn a_hardware_error_that_is_reported_again_and_again_is_one_line() {
        let report =
            |at: &str, dump: &str| hardware_report(at, "7", &format!("C:\\WHEA\\WHEA-{dump}.dmp"));
        let told_of = "code 0x124, source 0x7, status 0xbe000000 and 0x800400, dumped at";
        assert_eq!(
            told(&[
                &report("2026-12-01T10:00:00Z", "20260912-1412"),
                &report("2026-12-02T10:00:00Z", "20261228-0410"),
                &report("2026-12-03T10:00:00Z", "20260912-1412"),
            ]),
            [
                format!(
                    "Windows Error Reporting 1001, 2 times from 2026-12-01T10:00:00Z to \
                     2026-12-03T10:00:00Z: {told_of} 2026-09-12 14:12 by its own clock"
                ),
                format!(
                    "Windows Error Reporting 1001 at 2026-12-02T10:00:00Z: {told_of} \
                     2026-12-28 04:10 by its own clock"
                ),
            ]
        );
    }

    #[test]
    fn the_last_moment_windows_was_alive_is_told_in_utc() {
        assert_eq!(
            told(&[LAST_ALIVE]),
            ["EventLog 6008 at 2024-09-05T02:18:31Z: last alive at 2024-09-05T02:16:20Z"]
        );
        let without = LAST_ALIVE.replace("E807", "");
        assert_eq!(told(&[&without]), ["EventLog 6008 at 2024-09-05T02:18:31Z"]);
    }

    #[test]
    fn no_word_of_an_event_is_told_but_its_codes() {
        assert_eq!(
            told(&[BLUE_SCREEN]),
            [
                "Microsoft-Windows-WER-SystemErrorReporting 1001 at 2026-12-24T10:00:00Z: \
              param1 0x00000124"
            ]
        );
        assert_eq!(
            told(&[&hardware("2026-12-24T10:00:00Z", "0x90000040000f0005")]),
            ["Microsoft-Windows-WHEA-Logger 19 at 2026-12-24T10:00:00Z: ErrorSource 1, MCABank 0, \
              MciStat 0x90000040000f0005"]
        );
    }

    #[test]
    fn what_nvidias_driver_says_of_the_card_is_told_and_not_where_it_is() {
        let said = "<Event><System><Provider Name='nvlddmkm'/><EventID Qualifiers='49322'>14</EventID><TimeCreated SystemTime='2026-12-28T22:25:28Z'/></System><EventData><Data>\\Device\\Video3</Data><Data>Graphics Exception: ESR 0x404600=0x80000002</Data><Binary>0000</Binary></EventData></Event>";
        assert_eq!(
            told(&[said]),
            ["nvlddmkm 14 at 2026-12-28T22:25:28Z: Graphics Exception: ESR 0x404600=0x80000002"]
        );
    }

    #[test]
    fn the_record_of_a_fatal_error_is_told_whole_the_newest_first() {
        let fatal = |at: &str, record: &str| {
            hardware(at, "0x9")
                .replace(">19<", ">1<")
                .replace("435045521002", record)
        };
        let long = "4350".repeat(RECORD_LINE / 4) + "ab";
        let xml = [
            hardware("2026-12-24T12:00:00Z", "0x9"),
            fatal("2026-12-24T10:00:00Z", "43504552"),
            fatal("2026-12-24T11:00:00Z", &long),
            fatal("2026-12-24T11:30:00Z", "Someone's words"),
        ];
        let events = events_in(&format!("<Events>{}</Events>", xml.concat())).unwrap();
        let of = "The record of Microsoft-Windows-WHEA-Logger 1 at 2026-12-24T1";
        assert_eq!(
            records(&events),
            [
                format!(
                    "{of}1:00:00Z, 1901 bytes, part 1 of 2: {}",
                    &long[..RECORD_LINE]
                ),
                format!("{of}1:00:00Z, 1901 bytes, part 2 of 2: ab"),
                format!("{of}0:00:00Z, 4 bytes, part 1 of 1: 43504552"),
            ]
        );
    }

    #[test]
    fn of_many_and_long_records_the_most_are_told() {
        let long = "00".repeat(RECORD_LENGTH);
        let xml: String = (0..=MOST_RECORDS)
            .map(|hour| {
                hardware(&format!("2026-12-24T1{hour}:00:00Z"), "0x9")
                    .replace(">19<", ">18<")
                    .replace("435045521002", &long)
            })
            .collect();
        let told = records(&events_in(&format!("<Events>{xml}</Events>")).unwrap());
        assert_eq!(
            told.len(),
            MOST_RECORDS * RECORD_LENGTH.div_ceil(RECORD_LINE)
        );
        let kept_by_the_studio = 4_000;
        assert!(told.iter().all(|line| line.len() <= kept_by_the_studio));
        assert!(told.iter().all(|line| !line.contains("T10:")), "the oldest");
    }

    #[test]
    fn the_same_mishap_over_and_over_is_told_once_in_the_order_of_time() {
        let same = |at| hardware(at, "0x9");
        let events = [
            same("2026-12-24T12:00:00Z"),
            hardware("2026-12-24T11:30:00Z", "0x8"),
            same("2026-12-24T11:00:00Z"),
            same("2026-12-24T10:00:00Z"),
        ];
        assert_eq!(
            told(&events.each_ref().map(String::as_str)),
            [
                "Microsoft-Windows-WHEA-Logger 19, 3 times from 2026-12-24T10:00:00Z to \
                 2026-12-24T12:00:00Z: ErrorSource 1, MCABank 0, MciStat 0x9",
                "Microsoft-Windows-WHEA-Logger 19 at 2026-12-24T11:30:00Z: ErrorSource 1, \
                 MCABank 0, MciStat 0x8"
            ]
        );
    }

    #[test]
    fn a_log_that_makes_no_sense_is_an_error_and_an_empty_one_is_not() {
        assert_eq!(events_in("<Events></Events>").unwrap().len(), 0);
        assert_eq!(events_in("").unwrap().len(), 0);
        for broken in [
            "<Events><Event></Events>",
            &HUNG.replace("SystemTime", "Elsewhen"),
            &HUNG.replace("2026-12-26T02", "yesterday"),
        ] {
            assert!(events_in(broken).is_err(), "{broken}");
        }
    }

    #[test]
    fn each_writer_is_asked_for_its_own_numbers_after_a_time() {
        assert_eq!(
            question("disk", &[7, 11], at("2026-12-19T00:00:00.5Z")),
            "Provider[@Name='disk'] and (EventID=7 or EventID=11) and \
             TimeCreated[@SystemTime>='2026-12-19T00:00:00.500Z']"
        );
    }

    /// The real log: every start of Windows writes 6005, so there is one to find.
    #[cfg(windows)]
    #[test]
    fn windows_answers_the_question() {
        let log = WindowsLog::new(super::super::wsl::Tools::find(None).unwrap().wevtutil);
        let long_ago = at("2020-01-01T00:00:00Z");
        let starts = kinds(log.read(&[("EventLog", &[6005])], long_ago).unwrap());
        assert_eq!(starts.len(), 1, "{starts:?}");
        assert!(starts[0].to_string().starts_with("EventLog 6005"));
        let since = starts[0].last;
        assert_eq!(log.read(&[("EventLog", &[6005])], since), Ok(Vec::new()));
        log.mishaps_after(long_ago).unwrap();
        log.processor_since(long_ago).unwrap();
        let words = log.last_words(Timestamp::now()).unwrap();
        assert_eq!(words.events.len(), LAST_WORDS, "{words}");
        assert!(
            words.start <= since,
            "{words}, and the log began at {since}"
        );
        assert!(
            words.events.iter().all(|event| event.last < words.start),
            "{words}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_log_that_cannot_be_read_says_why() {
        let nowhere = WindowsLog::new("no-such-wevtutil".into());
        let why = nowhere.mishaps_after(Timestamp::now()).unwrap_err();
        assert!(
            why.starts_with("no-such-wevtutil cannot be started"),
            "{why}"
        );
    }
}
