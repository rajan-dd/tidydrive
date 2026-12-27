//! Files and folders that have their name, but whose folder could not be saved on the disk after
//! the naming (ruling CY 2): they may be gone after a power cut or an unplug. The folder saved
//! later proves nothing, as the kernel says a write error once and then forgets it. So such a
//! file is never finished, never lets its original go, and is no proof and no kept copy
//! anywhere, until the disk was opened anew: then what is there was read from the disk.
//!
//! `unsaved_new` and `unsaved_again` (`TABLE`) keep the index right whoever writes a row, an
//! older program too: a row of such a file has the status `unsaved` and no fingerprint.

use super::disk::{Folder, Kind, Stat};
use crate::places::Place;
use anyhow::{Result, anyhow};
use rusqlite::{Connection, params};

pub const TABLE: &str = "
CREATE TABLE IF NOT EXISTS unsaved(
  id INTEGER PRIMARY KEY AUTOINCREMENT, place TEXT NOT NULL, path BLOB NOT NULL, folder INTEGER NOT NULL,
  dev INTEGER NOT NULL, ino INTEGER NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL,
  mount INTEGER, at INTEGER NOT NULL, up INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS unsaved_file ON unsaved(dev, ino);
CREATE INDEX IF NOT EXISTS unsaved_path ON unsaved(path);
CREATE TRIGGER IF NOT EXISTS unsaved_new AFTER INSERT ON files
  WHEN new.status IN ('ok','added') AND EXISTS(SELECT 1 FROM unsaved u WHERE u.dev=new.dev AND u.ino=new.ino
    AND u.place='archive' AND u.size=new.size AND u.mtime_ns=new.mtime_ns) BEGIN
  UPDATE files SET status='unsaved', partial_hash=NULL, full_hash=NULL, hashed_at=NULL WHERE id=new.id; END;
CREATE TRIGGER IF NOT EXISTS unsaved_again AFTER UPDATE OF status,full_hash,partial_hash,ino ON files
  WHEN (new.status IN ('ok','added') OR (new.status='unsaved' AND coalesce(new.full_hash,new.partial_hash) IS NOT NULL))
    AND EXISTS(SELECT 1 FROM unsaved u WHERE u.dev=new.dev AND u.ino=new.ino
    AND u.place='archive' AND u.size=new.size AND u.mtime_ns=new.mtime_ns) BEGIN
  UPDATE files SET status='unsaved', partial_hash=NULL, full_hash=NULL, hashed_at=NULL WHERE id=new.id; END;
";

/// Seconds since the machine itself started, by its kernel's own clock: it goes on rising when a
/// container or this program starts again, and when the clock of the day is put right. (Not
/// /proc/uptime, which can be the container's own, and not the boot id, which a container can
/// get anew.) None when it cannot be read, or counts from somewhere else (a time namespace).
fn up() -> Option<i64> {
    use rustix::time::{DynamicClockId, clock_gettime_dynamic};
    if super::failpoint::fails("since_boot") {
        return None;
    }
    let moved = std::fs::read_to_string("/proc/self/timens_offsets").ok()?;
    let by = moved.lines().find_map(|l| l.strip_prefix("boottime"))?;
    if by.split_whitespace().ne(["0", "0"]) {
        return None;
    }
    let now = clock_gettime_dynamic(DynamicClockId::Boottime).ok()?;
    Some(now.tv_sec)
}

/// The time since the machine started is written down again for all that is noted, never an
/// earlier one: a lower one later says that the machine started again.
fn up_again(conn: &Connection, up: i64) -> Result<()> {
    conn.prepare_cached("UPDATE unsaved SET up=?1 WHERE typeof(up)<>'integer' OR up<?1")?
        .execute([up])?;
    Ok(())
}

/// The mount a drive's folder is on: a drive plugged in again has another. None for the Archive,
/// whose mount in a container says nothing about the disk below it.
fn mount(place: &Place, dir: &Folder) -> Option<i64> {
    match place {
        Place::Archive => None,
        _ => crate::drives::change::mount_of(dir)
            .ok()?
            .id
            .map(|m| m as i64),
    }
}

/// One line of `unsaved`.
struct Row {
    place: String,
    path: Vec<u8>,
    folder: bool,
    is: [i64; 4],
    mount: Option<i64>,
    at: i64,
    up: i64,
}

/// What could not be written down when it was found. Whoever asks writes it first (`settle`), and
/// gets no answer while that cannot be done: nobody takes such a file for a kept copy meanwhile.
static LATER: std::sync::Mutex<Vec<Row>> = std::sync::Mutex::new(Vec::new());

fn waiting() -> std::sync::MutexGuard<'static, Vec<Row>> {
    LATER.lock().unwrap_or_else(|e| e.into_inner())
}

