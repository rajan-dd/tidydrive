//! What may not be saved on the disk (`unsaved`) and is not in the index yet. It waits in memory
//! from the moment it is found until the index has it, so nobody is told meanwhile that all is
//! well; and in a small file beside the index, `unsaved-<process>.jsonl`, so a stop or a kill
//! while the index cannot be written loses nothing. Each process has its own file and holds a
//! lock on it: a console command and the server never cut each other's. A program that does not
//! know the file leaves it alone.

use super::unsaved::Row;
use anyhow::{Context, Result, anyhow};
use rusqlite::Connection;
use rustix::fs::{FlockOperation, flock};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

/// How long somebody who asks waits for another who is writing it down, before the answer is
/// that nobody can say now.
const ASK_WAIT: Duration = Duration::from_secs(1);

struct Waiting {
    id: u64,
    /// The data folder of the index it belongs to.
    data: PathBuf,
    /// Whether a file beside the index has it, or need not.
    kept: bool,
    row: Row,
}

/// A file beside the index, held open with its lock.
struct Beside {
    data: PathBuf,
    path: PathBuf,
    file: File,
}

/// Locked for moments only, never while the index or a disk is waited for.
static ROWS: Mutex<Vec<Waiting>> = Mutex::new(Vec::new());
/// Held while a file beside the index is written or taken away. Taken before `ROWS`.
static FILES: Mutex<Vec<Beside>> = Mutex::new(Vec::new());
/// Held by the one who writes what waits into the index. Taken before both.
static WRITER: Mutex<()> = Mutex::new(());
/// The data folder of the program's own index.
static USUAL: Mutex<Option<PathBuf>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(1);

