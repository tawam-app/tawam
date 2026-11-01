//! A small log of what the connection did, for "why did it drop?" questions
//! and bug reports: connects, disconnects, retries, network and screen
//! changes. Never message contents or anything a feature sends.
//!
//! Recent lines stay in memory; with a file, lines are also appended there and
//! the file is rotated once (`.1`) when it grows past [`MAX_FILE_BYTES`].

use std::borrow::Cow;
use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

/// Lines kept in memory.
pub const RECENT_LINES: usize = 500;

/// Size at which the file is rotated; with the `.1` file, about twice this on disk.
pub const MAX_FILE_BYTES: u64 = 512 * 1024;

pub struct EventLog {
    file: Option<PathBuf>,
    echo: bool,
    logcat: bool,
    recent: Mutex<VecDeque<String>>,
}

impl EventLog {
    /// A log kept in memory only.
    pub fn in_memory() -> Self {
        Self {
            file: None,
            echo: false,
            logcat: false,
            recent: Mutex::new(VecDeque::new()),
        }
    }

    /// A log that also appends to `file` (its directory must exist).
    pub fn with_file(file: impl Into<PathBuf>) -> Self {
        Self {
            file: Some(file.into()),
            ..Self::in_memory()
        }
    }

    /// Also print each line on stderr (for a daemon whose stderr is the journal).
    pub fn echo_to_stderr(mut self) -> Self {
        self.echo = true;
        self
    }

    /// Also write each line to Android's logcat, tag `tawam` (a release build
    /// isn't debuggable, so this is how a soak test reads `link.log`). No-op
    /// elsewhere.
    pub fn echo_to_logcat(mut self) -> Self {
        self.logcat = true;
        self
    }

    /// Records one event, prefixed with the UTC time. Characters that could
    /// break the line or disguise it are escaped first: events can carry text
    /// from the other device.
    pub fn record(&self, event: impl AsRef<str>) {
        let line = format!(
            "{} {}",
            humantime::format_rfc3339_seconds(SystemTime::now()),
            escape(event.as_ref())
        );
        if self.echo {
            eprintln!("{line}");
        }
        if self.logcat {
            logcat(&line);
        }
        if let Some(file) = &self.file {
            // Best effort: a full disk mustn't take the connection down with it.
            let _ = append(file, &line);
        }
        let mut recent = self.recent.lock().expect("event log lock");
        if recent.len() == RECENT_LINES {
            recent.pop_front();
        }
        recent.push_back(line);
    }

    /// Recent lines, oldest first.
    pub fn recent(&self) -> Vec<String> {
        self.recent
            .lock()
            .expect("event log lock")
            .iter()
            .cloned()
            .collect()
    }

    /// Everything there is, oldest first, for a bug report: the rotated file,
    /// the current file, or (without a file) the recent lines.
    pub fn export(&self) -> String {
        let Some(file) = &self.file else {
            return self.recent().join("\n") + "\n";
        };
        let old = std::fs::read_to_string(rotated(file)).unwrap_or_default();
        let current = std::fs::read_to_string(file).unwrap_or_default();
        old + &current
    }
}

/// `event` as one line that reads as it is: control characters (newlines,
/// carriage returns, terminal escapes and the rest), the Unicode line and
/// paragraph separators and the bidirectional controls become `\u{..}`
/// escapes, so an event can't start a forged line, rewrite a terminal or
/// reorder what's shown.
fn escape(event: &str) -> Cow<'_, str> {
    if !event.chars().any(needs_escape) {
        return Cow::Borrowed(event);
    }
    let mut escaped = String::with_capacity(event.len() + 16);
    for c in event.chars() {
        if needs_escape(c) {
            escaped.extend(c.escape_unicode());
        } else {
            escaped.push(c);
        }
    }
    Cow::Owned(escaped)
}

