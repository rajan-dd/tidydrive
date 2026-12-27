//! Preview and download: the one route that sends the bytes of a file out of a place. It only
//! reads. A file is shown in the page only when its name and its first bytes agree on one of a
//! fixed list of types; anything else can only be downloaded, as an attachment. Every answer
//! carries headers that keep a file from running anything in the page.

use crate::fsread::{self, ReadError};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Bytes read and sent at a time.
pub const BLOCK: usize = 64 * 1024;
/// A text file shows at most this much.
pub const MOST_TEXT: u64 = 512 * 1024;
/// Streams open at once, in all; one of them is kept for the owner.
pub const MOST_STREAMS: usize = 4;
/// Streams open at once for one login.
pub const MOST_PER_SESSION: usize = 2;

/// How a file can be shown in the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Image,
    Pdf,
    Video,
    Audio,
    Text,
}

impl Shown {
    pub fn word(self) -> &'static str {
        match self {
            Shown::Image => "image",
            Shown::Pdf => "pdf",
            Shown::Video => "video",
            Shown::Audio => "audio",
            Shown::Text => "text",
        }
    }
}

fn at(head: &[u8], from: usize, want: &[u8]) -> bool {
    head.get(from..from + want.len()) == Some(want)
}

fn ftyp(head: &[u8]) -> bool {
    at(head, 4, b"ftyp")
}

const TEXT: [&str; 16] = [
    "txt", "md", "csv", "tsv", "log", "json", "xml", "ini", "cfg", "conf", "yaml", "yml", "toml",
    "nfo", "srt", "text",
];

/// The extension of a name, in small letters.
fn extension(name: &[u8]) -> String {
    match name.iter().rposition(|b| *b == b'.') {
        Some(i) if i > 0 => String::from_utf8_lossy(&name[i + 1..]).to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// What a file is, by its extension and its first bytes (at least 8 KiB of them, or the whole
/// file when it is shorter). Both must agree; otherwise it is not shown in the page.
pub fn kind_of(name: &[u8], head: &[u8]) -> Option<(Shown, &'static str)> {
    let ext = extension(name);
    let image = |t| Some((Shown::Image, t));
    let video = |t| Some((Shown::Video, t));
    let audio = |t| Some((Shown::Audio, t));
    match ext.as_str() {
        "jpg" | "jpeg" if at(head, 0, &[0xff, 0xd8, 0xff]) => image("image/jpeg"),
        "png" if at(head, 0, &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) => {
            image("image/png")
        }
        "gif" if at(head, 0, b"GIF87a") || at(head, 0, b"GIF89a") => image("image/gif"),
        "webp" if at(head, 0, b"RIFF") && at(head, 8, b"WEBP") => image("image/webp"),
        "bmp" if at(head, 0, b"BM") => image("image/bmp"),
        "avif" if ftyp(head) && (at(head, 8, b"avif") || at(head, 8, b"avis")) => {
            image("image/avif")
        }
        "pdf" if at(head, 0, b"%PDF-") => Some((Shown::Pdf, "application/pdf")),
        "mp4" | "m4v" if ftyp(head) => video("video/mp4"),
        "mov" if ftyp(head) => video("video/quicktime"),
        "webm" if at(head, 0, &[0x1a, 0x45, 0xdf, 0xa3]) => video("video/webm"),
        "mp3"
            if at(head, 0, b"ID3")
                || (head.len() > 1 && head[0] == 0xff && head[1] & 0xe0 == 0xe0) =>
        {
            audio("audio/mpeg")
        }
        "m4a" if ftyp(head) => audio("audio/mp4"),
        "wav" if at(head, 0, b"RIFF") && at(head, 8, b"WAVE") => audio("audio/wav"),
        "ogg" | "oga" if at(head, 0, b"OggS") => audio("audio/ogg"),
        "flac" if at(head, 0, b"fLaC") => audio("audio/flac"),
        e if TEXT.contains(&e) && !head.contains(&0) => {
            Some((Shown::Text, "text/plain; charset=utf-8"))
        }
        _ => None,
    }
}

/// The part of a file a request asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Range {
    /// No range, several, or one TidyDrive does not read: the whole file, 200.
    Whole,
    /// From and to, both included: 206.
    Part(u64, u64),
    /// A range the file cannot give: 416.
    Unsatisfiable,
}

/// Reads one `Range` header against a file of `size` bytes: `bytes=a-b`, `bytes=a-` or
/// `bytes=-n`. Arithmetic is checked, so no number can wrap.
pub fn parse_range(header: Option<&str>, size: u64) -> Range {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return Range::Whole;
    };
    if spec.contains(',') {
        return Range::Whole;
    }
    let Some((a, b)) = spec.trim().split_once('-') else {
        return Range::Whole;
    };
    let num = |s: &str| -> Option<u64> {
        let s = s.trim();
        if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
            None
        } else {
            s.parse().ok()
        }
    };
    match (a.trim().is_empty(), b.trim().is_empty()) {
        // bytes=-n: the last n bytes.
        (true, false) => match num(b) {
            Some(0) => Range::Unsatisfiable,
            Some(_) if size == 0 => Range::Unsatisfiable,
            Some(n) => Range::Part(size - n.min(size), size - 1),
            None => Range::Whole,
        },
        // bytes=a-: from a to the end.
        (false, true) => match num(a) {
            Some(a) if a < size => Range::Part(a, size - 1),
            Some(_) => Range::Unsatisfiable,
            None => Range::Whole,
        },
        (false, false) => match (num(a), num(b)) {
            (Some(a), Some(b)) if a <= b => {
                if a < size {
                    Range::Part(a, b.min(size - 1))
                } else {
                    Range::Unsatisfiable
                }
            }
            _ => Range::Whole,
        },
        (true, true) => Range::Whole,
    }
}