/// Writes down that what stands at `path` of `place` (seen as `st`, in the open folder `dir`)
/// has its name and may not be on the disk. Of a folder, everything below it too: it would be
/// gone with it. All of it or nothing; what cannot be written waits in `LATER`.
pub fn note(conn: &Connection, place: &Place, dir: &Folder, path: &[u8], st: &Stat) -> Result<()> {
    let rows = rows_of(place, dir, path, st);
    let done = write(conn, &rows);
    if done.is_err() {
        waiting().extend(rows);
    }
    done
}

/// As `note`, where nothing can be written now.
pub fn note_later(place: &Place, dir: &Folder, path: &[u8], st: &Stat) {
    let rows = rows_of(place, dir, path, st);
    waiting().extend(rows);
}

/// Writes down what waits for it. In a step of somebody else, which may be taken back, it is not
/// written, and that is an error too.
fn settle(conn: &Connection) -> Result<()> {
    let mut rows = waiting();
    if rows.is_empty() {
        return Ok(());
    }
    if !conn.is_autocommit() {
        return Err(anyhow!("what may not be saved is not written down yet"));
    }
    write(conn, &rows)?;
    rows.clear();
    Ok(())
}

fn rows_of(place: &Place, dir: &Folder, path: &[u8], st: &Stat) -> Vec<Row> {
    let (mount, up) = (mount(place, dir), up());
    let row = |path: &[u8], st: &Stat| Row {
        place: place.word(),
        path: path.to_vec(),
        folder: st.kind == Kind::Folder,
        is: [st.dev, st.ino, st.size, st.mtime_ns],
        mount,
        at: crate::db::now(),
        up: up.unwrap_or(0),
    };
    let mut rows = vec![row(path, st)];
    if st.kind != Kind::Folder {
        return rows;
    }
    let (_, name) = super::verify::split(path);
    // What cannot be read is under a folder that is written down, and that is asked too.
    let mut todo: Vec<(Vec<u8>, Folder)> = dir
        .open(&name)
        .ok()
        .map(|d| (path.to_vec(), d))
        .into_iter()
        .collect();
    while let Some((at, dir)) = todo.pop() {
        for name in dir.names().unwrap_or_default() {
            let Ok(st) = dir.stat(&name) else { continue };
            let path = crate::paths::join(&at, &name);
            if matches!(st.kind, Kind::File | Kind::Folder) {
                rows.push(row(&path, &st));
            }
            if st.kind == Kind::Folder {
                todo.extend(dir.open(&name).ok().map(|d| (path, d)));
            }
        }
    }
    rows
}

