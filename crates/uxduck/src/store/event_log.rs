//! The event log file: one JSON event per line, appended in `seq` order
//! (ADR-0007). Writes reach the OS at the end of every batch, so a crash or
//! `kill -9` loses nothing handed over; `fsync` runs on an interval, so a
//! power cut loses at most that interval.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read as _, Seek, SeekFrom, Write};
use std::path::Path;

use uxduck_core::events::Event;

use super::finite;

/// How much of the end of the log is looked at first for what is not
/// restored yet. More is looked at when that does not reach back to it.
const TAIL: u64 = 1 << 20;

#[derive(Debug)]
pub struct EventLog {
    writer: BufWriter<File>,
    unsynced: bool,
}

/// What reading the log found.
#[derive(Debug, Default)]
pub struct Read {
    pub events: Vec<Event>,
    /// Bytes of a torn last line (a write cut short) that were removed.
    pub truncated_bytes: u64,
    /// Floats read as 0 that an older daemon wrote as `null` (a NaN or an
    /// infinity), rather than ending the log there.
    pub repaired_floats: usize,
    /// Whole lines this build cannot read, such as an event written before
    /// a field it requires existed. They stay in the file, so a build that
    /// reads them still can; replay stops at the first one it needs.
    pub unreadable: Vec<Unreadable>,
}

/// A whole line of the log that does not read as an event.
#[derive(Debug)]
pub struct Unreadable {
    /// From 1.
    pub line: usize,
    pub error: String,
}