/// A file name for `Content-Disposition`: every byte outside a small safe set is %-escaped, so
/// quotes, line breaks and non-ASCII letters cannot break the header.
pub fn disposition(inline: bool, name: &[u8]) -> String {
    let mut out = String::new();
    for b in name {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(b) {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    format!(
        "{}; filename*=UTF-8''{out}",
        if inline { "inline" } else { "attachment" }
    )
}

/// The file streams open now: how many in all and per login, and a way to cut the ones on a
/// drive before it is ejected or made read-only.
#[derive(Default)]
pub struct Streams {
    table: Mutex<Table>,
}

#[derive(Default)]
struct Table {
    total: usize,
    by_session: HashMap<String, usize>,
    by_drive: HashMap<String, Vec<(u64, Arc<AtomicBool>)>>,
    /// Drives being ejected or made read-only: no new stream starts on them until `reopen`.
    closing: std::collections::HashSet<String>,
    next: u64,
}

/// One open stream. It counts until it is dropped.
pub struct Slot {
    streams: Arc<Streams>,
    session: String,
    drive: Option<String>,
    id: u64,
    pub cut: Arc<AtomicBool>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut t = self.streams.table.lock().unwrap_or_else(|p| p.into_inner());
        t.total = t.total.saturating_sub(1);
        if let Some(n) = t.by_session.get_mut(&self.session) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                t.by_session.remove(&self.session);
            }
        }
        if let Some(key) = &self.drive
            && let Some(list) = t.by_drive.get_mut(key)
        {
            list.retain(|(id, _)| *id != self.id);
            if list.is_empty() {
                t.by_drive.remove(key);
            }
        }
    }
}

impl Streams {
    /// A slot for one more stream, or None when too many are open: four in all, one of them
    /// always kept for the owner, and two per login.
    pub fn take(self: &Arc<Self>, owner: bool, session: &str, drive: Option<&str>) -> Option<Slot> {
        let mut t = self.table.lock().unwrap_or_else(|p| p.into_inner());
        let most = if owner {
            MOST_STREAMS
        } else {
            MOST_STREAMS - 1
        };
        let mine = t.by_session.get(session).copied().unwrap_or(0);
        if t.total >= most
            || mine >= MOST_PER_SESSION
            || drive.is_some_and(|k| t.closing.contains(k))
        {
            return None;
        }
        t.total += 1;
        *t.by_session.entry(session.to_string()).or_default() += 1;
        t.next += 1;
        let id = t.next;
        let cut = Arc::new(AtomicBool::new(false));
        if let Some(key) = drive {
            t.by_drive
                .entry(key.to_string())
                .or_default()
                .push((id, cut.clone()));
        }
        Some(Slot {
            streams: self.clone(),
            session: session.to_string(),
            drive: drive.map(str::to_string),
            id,
            cut,
        })
    }

    /// How many streams are open on these drives.
    pub fn open_on(&self, keys: &[String]) -> usize {
        let t = self.table.lock().unwrap_or_else(|p| p.into_inner());
        keys.iter()
            .map(|k| t.by_drive.get(k).map_or(0, Vec::len))
            .sum()
    }