fn write(conn: &Connection, rows: &[Row]) -> Result<()> {
    // Test builds only: it cannot be written down.
    if super::failpoint::fails("unsaved_note") {
        return Err(anyhow!("a test made it fail"));
    }
    super::reindex::in_one(conn, || {
        let mut add = conn.prepare_cached(
            "INSERT INTO unsaved(place,path,folder,dev,ino,size,mtime_ns,mount,at,up)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        )?;
        // A scan beside may have listed the name before this: its row is written again, and
        // `unsaved_again` puts it right.
        let mut again =
            conn.prepare_cached("UPDATE files SET status=status WHERE dev=?1 AND ino=?2")?;
        for r in rows {
            let [dev, ino, size, mtime] = r.is;
            add.execute(params![
                r.place, r.path, r.folder, dev, ino, size, mtime, r.mount, r.at, r.up
            ])?;
            if r.place == "archive" && !r.folder {
                again.execute([dev, ino])?;
            }
        }
        if let Some(up) = up() {
            up_again(conn, up)?;
        }
        Ok(())
    })
}

/// Why a copy may not be the one that stays.
#[derive(Debug, Clone)]
pub struct NotKept {
    pub why: String,
    /// Nobody could be asked now: this says nothing about the copy, so it is asked again later.
    pub later: bool,
}

impl From<String> for NotKept {
    fn from(why: String) -> Self {
        NotKept { why, later: false }
    }
}

impl std::fmt::Display for NotKept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

/// Whether the index can be asked what may not be saved.
pub fn can_ask(conn: Option<&Connection>) -> bool {
    conn.is_some_and(|c| settle(c).is_ok())
}

/// The folders of the Archive that may not be saved, with what still waits to be written down.
pub fn folders(conn: &Connection) -> Result<Vec<Vec<u8>>> {
    let mut all: Vec<Vec<u8>> = conn
        .prepare_cached("SELECT path FROM unsaved WHERE place='archive' AND folder")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let archive = Place::Archive.word();
    all.extend(
        (waiting().iter())
            .filter(|r| r.folder && r.place == archive)
            .map(|r| r.path.clone()),
    );
    Ok(all)
}

/// Whether one of these folders (`folders`) is on the way to `path`, or, when that is a folder,
/// is it or lies in it.
pub fn touches(folders: &[Vec<u8>], path: &[u8], folder: bool) -> bool {
    use crate::paths::at_or_below;
    (folders.iter()).any(|f| at_or_below(path, f) || (folder && at_or_below(f, path)))
}

/// Whether the copy at `path` of the Archive may be the one that stays while another goes: Err
/// with the reason when it may not be on the disk, itself, a file or folder in it (`inside`, by
/// device and inode; a folder by its path too), or a folder on its way. When nobody can be asked
/// it is no kept copy either.
pub fn may_keep(
    conn: Option<&Connection>,
    root: &Folder,
    path: &[u8],
    folder: bool,
    inside: &super::verify::Content,
) -> Result<(), NotKept> {
    let asked = || -> Result<bool> {
        let conn = conn.ok_or_else(|| anyhow!("the index cannot be opened"))?;
        settle(conn)?;
        let mut noted =
            conn.prepare_cached("SELECT dev,ino,folder,path FROM unsaved WHERE place='archive'")?;
        let mut rows = noted.query([])?;
        while let Some(r) = rows.next()? {
            let id = (r.get(0)?, r.get(1)?);
            let in_it = match r.get(2)? {
                false => inside.inodes.contains(&id),
                true => {
                    let at: Vec<u8> = r.get(3)?;
                    folder && (inside.folders.contains(&id) || crate::paths::at_or_below(&at, path))
                }
            };
            if in_it {
                return Ok(false);
            }
        }
        let way = if folder {
            path.to_vec()
        } else {
            crate::shield::parent(path).to_vec()
        };
        Ok(on_the_way(conn, &Place::Archive, root, &way)?.is_none())
    };
    match asked() {
        Ok(true) => Ok(()),
        Ok(false) => Err("may not be saved on the disk".to_string().into()),
        Err(e) => {
            tracing::warn!(problem = %format!("{e:#}"), "nobody could say whether a kept copy is saved");
            Err(NotKept {
                why: "cannot be checked now".into(),
                later: true,
            })
        }
    }
}

/// A drive's place as a version before this one wrote it, by the drive's number alone.
fn word_before(place: &Place) -> String {
    match place {
        Place::Drive(key) => match crate::drives::number_in(key) {
            Some(number) => Place::Drive(number.to_string()).word(),
            None => place.word(),
        },
        _ => place.word(),
    }
}

/// Whether what is seen as `st` at `path` of `place`, in the open folder `dir`, may not be on the
/// disk. By its path too: a Windows format gives a file another number when it likes.
pub fn is(conn: &Connection, place: &Place, dir: &Folder, path: &[u8], st: &Stat) -> Result<bool> {
    settle(conn)?;
    let folder = st.kind == Kind::Folder;
    let mounts: Vec<Option<i64>> = conn
        .prepare_cached(
            "SELECT mount FROM unsaved WHERE place IN (?1,?8) AND ((dev=?2 AND ino=?3) OR path=?4)
                AND folder=?5 AND (folder OR (size=?6 AND mtime_ns=?7))",
        )?
        .query_map(
            params![
                place.word(),
                st.dev,
                st.ino,
                path,
                folder,
                st.size,
                st.mtime_ns,
                word_before(place)
            ],
            |r| r.get(0),
        )?
        .collect::<Result<_, _>>()?;
    if mounts.is_empty() {
        return Ok(false);
    }
    let now = mount(place, dir);
    Ok(mounts
        .iter()
        .any(|m| m.is_none() || now.is_none() || *m == now))
}

/// The folder on the way from `root` down to `path`, itself too, that may not be on the disk:
/// what goes into it may be gone with it.
pub fn on_the_way(
    conn: &Connection,
    place: &Place,
    root: &Folder,
    path: &[u8],
) -> Result<Option<Vec<u8>>> {
    settle(conn)?;
    let any: bool = conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM unsaved WHERE folder AND place IN (?1,?2))")?
        .query_row([place.word(), word_before(place)], |r| r.get(0))?;
    if !any {
        return Ok(None);
    }
    let mut dir = root.open_self().map_err(|e| anyhow!("{e}"))?;
    let mut at: Vec<u8> = Vec::new();
    for name in path.split(|b| *b == b'/').filter(|n| !n.is_empty()) {
        at = crate::paths::join(&at, name);
        let Some(st) = dir.stat_maybe(name).map_err(|e| anyhow!("{e}"))? else {
            return Ok(None);
        };
        if is(conn, place, &dir, &at, &st)? {
            return Ok(Some(at));
        }
        dir = dir.open(name).map_err(|e| anyhow!("{e}"))?;
    }
    Ok(None)
}