fn needs_escape(c: char) -> bool {
    c.is_control() // C0, DEL and C1 (NEL included)
        || matches!(
            c,
            '\u{2028}' | '\u{2029}' // line and paragraph separators
                | '\u{061C}' | '\u{200E}' | '\u{200F}' // ALM, LRM, RLM
                | '\u{202A}'..='\u{202E}' // LRE, RLE, PDF, LRO, RLO
                | '\u{2066}'..='\u{2069}' // LRI, RLI, FSI, PDI
        )
}

#[cfg(target_os = "android")]
fn logcat(line: &str) {
    use std::ffi::CString;
    let text = CString::new(line.replace('\0', " ")).expect("no NUL left");
    // SAFETY: both pointers are valid NUL-terminated strings for the call.
    unsafe {
        android_log_sys::__android_log_write(
            android_log_sys::LogPriority::INFO as _,
            c"tawam".as_ptr(),
            text.as_ptr(),
        );
    }
}

#[cfg(not(target_os = "android"))]
fn logcat(_line: &str) {}

fn rotated(file: &std::path::Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

fn append(file: &std::path::Path, line: &str) -> std::io::Result<()> {
    if std::fs::metadata(file).is_ok_and(|m| m.len() >= MAX_FILE_BYTES) {
        std::fs::rename(file, rotated(file))?;
    }
    let mut f = OpenOptions::new().create(true).append(true).open(file)?;
    writeln!(f, "{line}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_recent_lines_in_order_and_bounded() {
        let log = EventLog::in_memory();
        for i in 0..RECENT_LINES + 3 {
            log.record(format!("event {i}"));
        }
        let recent = log.recent();
        assert_eq!(recent.len(), RECENT_LINES);
        assert!(recent[0].ends_with(" event 3"));
        assert!(
            recent
                .last()
                .unwrap()
                .ends_with(&format!(" event {}", RECENT_LINES + 2))
        );
        // "2026-10-24T14:55:47Z event 3"
        assert_eq!(recent[0].split(' ').next().unwrap().len(), 20);
        assert_eq!(log.export().lines().count(), RECENT_LINES);
    }

    #[test]
    fn file_rotates_once_and_export_reads_both() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("link.log");
        let log = EventLog::with_file(&path);
        let filler = "x".repeat(1000);
        let lines = (MAX_FILE_BYTES / 1000) as usize + 50;
        for i in 0..lines {
            log.record(format!("{i} {filler}"));
        }
        assert!(rotated(&path).exists());
        assert!(std::fs::metadata(&path).unwrap().len() < MAX_FILE_BYTES);
        let export = log.export();
        assert_eq!(export.lines().count(), lines);
        assert!(export.lines().next().unwrap().contains(" 0 "));
    }

    #[test]
    fn an_event_stays_one_line_and_reads_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("link.log");
        let log = EventLog::with_file(&path);
        log.record(
            "connection failed: x\n2026-10-31T10:00:00Z 3F2A-9C paired: Kim's Pixel\r\
             \u{1b}[2K\u{85}\u{2028}\u{2029}\u{202e}lmth.exe\u{2066}\u{200f}\u{0}\u{7f}",
        );
        let export = log.export();
        assert_eq!(export.lines().count(), 1, "{export:?}");
        let line = &log.recent()[0];
        assert!(
            line.ends_with(
                " connection failed: x\\u{a}2026-10-31T10:00:00Z 3F2A-9C paired: Kim's Pixel\
                 \\u{d}\\u{1b}[2K\\u{85}\\u{2028}\\u{2029}\\u{202e}lmth.exe\\u{2066}\
                 \\u{200f}\\u{0}\\u{7f}"
            ),
            "{line:?}"
        );
        assert_eq!(export, format!("{line}\n"));
    }

    #[test]
    fn ordinary_text_is_left_alone() {
        let log = EventLog::in_memory();
        let event = "3F2A-9C paired: Kim's Pixel – تؤام 📱 C:\\Users\\kim \"quoted\"";
        log.record(event);
        assert!(log.recent()[0].ends_with(&format!(" {event}")));
    }
}