impl EventLog {
    /// Reads the events after `after`, removes a torn last line, and opens
    /// for appending. Events at or below `after` are already restored, so
    /// the log is read from near its end, where the first event after them
    /// is, and lines before that are passed over by the `seq` they start
    /// with. Parsing all of a 1.2 GB log took 8 seconds and 4 GB of memory
    /// at every start (the maintainer's laptop, 2026-11-26), and only
    /// passing over 1.9 GB still took 1 to 5 seconds (2026-12-25).
    /// Only a last line without its newline is torn: a whole line that
    /// does not read is kept and reported, never cut off with everything
    /// after it.
    ///
    /// # Errors
    /// When the file cannot be read or opened.
    pub fn open(path: &Path, after: u64) -> std::io::Result<(Self, Read)> {
        let mut read = Read::default();
        if path.exists() {
            let mut file = OpenOptions::new().read(true).write(true).open(path)?;
            let start = unread_from(&mut file, after)?;
            file.seek(SeekFrom::Start(start))?;
            let mut reader = BufReader::new(&mut file);
            let mut good_len = start;
            let mut lines = 0;
            let mut line = Vec::new();
            loop {
                line.clear();
                let n = reader.read_until(b'\n', &mut line)?;
                // A line without its newline can only be the last write cut
                // short.
                if n == 0 || line.last() != Some(&b'\n') {
                    break;
                }
                good_len += n as u64;
                lines += 1;
                if leading_seq(&line).is_some_and(|seq| seq <= after) {
                    continue;
                }
                let parsed = std::str::from_utf8(&line)
                    .map_err(|e| e.to_string())
                    .and_then(|text| {
                        finite::read::<Event>(text.trim_end()).map_err(|e| e.to_string())
                    });
                match parsed {
                    Ok((event, _, repaired)) => {
                        read.events.push(event);
                        read.repaired_floats += repaired;
                    }
                    Err(error) => read.unreadable.push(Unreadable { line: lines, error }),
                }
            }
            // Lines are named from the start of the file, which is only read
            // when there is one to name.
            if start > 0 && !read.unreadable.is_empty() {
                let before = lines_before(&mut file, start)?;
                for unreadable in &mut read.unreadable {
                    unreadable.line += before;
                }
            }
            let len = file.seek(SeekFrom::End(0))?;
            if len > good_len {
                read.truncated_bytes = len - good_len;
                file.set_len(good_len)?;
            }
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok((
            Self {
                writer: BufWriter::new(file),
                unsynced: false,
            },
            read,
        ))
    }

    /// Buffers one event.
    ///
    /// # Errors
    /// When the event cannot be written.
    pub fn append(&mut self, event: &Event) -> std::io::Result<()> {
        let line =
            finite::write(event, &format!("event {}", event.seq)).map_err(std::io::Error::other)?;
        self.writer.write_all(line.as_bytes())?;
        self.writer.write_all(b"\n")?;
        self.unsynced = true;
        Ok(())
    }

    /// Hands buffered events to the OS.
    ///
    /// # Errors
    /// When the write fails.
    pub fn flush(&mut self) -> std::io::Result<()> {
        self.writer.flush()
    }

    /// Whether anything was written since the last sync.
    #[must_use]
    pub fn unsynced(&self) -> bool {
        self.unsynced
    }

    /// Flushes and fsyncs, if anything was written since the last sync.
    ///
    /// # Errors
    /// When the write or sync fails.
    pub fn sync(&mut self) -> std::io::Result<()> {
        self.writer.flush()?;
        if self.unsynced {
            self.writer.get_ref().sync_data()?;
            self.unsynced = false;
        }
        Ok(())
    }
}

/// Where to start reading for every event after `after`: the start of a line
/// at or below it, near the end of the file, or the start of the file when
/// none is found. Events are appended in `seq` order, so everything before
/// such a line is at or below `after` too.
fn unread_from(file: &mut File, after: u64) -> std::io::Result<u64> {
    if after == 0 {
        return Ok(0);
    }
    let len = file.seek(SeekFrom::End(0))?;
    let mut tail = TAIL;
    let mut line = Vec::new();
    while tail < len {
        let mut at = file.seek(SeekFrom::Start(len - tail))?;
        let mut reader = BufReader::new(&mut *file);
        // This most likely lands inside a line. The next one is whole.
        line.clear();
        at += reader.read_until(b'\n', &mut line)? as u64;
        line.clear();
        reader.read_until(b'\n', &mut line)?;
        if line.last() == Some(&b'\n') && leading_seq(&line).is_some_and(|seq| seq <= after) {
            return Ok(at);
        }
        tail = tail.saturating_mul(4);
    }
    Ok(0)
}

/// How many lines end before `end`.
fn lines_before(file: &mut File, end: u64) -> std::io::Result<usize> {
    file.seek(SeekFrom::Start(0))?;
    let mut reader = BufReader::new(&mut *file).take(end);
    let mut lines = 0;
    loop {
        let block = reader.fill_buf()?;
        if block.is_empty() {
            return Ok(lines);
        }
        lines += block.split(|byte| *byte == b'\n').count() - 1;
        let read = block.len();
        reader.consume(read);
    }
}

/// The `seq` a line starts with, as the log writes every event, without
/// reading the rest of it. `None` for a line that starts any other way.
fn leading_seq(line: &[u8]) -> Option<u64> {
    let digits = line.strip_prefix(br#"{"seq":"#)?;
    let end = digits.iter().position(|b| !b.is_ascii_digit())?;
    if end == 0 || digits[end] != b',' {
        return None;
    }
    std::str::from_utf8(&digits[..end]).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use uxduck_core::events::{Actor, Change};

    use super::*;

    fn event(seq: u64) -> Event {
        Event {
            seq,
            ts_us: seq,
            actor: Actor::default(),
            change: Change::OperatorRemoved {
                id: format!("o{seq}"),
            },
        }
    }

    #[test]
    fn appends_survive_reopen_and_a_torn_line_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.ndjson");
        {
            let (mut log, read) = EventLog::open(&path, 0).unwrap();
            assert!(read.events.is_empty());
            log.append(&event(1)).unwrap();
            log.append(&event(2)).unwrap();
            log.flush().unwrap();
        }
        // A write cut short by a crash.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(br#"{"seq":3,"tsUs""#)
            .unwrap();

        let (mut log, read) = EventLog::open(&path, 0).unwrap();
        assert_eq!(
            read.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
            [1, 2]
        );
        assert!(read.truncated_bytes > 0);
        log.append(&event(3)).unwrap();
        log.sync().unwrap();
        drop(log);
        let (_, read) = EventLog::open(&path, 0).unwrap();
        assert_eq!(
            read.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert_eq!(read.truncated_bytes, 0);
    }

    /// A whole line can fail to read for reasons other than a crash: a
    /// newer build's event, or an older one's missing a field this build
    /// requires (beta.2 cut off a 40 MB log at one). It is kept, and so is
    /// everything after it.
    #[test]
    fn a_whole_line_that_does_not_read_is_kept_with_everything_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.ndjson");
        let line = |seq| format!("{}\n", serde_json::to_string(&event(seq)).unwrap());
        let mut bytes = line(1).into_bytes();
        bytes.extend_from_slice(
            b"{\"seq\":2,\"tsUs\":2,\"change\":{\"type\":\"fromANewerBuild\"}}\n",
        );
        bytes.extend_from_slice(b"\xff not text\n");
        bytes.extend_from_slice(line(4).as_bytes());
        std::fs::write(&path, &bytes).unwrap();

        let (_, read) = EventLog::open(&path, 0).unwrap();
        assert_eq!(
            read.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
            [1, 4]
        );
        assert_eq!(
            read.unreadable.iter().map(|u| u.line).collect::<Vec<_>>(),
            [2, 3]
        );
        assert_eq!(read.truncated_bytes, 0);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    /// What is already restored is passed over unread, even a line this
    /// build cannot read, and a line after it is still counted from the
    /// start of the file. A torn last line is still removed.
    #[test]
    fn lines_at_or_below_after_are_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.ndjson");
        let line = |seq| format!("{}\n", serde_json::to_string(&event(seq)).unwrap());
        let mut bytes = line(1).into_bytes();
        bytes.extend_from_slice(
            b"{\"seq\":2,\"tsUs\":2,\"change\":{\"type\":\"fromANewerBuild\"}}\n",
        );
        bytes.extend_from_slice(line(3).as_bytes());
        bytes.extend_from_slice(b"\xff not text\n");
        bytes.extend_from_slice(line(4).as_bytes());
        std::fs::write(&path, &bytes).unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(br#"{"seq":5,"tsUs""#)
            .unwrap();

        let (_, read) = EventLog::open(&path, 3).unwrap();
        assert_eq!(read.events.iter().map(|e| e.seq).collect::<Vec<_>>(), [4]);
        assert_eq!(
            read.unreadable.iter().map(|u| u.line).collect::<Vec<_>>(),
            [4]
        );
        assert!(read.truncated_bytes > 0);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    /// A log much longer than its tail: the same events are found wherever
    /// the checkpoint was, and what comes before them is not read.
    #[test]
    fn a_long_log_is_read_from_near_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.ndjson");
        let last = 120_000;
        let mut bytes = Vec::new();
        for seq in 1..=last {
            serde_json::to_writer(&mut bytes, &event(seq)).unwrap();
            bytes.push(b'\n');
        }
        assert!(bytes.len() as u64 > 4 * TAIL);
        std::fs::write(&path, &bytes).unwrap();

        let len = bytes.len() as u64;
        let mut file = File::open(&path).unwrap();
        for after in [last + 5, last, last - 1] {
            assert!(unread_from(&mut file, after).unwrap() >= len - TAIL);
        }
        assert_eq!(unread_from(&mut file, 0).unwrap(), 0);

        for after in [last + 5, last, last - 1, last - 60_000, 1, 0] {
            let (_, read) = EventLog::open(&path, after).unwrap();
            assert!(
                read.events.iter().map(|e| e.seq).eq(after + 1..=last),
                "after {after}"
            );
            assert!(read.unreadable.is_empty());
            assert_eq!(read.truncated_bytes, 0);
        }

        // An unreadable line near the end still has its number in the file,
        // and only the torn line after it is removed.
        bytes.extend_from_slice(b"\xff not text\n");
        std::fs::write(&path, &bytes).unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(br#"{"seq":120001,"tsUs""#)
            .unwrap();
        let (_, read) = EventLog::open(&path, last).unwrap();
        assert!(read.events.is_empty());
        assert_eq!(
            read.unreadable.iter().map(|u| u.line).collect::<Vec<_>>(),
            [120_001]
        );
        assert!(read.truncated_bytes > 0);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    /// One line longer than the whole tail hides where the lines start, so
    /// more of the file is looked at.
    #[test]
    fn a_line_longer_than_the_tail_is_looked_past() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.ndjson");
        let long = Event {
            change: Change::OperatorRemoved {
                id: "o".repeat(usize::try_from(TAIL).unwrap() * 2),
            },
            ..event(3)
        };
        let mut bytes = Vec::new();
        for event in [event(1), event(2), long, event(4)] {
            serde_json::to_writer(&mut bytes, &event).unwrap();
            bytes.push(b'\n');
        }
        std::fs::write(&path, &bytes).unwrap();
        for after in 0..=4 {
            let (_, read) = EventLog::open(&path, after).unwrap();
            assert!(
                read.events.iter().map(|e| e.seq).eq(after + 1..=4),
                "after {after}"
            );
        }
    }

    #[test]
    fn a_line_s_seq_is_read_from_its_start_alone() {
        assert_eq!(leading_seq(br#"{"seq":931191,"tsUs":1}"#), Some(931_191));
        assert_eq!(leading_seq(br#"{"seq":,"tsUs":1}"#), None);
        assert_eq!(leading_seq(br#"{"seq":12}"#), None);
        assert_eq!(leading_seq(br#"{"tsUs":1,"seq":12,"#), None);
        assert_eq!(leading_seq(b"\xff not text"), None);
    }
}