/// A folder just made at `name` of `dir` (`path` of `place`) whose making could not be saved: it goes
/// again while it is empty, and is written down for where it cannot.
pub fn folder_made(conn: &Connection, place: &Place, dir: &Folder, path: &[u8]) -> Result<()> {
    let (_, name) = super::verify::split(path);
    if let Ok(Some(st)) = dir.stat_maybe(&name)
        && st.kind == Kind::Folder
    {
        note(conn, place, dir, path, &st)?;
        let _ = super::disk::remove_made_folder(dir, &name, st.dev, st.ino);
    }
    Ok(())
}

/// Whether what was put back at `path` may not be on the disk, asked again later: written down as
/// such, or its folder cannot be saved now.
pub fn at_risk(conn: &Connection, place: &Place, root: &Folder, path: &[u8]) -> Result<bool> {
    let f = super::verify::find(root, path).map_err(|e| anyhow!("{e}"))?;
    if is(conn, place, &f.parent, path, &f.stat)? {
        return Ok(true);
    }
    if f.parent.sync().is_err() {
        note(conn, place, &f.parent, path, &f.stat)?;
        return Ok(true);
    }
    Ok(false)
}

/// What became of a file that a stop of the program found with its name, but not written down.
pub enum Again {
    /// The name was given once more, and is on the disk.
    Saved,
    /// It may not be on the disk.
    Unsaved,
    /// Its name was taken in that instant; it is gone, and copied afresh.
    Gone,
}

/// A file of a job found with its name at `path` (seen as `st`) that no line says was named: a
/// stop came in that instant, and nobody knows whether its folder was saved. A folder saved
/// now would prove nothing after an error nobody saw, so the file goes back to its part-name
/// and is named afresh: its name is written again, and that save counts. Only while it has the
/// size and modified time it was copied with (`as_copied`): changed since, it is somebody's
/// work, and stays as it is.
pub fn name_again(
    conn: &Connection,
    place: &Place,
    dir: &Folder,
    path: &[u8],
    part: &[u8],
    st: &Stat,
    as_copied: (i64, i64),
) -> Result<Again> {
    if is(conn, place, dir, path, st)? {
        return Ok(Again::Unsaved);
    }
    let (_, name) = super::verify::split(path);
    let unsaved = || -> Result<Again> {
        note(conn, place, dir, path, st)?;
        Ok(Again::Unsaved)
    };
    if (st.size, st.mtime_ns) != as_copied {
        return unsaved();
    }
    let part = super::transfer::Part {
        name: part.to_vec(),
        dev: st.dev,
        ino: st.ino,
    };
    let back = super::disk::rename_new_told(
        dir,
        &name,
        dir,
        &part.name,
        "files_unname",
        (part.dev, part.ino),
    );
    let first = match back {
        Ok(how) => how,
        Err(_) => return unsaved(),
    };
    match part.name_as(dir, dir, &name, "files_name_again") {
        Ok(super::disk::Renamed::Saved) if first == super::disk::Renamed::Saved => Ok(Again::Saved),
        Ok(_) => unsaved(),
        Err(e) if e != rustix::io::Errno::EXIST => unsaved(),
        Err(_) => {
            part.remove(dir).map_err(|e| anyhow!("{e}"))?;
            Ok(Again::Gone)
        }
    }
}

/// Whether the modified time of a copy is still the one it was given: some of the formats of a
/// drive keep it to 2 seconds, or to a part of the billionth, so there it is not the very same.
pub fn as_given(fs: crate::places::FsKind, now: i64, given: i64) -> bool {
    now == given || (fs.windows() && now.abs_diff(given) <= 2_000_000_000)
}