    /// Whether a drive is being ejected or made read-only, so no stream may start on it.
    pub fn closing(&self, key: &str) -> bool {
        let t = self.table.lock().unwrap_or_else(|p| p.into_inner());
        t.closing.contains(key)
    }

    /// Lets streams start on these drives again, after `cut` and the helper's answer.
    pub fn reopen(&self, keys: &[String]) {
        let mut t = self.table.lock().unwrap_or_else(|p| p.into_inner());
        for key in keys {
            t.closing.remove(key);
        }
    }

    /// Stops new streams on these drives, cuts every open one, and waits a little for them to
    /// close. True when none is open any more. The drives stay closed to new streams until
    /// `reopen`.
    pub fn cut(&self, keys: &[String], wait: Duration) -> bool {
        {
            let mut t = self.table.lock().unwrap_or_else(|p| p.into_inner());
            t.closing.extend(keys.iter().cloned());
            for key in keys {
                for (_, flag) in t.by_drive.get(key).into_iter().flatten() {
                    flag.store(true, Ordering::SeqCst);
                }
            }
        }
        let end = Instant::now() + wait;
        while self.open_on(keys) > 0 {
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        true
    }
}

/// A stream whose reader takes no block for this long gives up: a tab left on a paused video,
/// or a client that stopped reading on purpose, must not hold a slot and a file for ever.
pub const STALL: Duration = Duration::from_secs(60);

/// Hands one block to the answer, waiting while the person's side is full, but never past a
/// cut and never longer than `stall`. False when the block cannot go: the person left, the
/// stream was cut, or nothing was taken for `stall`.
pub(crate) fn hand_over(
    send: &tokio::sync::mpsc::Sender<Result<Vec<u8>, std::io::Error>>,
    mut block: Result<Vec<u8>, std::io::Error>,
    cut: &AtomicBool,
    stall: Duration,
) -> bool {
    use tokio::sync::mpsc::error::TrySendError;
    let give_up = Instant::now() + stall;
    loop {
        if cut.load(Ordering::SeqCst) || Instant::now() >= give_up {
            return false;
        }
        match send.try_send(block) {
            Ok(()) => return true,
            Err(TrySendError::Closed(_)) => return false,
            Err(TrySendError::Full(back)) => {
                block = back;
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// Sends `len` bytes of an open file from `from` in blocks, a block or two in flight at a time,
/// until the end, a read error, the person leaving, or a cut. A file of a share that is sent whole
/// is watched for content that is not there (`online::Zeros`): its last block then never goes, so
/// the browser says that the download failed and never keeps it as whole. The slot is let go at the end; a
/// stream cut short ends the answer early, so the browser sees it stop.
pub fn pump(
    file: fsread::View,
    from: u64,
    len: u64,
    slot: Slot,
    send: tokio::sync::mpsc::Sender<Result<Vec<u8>, std::io::Error>>,
) {
    let mut at = from;
    let end = from.saturating_add(len);
    let all = from == 0 && len == file.facts.size.max(0) as u64;
    let mut zeros = (all && file.on_share()).then(|| file.zeros());
    while at < end {
        let want = ((end - at) as usize).min(BLOCK);
        let mut buf = vec![0u8; want];
        let block = match file.read_at(at, &mut buf) {
            Ok(0) => break,
            Ok(n) => {
                buf.truncate(n);
                at += n as u64;
                let whole = zeros.as_mut().map_or(Ok(false), |z| {
                    z.saw(&buf);
                    if at < end { Ok(false) } else { z.end() }
                });
                whole.map(|_| buf).map_err(|e| {
                    file.remember_refused();
                    std::io::Error::other(ReadError::from(e).to_string())
                })
            }
            Err(e) => {
                let e: ReadError = e;
                Err(std::io::Error::other(e.to_string()))
            }
        };
        let failed = block.is_err();
        if !hand_over(&send, block, &slot.cut, STALL) || failed {
            break;
        }
    }
    // The file is closed before the stream stops counting, so an Eject that waits for the
    // count never finds the drive still held open.
    drop(file);
    drop(slot);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_need_the_name_and_the_bytes_to_agree() {
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0];
        assert_eq!(kind_of(b"a.png", &png).unwrap().1, "image/png");
        assert_eq!(kind_of(b"A.PNG", &png).unwrap().1, "image/png");
        assert_eq!(kind_of(b"a.jpg", &png), None, "a png named jpg");
        assert_eq!(kind_of(b"a.jpg", b"<html><script>"), None, "html named jpg");
        assert_eq!(
            kind_of(b"a.jpg", &[0xff, 0xd8, 0xff, 0xe0]).unwrap().1,
            "image/jpeg"
        );
        assert_eq!(kind_of(b"a.gif", b"GIF89a..").unwrap().1, "image/gif");
        assert_eq!(
            kind_of(b"a.webp", b"RIFF\0\0\0\0WEBPVP8 ").unwrap().1,
            "image/webp"
        );
        assert_eq!(kind_of(b"a.wav", b"RIFF\0\0\0\0WEBPVP8 "), None);
        assert_eq!(
            kind_of(b"a.wav", b"RIFF\0\0\0\0WAVEfmt ").unwrap().1,
            "audio/wav"
        );
        assert_eq!(kind_of(b"a.bmp", b"BM\0\0").unwrap().1, "image/bmp");
        assert_eq!(
            kind_of(b"a.avif", b"\0\0\0\x1cftypavif").unwrap().1,
            "image/avif"
        );
        assert_eq!(kind_of(b"a.avif", b"\0\0\0\x1cftypisom"), None);
        assert_eq!(kind_of(b"a.pdf", b"%PDF-1.7").unwrap().0, Shown::Pdf);
        assert_eq!(
            kind_of(b"a.mp4", b"\0\0\0\x18ftypisom").unwrap().1,
            "video/mp4"
        );
        assert_eq!(
            kind_of(b"a.mov", b"\0\0\0\x14ftypqt  ").unwrap().1,
            "video/quicktime"
        );
        assert_eq!(
            kind_of(b"a.webm", &[0x1a, 0x45, 0xdf, 0xa3]).unwrap().1,
            "video/webm"
        );
        assert_eq!(kind_of(b"a.mp3", b"ID3\x04").unwrap().1, "audio/mpeg");
        assert_eq!(
            kind_of(b"a.mp3", &[0xff, 0xfb, 0x90]).unwrap().1,
            "audio/mpeg"
        );
        assert_eq!(
            kind_of(b"a.m4a", b"\0\0\0\x18ftypM4A ").unwrap().1,
            "audio/mp4"
        );
        assert_eq!(kind_of(b"a.ogg", b"OggS").unwrap().1, "audio/ogg");
        assert_eq!(kind_of(b"a.flac", b"fLaC").unwrap().1, "audio/flac");
        assert_eq!(kind_of(b"notes.txt", b"hello").unwrap().0, Shown::Text);
        assert_eq!(kind_of(b"notes.txt", b"hel\0lo"), None, "a NUL is not text");
        for never in [
            &b"a.html"[..],
            b"a.svg",
            b"a.js",
            b"a.htm",
            b"a.avi",
            b"a.exe",
            b"jpg",
            b".png",
        ] {
            assert_eq!(kind_of(never, b"<svg onload=x>"), None, "{never:?}");
        }
        assert_eq!(kind_of(b"a.svg", &png), None);
        assert_eq!(kind_of(b"a.png", &png[..4]), None, "too short to agree");
    }

    #[test]
    fn ranges() {
        use Range::*;
        let r = |h: &str| parse_range(Some(h), 1000);
        assert_eq!(parse_range(None, 1000), Whole);
        assert_eq!(r("bytes=0-99"), Part(0, 99));
        assert_eq!(r("bytes=900-2000"), Part(900, 999));
        assert_eq!(r("bytes=999-999"), Part(999, 999));
        assert_eq!(r("bytes=100-"), Part(100, 999));
        assert_eq!(r("bytes=-100"), Part(900, 999));
        assert_eq!(r("bytes=-5000"), Part(0, 999));
        assert_eq!(r("bytes=1000-"), Unsatisfiable);
        assert_eq!(r("bytes=1000-1001"), Unsatisfiable);
        assert_eq!(r("bytes=-0"), Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=-1"), 0), Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=0-"), 0), Unsatisfiable);
        assert_eq!(r("bytes=0-1,5-6"), Whole, "several ranges");
        for garbage in [
            "bytes=",
            "bytes=-",
            "bytes=a-b",
            "bytes=5-1",
            "items=0-1",
            "bytes=+1-2",
            "bytes=18446744073709551616-",
            "bytes=0-18446744073709551616",
            "bytes= 1 - x",
        ] {
            assert_eq!(r(garbage), Whole, "{garbage}");
        }
        assert_eq!(
            parse_range(Some("bytes=0-18446744073709551615"), u64::MAX),
            Part(0, u64::MAX - 1)
        );
        assert_eq!(
            parse_range(Some("bytes=-1"), u64::MAX),
            Part(u64::MAX - 1, u64::MAX - 1)
        );
    }

    #[test]
    fn names_cannot_break_the_header() {
        assert_eq!(
            disposition(true, b"a.jpg"),
            "inline; filename*=UTF-8''a.jpg"
        );
        let d = disposition(false, "Trip \"2019\"\r\nX: 1; é.txt".as_bytes());
        assert_eq!(
            d,
            "attachment; filename*=UTF-8''Trip%20%222019%22%0D%0AX%3A%201%3B%20%C3%A9.txt"
        );
        assert!(d.bytes().all(|b| (0x21..0x7f).contains(&b) || b == b' '));
        assert_eq!(
            disposition(false, &[0xff, b'/']),
            "attachment; filename*=UTF-8''%FF%2F"
        );
    }

    #[test]
    fn four_streams_one_kept_for_the_owner_two_per_login() {
        let s = Arc::new(Streams::default());
        let a1 = s.take(false, "a", None).unwrap();
        let _a2 = s.take(false, "a", Some("7e57d71e")).unwrap();
        assert!(s.take(false, "a", None).is_none(), "two per login");
        let _b1 = s.take(false, "b", Some("7e57d71e")).unwrap();
        assert!(
            s.take(false, "c", None).is_none(),
            "the fourth is kept for the owner"
        );
        let o = s.take(true, "o", None).unwrap();
        assert!(s.take(true, "o", None).is_none(), "four in all");
        drop(a1);
        drop(o);
        assert!(s.take(false, "c", None).is_some());
        assert_eq!(s.open_on(&["7e57d71e".into()]), 2);
    }

    #[test]
    fn a_reader_that_takes_nothing_lets_go_after_the_stall_time() {
        let (send, receive) = tokio::sync::mpsc::channel(1);
        let cut = AtomicBool::new(false);
        // The first block fits; the second waits for a reader that never reads.
        assert!(hand_over(
            &send,
            Ok(vec![1]),
            &cut,
            Duration::from_millis(100)
        ));
        let start = Instant::now();
        assert!(!hand_over(
            &send,
            Ok(vec![2]),
            &cut,
            Duration::from_millis(100)
        ));
        assert!(start.elapsed() >= Duration::from_millis(100));
        assert!(start.elapsed() < Duration::from_secs(5));
        drop(receive);
        assert!(
            STALL >= Duration::from_secs(30),
            "long enough for a slow network"
        );
    }

    #[test]
    fn a_cut_reaches_every_stream_of_the_drive() {
        let s = Arc::new(Streams::default());
        let a = s.take(true, "a", Some("7e57d71e")).unwrap();
        let other = s.take(true, "b", Some("0ther")).unwrap();
        let flag = a.cut.clone();
        let closer = std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            drop(a);
        });
        assert!(s.cut(&["7e57d71e".into()], Duration::from_secs(5)));
        closer.join().unwrap();
        assert!(!other.cut.load(Ordering::SeqCst));
        assert_eq!(s.open_on(&["7e57d71e".into()]), 0);
        // A stream that does not close in time is reported (after the drive is open again).
        s.reopen(&["7e57d71e".into()]);
        let stuck = s.take(true, "c", Some("7e57d71e")).unwrap();
        assert!(!s.cut(&["7e57d71e".into()], Duration::from_millis(50)));
        drop(stuck);
    }

    /// Stage 2a panel (safety 1, 2): an Eject or Read-only that finds a stream still open after
    /// its wait says so, and no new stream starts on the drive between the cut and the reopen.
    #[test]
    fn a_drive_being_closed_takes_no_new_stream_and_an_open_one_is_reported() {
        let s = Arc::new(Streams::default());
        let key = "7e57d71e".to_string();
        let held = s.take(false, "a", Some(&key)).unwrap();
        // The stream does not close: the cut says so after its wait.
        assert!(!s.cut(std::slice::from_ref(&key), Duration::from_millis(50)));
        assert!(
            held.cut.load(Ordering::SeqCst),
            "the open stream was told to stop"
        );
        assert!(s.closing(&key));
        assert!(
            s.take(false, "b", Some(&key)).is_none(),
            "no new stream while closing"
        );
        assert!(
            s.take(false, "b", None).is_some(),
            "other places are not held up"
        );
        drop(held);
        assert!(s.cut(std::slice::from_ref(&key), Duration::from_millis(50)));
        s.reopen(std::slice::from_ref(&key));
        assert!(!s.closing(&key));
        assert!(s.take(false, "b", Some(&key)).is_some());
    }
}