fn held<T>(lock: &'static Mutex<T>) -> MutexGuard<'static, T> {
    lock.lock().unwrap_or_else(|e| e.into_inner())
}

/// The data folder an index is in; empty for one in memory only.
pub(super) fn data_of(conn: &Connection) -> PathBuf {
    let Some(up) = conn.path().map(Path::new).and_then(Path::parent) else {
        return PathBuf::new();
    };
    whole(up)
}

pub(super) fn usual() -> PathBuf {
    held(&USUAL).clone().unwrap_or_default()
}

pub(super) fn set_usual(data: &Path) {
    *held(&USUAL) = Some(whole(data));
}

/// SQLite and the settings may each name the same folder in their own way.
fn whole(data: &Path) -> PathBuf {
    data.canonicalize().unwrap_or_else(|_| data.to_path_buf())
}

/// Whether anything waits for this index.
fn any(conn: &Connection) -> bool {
    if held(&ROWS).is_empty() {
        return false;
    }
    let data = data_of(conn);
    held(&ROWS).iter().any(|w| w.data == data)
}

/// Whether anything waits at all.
pub(super) fn any_at_all() -> bool {
    !held(&ROWS).is_empty()
}

/// The folders of `place` that wait for this index.
pub(super) fn folders(conn: &Connection, place: &str) -> Vec<Vec<u8>> {
    let data = data_of(conn);
    (held(&ROWS).iter())
        .filter(|w| w.data == data && w.row.folder && w.row.place == place)
        .map(|w| w.row.path.clone())
        .collect()
}

/// From here on it is known to all who ask, and then to the file beside the index too (`beside`),
/// where nothing else knows of it after a stop.
pub(super) fn add(data: &Path, rows: Vec<Row>, beside: bool) {
    if rows.is_empty() {
        return;
    }
    let data = whole(data);
    held(&ROWS).extend(rows.into_iter().map(|row| Waiting {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        data: data.clone(),
        kept: !beside,
        row,
    }));
    keep_beside(&data);
}

/// Writes what waits into the index with `write`. `patient`: waits its turn, else an error after
/// a moment while another does it. In a step of somebody else, which may be taken back, it goes on
/// waiting.
pub(super) fn flush(
    conn: &Connection,
    patient: bool,
    write: impl Fn(&Connection, &[Row]) -> Result<()>,
) -> Result<()> {
    if !patient && !any(conn) {
        return Ok(());
    }
    let since = Instant::now();
    let _writer = loop {
        if patient {
            break held(&WRITER);
        }
        match WRITER.try_lock() {
            Ok(w) => break w,
            Err(TryLockError::Poisoned(e)) => break e.into_inner(),
            Err(TryLockError::WouldBlock) if !any(conn) => return Ok(()),
            Err(TryLockError::WouldBlock) if since.elapsed() >= ASK_WAIT => {
                return Err(anyhow!("what may not be saved is being written down"));
            }
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let data = data_of(conn);
    let (ids, rows): (Vec<u64>, Vec<Row>) = (held(&ROWS).iter())
        .filter(|w| w.data == data)
        .map(|w| (w.id, w.row.clone()))
        .unzip();
    if !rows.is_empty() {
        if let Err(e) = write(conn, &rows) {
            keep_beside(&data);
            return Err(e);
        }
        if !conn.is_autocommit() {
            return Ok(());
        }
    }
    let mut files = held(&FILES);
    let mut waiting = held(&ROWS);
    let written: std::collections::HashSet<u64> = ids.into_iter().collect();
    waiting.retain(|w| !written.contains(&w.id));
    let more = waiting.iter().any(|w| w.data == data);
    drop(waiting);
    if !more {
        files.retain(|f| {
            if f.data != data {
                return true;
            }
            if let Err(e) = std::fs::remove_file(&f.path) {
                tracing::warn!("a file with what may not be saved could not be taken away: {e}");
            }
            false
        });
    }
    Ok(())
}

/// Writes what waits and is in no file yet into this process's own file. When that cannot be done
/// either it waits in memory only, and the log says so.
fn keep_beside(data: &Path) {
    if data.as_os_str().is_empty() {
        return;
    }
    let mut files = held(&FILES);
    let (mut ids, mut text) = (std::collections::HashSet::new(), String::new());
    for w in held(&ROWS).iter().filter(|w| !w.kept && w.data == data) {
        ids.insert(w.id);
        text.push_str(&line_of(&w.row).to_string());
        text.push('\n');
    }
    if ids.is_empty() {
        return;
    }
    match append(&mut files, data, &text) {
        Ok(()) => {
            for w in held(&ROWS).iter_mut().filter(|w| ids.contains(&w.id)) {
                w.kept = true;
            }
        }
        Err(e) => tracing::error!(
            problem = %format!("{e:#}"),
            files = ids.len(),
            "what may not be saved is only in memory: it could not be written beside the index"
        ),
    }
}

fn append(files: &mut Vec<Beside>, data: &Path, text: &str) -> Result<()> {
    let own = file_name();
    if !files
        .iter()
        .any(|f| f.data == data && f.path == data.join(&own))
    {
        files.push(open_own(data, &own)?);
    }
    let f = (files.iter_mut())
        .find(|f| f.data == data && f.path == data.join(&own))
        .ok_or_else(|| anyhow!("no file"))?;
    // A line cut short by a stop or a full disk never takes the next one with it.
    let len = f.file.metadata()?.len();
    if len > 0 {
        let mut last = [0u8];
        f.file.seek(SeekFrom::Start(len - 1))?;
        f.file.read_exact(&mut last)?;
        if last != *b"\n" {
            f.file.write_all(b"\n")?;
        }
    }
    f.file.write_all(text.as_bytes())?;
    f.file.sync_all()?;
    Ok(())
}

fn file_name() -> String {
    format!("unsaved-{}.jsonl", std::process::id())
}

/// This process's own file, with its lock. The name can be there from an earlier process with the
/// same number: its lines stay.
fn open_own(data: &Path, name: &str) -> Result<Beside> {
    let path = data.join(name);
    let file = (File::options().read(true).append(true).create(true))
        .mode(0o600)
        .open(&path)
        .context("cannot open the file beside the index")?;
    if !lock(&file, &path)? {
        return Err(anyhow!("another program holds the file beside the index"));
    }
    // Its name is on the disk before anything rests on it.
    File::open(data)?.sync_all()?;
    Ok(Beside {
        data: data.to_path_buf(),
        path,
        file,
    })
}

/// Takes the lock of a file beside the index. False when another holds it, or took the file away
/// in this instant.
fn lock(file: &File, path: &Path) -> Result<bool> {
    match flock(file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {}
        Err(rustix::io::Errno::WOULDBLOCK) => return Ok(false),
        Err(e) => return Err(e.into()),
    }
    let (is, there) = (file.metadata()?, std::fs::metadata(path));
    Ok(there.is_ok_and(|t| (t.dev(), t.ino()) == (is.dev(), is.ino())))
}

/// At the program's start: what earlier programs left beside the index waits here again. A file
/// goes only once the index has it all (`flush`); one of a program that still runs is read and
/// left to it.
pub(super) fn take_up(conn: &Connection) -> Result<()> {
    let data = data_of(conn);
    if data.as_os_str().is_empty() {
        return Ok(());
    }
    let mut files = held(&FILES);
    for e in std::fs::read_dir(&data)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        if !name.starts_with("unsaved-")
            || !name.ends_with(".jsonl")
            || files.iter().any(|f| f.path == path)
        {
            continue;
        }
        match take_one(&data, &path) {
            Ok(None) => {}
            Ok(Some(f)) => files.push(f),
            Err(e) => {
                tracing::error!(problem = %format!("{e:#}"), file = name, "what may not be saved could not be read from beside the index");
            }
        }
    }
    Ok(())
}

fn take_one(data: &Path, path: &Path) -> Result<Option<Beside>> {
    let mut file = File::options().read(true).append(true).open(path)?;
    let ours = lock(&file, path)?;
    let mut text = Vec::new();
    file.read_to_end(&mut text)?;
    let mut rows = Vec::new();
    for line in text.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        match serde_json::from_slice(line).ok().as_ref().and_then(row_of) {
            Some(row) => rows.push(row),
            None => {
                tracing::warn!("a line of what may not be saved was cut short, and is passed by")
            }
        }
    }
    held(&ROWS).extend(rows.into_iter().map(|row| Waiting {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        data: data.to_path_buf(),
        kept: true,
        row,
    }));
    Ok(ours.then(|| Beside {
        data: data.to_path_buf(),
        path: path.to_path_buf(),
        file,
    }))
}

fn line_of(r: &Row) -> Value {
    json!({
        "place": r.place, "path": hex::encode(&r.path), "folder": r.folder, "is": r.is,
        "mount": r.mount, "at": r.at, "up": r.up,
    })
}

fn row_of(v: &Value) -> Option<Row> {
    let is = v["is"].as_array()?;
    let is: Vec<i64> = is.iter().filter_map(Value::as_i64).collect();
    Some(Row {
        place: v["place"].as_str()?.to_string(),
        path: hex::decode(v["path"].as_str()?).ok()?,
        folder: v["folder"].as_bool()?,
        is: is.try_into().ok()?,
        mount: v["mount"].as_i64(),
        at: v["at"].as_i64()?,
        up: v["up"].as_i64()?,
    })
}