/// Whether a copy at `path` below `root` may not be on the disk, itself or by a folder on its
/// way. One that cannot be looked at is not said to be there.
pub fn doubt(conn: &Connection, place: &Place, root: &Folder, path: &[u8]) -> Result<bool> {
    settle(conn)?;
    let any: bool = conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM unsaved WHERE place=?1)")?
        .query_row([place.word()], |r| r.get(0))?;
    if !any {
        return Ok(false);
    }
    let Ok(f) = super::verify::find(root, path) else {
        return Ok(true);
    };
    Ok(is(conn, place, &f.parent, path, &f.stat)?
        || on_the_way(conn, place, root, crate::shield::parent(path))?.is_some())
}

/// What became of a thing whose put back was cut right after its rename.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Out {
    /// At its place, and its name is on the disk.
    Saved,
    /// At its place, and it may not be on the disk.
    Unsaved,
    /// In the Safe Bin again: its name was taken in that instant.
    InBin,
    /// The disk does not say where it is.
    Unknown,
}

/// A thing found at its place (`name` in `dir`), while the books say that it was being put back:
/// nobody knows whether its name was saved, and a folder saved now would prove nothing (ruling
/// CY 2). It goes into the Safe Bin (`key` in `bin`) and out again, so its name is written once
/// more, and that save counts.
pub fn out_again(bin: &Folder, key: &[u8], dir: &Folder, name: &[u8], is: (i64, i64)) -> Out {
    use super::disk::{Renamed, rename_new_told};
    let step = "put_back_again";
    let first = rename_new_told(dir, name, bin, key, step, is);
    let both = first.and_then(|first| Ok((first, rename_new_told(bin, key, dir, name, step, is)?)));
    if matches!(both, Ok((Renamed::Saved, Renamed::Saved))) {
        Out::Saved
    } else if dir.holds(name, is) {
        Out::Unsaved
    } else if bin.holds(key, is) {
        Out::InBin
    } else {
        Out::Unknown
    }
}

/// Whether a file of the Archive, seen as `st`, may not be on the disk.
pub fn in_archive(conn: &Connection, st: &Stat) -> Result<bool> {
    settle(conn)?;
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM unsaved WHERE dev=?1 AND ino=?2 AND place='archive'
                AND NOT folder AND size=?3 AND mtime_ns=?4)",
        )?
        .query_row(params![st.dev, st.ino, st.size, st.mtime_ns], |r| r.get(0))?)
}

/// At the program's start: what was written down before the machine itself last started is let
/// go, as every disk was opened anew since. Only a time since that start (`up`) lower than the one
/// written down says so; without a time that can be read all of it stays. The folders are listed
/// again, so that what is still there counts again, and what is not is gone from the index.
pub fn at_start(conn: &Connection) -> Result<()> {
    let Some(up) = up() else {
        tracing::warn!(
            "the time since the machine started cannot be read: what may not be saved stays noted"
        );
        return Ok(());
    };
    let paths: Vec<(i64, String, Vec<u8>)> = conn
        .prepare("SELECT id,place,path FROM unsaved WHERE typeof(up)='integer' AND up>?1")?
        .query_map([up], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (id, place, path) in paths {
        if place == "archive" {
            super::reindex::want(conn, &[(crate::shield::parent(&path), false)])?;
        }
        conn.execute("DELETE FROM unsaved WHERE id=?1", [id])?;
    }
    up_again(conn, up)
}

/// What the person must keep while a file may not be saved.
#[derive(Debug, Clone, Copy)]
pub enum Keep {
    /// After a copy, a move or an upload.
    Original,
    /// After an Undo of a move, which brought the originals back.
    Copy,
    /// After a put back.
    Other,
}

/// " 2 files may not be saved on Test Drive: a.jpg, b.jpg." with the first five names; empty
/// when there is none.
pub fn words(paths: &[&[u8]], place: &str, keep: Keep) -> String {
    let Some(some) = (!paths.is_empty()).then(|| {
        paths
            .iter()
            .take(5)
            .map(|p| super::lossy(p))
            .collect::<Vec<_>>()
            .join(", ")
    }) else {
        return String::new();
    };
    let more = match paths.len() {
        n if n > 5 => format!(" and {} more", n - 5),
        _ => String::new(),
    };
    format!(
        " But {} may not be saved on {place}: {some}{more}. Check the disk, and keep {}.",
        super::count(paths.len() as i64, "file", "files"),
        match (keep, paths.len()) {
            (Keep::Original, 1) => "the original",
            (Keep::Original, _) => "the originals",
            (Keep::Copy, 1) => "the copy",
            (Keep::Copy, _) => "the copies",
            (Keep::Other, 1) => "any other copy of it",
            (Keep::Other, _) => "any other copies of them",
        }
    )
}
