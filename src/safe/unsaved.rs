//! Files and folders that have their name, but whose folder could not be saved on the disk after
//! the naming (ruling CY 2): they may be gone after a power cut or an unplug. The folder saved
//! later proves nothing, as the kernel says a write error once and then forgets it. So such a
//! file is never finished, never lets its original go, and is no proof and no kept copy
//! anywhere, until the disk was opened anew: then what is there was read from the disk.
//!
//! `unsaved_new` and `unsaved_again` (`TABLE`) keep the index right whoever writes a row, an
//! older program too: a row of such a file has the status `unsaved` and no fingerprint.
//!
//! `unsaved_off_path` holds the lines whose path another thing has now, its name saved well: such
//! a line still speaks of its own file, by device and inode, and no more of what is at its path.

use super::disk::{Folder, Kind, Renamed, Stat};
use super::{unsaved_near, unsaved_wait};
use crate::places::Place;
use anyhow::{Result, anyhow};
use rusqlite::{Connection, params};

pub const TABLE: &str = "
CREATE TABLE IF NOT EXISTS unsaved(
  id INTEGER PRIMARY KEY AUTOINCREMENT, place TEXT NOT NULL, path BLOB NOT NULL, folder INTEGER NOT NULL,
  dev INTEGER NOT NULL, ino INTEGER NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL,
  mount INTEGER, at INTEGER NOT NULL, up INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS unsaved_off_path(id INTEGER PRIMARY KEY);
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
    up_ns().map(|up| up / 1_000_000_000)
}

/// `up`, in billionths of a second.
pub fn up_ns() -> Option<i64> {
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
    Some(now.tv_sec * 1_000_000_000 + now.tv_nsec as i64)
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
#[derive(Clone)]
pub(super) struct Row {
    pub(super) place: String,
    pub(super) path: Vec<u8>,
    pub(super) folder: bool,
    /// Device, inode, size and modified time.
    pub(super) is: [i64; 4],
    pub(super) mount: Option<i64>,
    pub(super) at: i64,
    pub(super) up: i64,
}

/// Writes down that what stands at `path` of `place` (seen as `st`, in the open folder `dir`)
/// has its name and may not be on the disk, as the save of `dir` failed. Of a folder, everything
/// below it too: it would be gone with it. And the files of `dir` that may have been in the same
/// save (`unsaved_near`). It waits (`unsaved_wait`) from before the first try, and all who ask get
/// no answer until the index has it: nobody takes such a file for a kept copy meanwhile.
pub fn note(conn: &Connection, place: &Place, dir: &Folder, path: &[u8], st: &Stat) -> Result<()> {
    wait_for(
        &unsaved_wait::data_of(conn),
        place,
        dir,
        path,
        st,
        How::Failed,
    );
    unsaved_wait::flush(conn, true, write)
}

/// As `note`, for a thing put back out of the Safe Bin. When it cannot be written down, the books
/// of the Safe Bin do not say "put back", and the next start finds it there and names it again:
/// that is its record, and none is made beside the index.
pub fn note_put_back(
    conn: &Connection,
    place: &Place,
    dir: &Folder,
    path: &[u8],
    st: &Stat,
) -> Result<()> {
    let data = unsaved_wait::data_of(conn);
    wait_for(&data, place, dir, path, st, How::PutBack);
    unsaved_wait::flush(conn, true, write)
}

/// As `note`, for what a stop left with its name: no save failed that anybody saw, so the other
/// files of the folder are as they were.
pub fn note_unsure(
    conn: &Connection,
    place: &Place,
    dir: &Folder,
    path: &[u8],
    st: &Stat,
) -> Result<()> {
    wait_for(
        &unsaved_wait::data_of(conn),
        place,
        dir,
        path,
        st,
        How::Unsure,
    );
    unsaved_wait::flush(conn, true, write)
}

/// `note` when a save of the folder was seen to fail (`failed`), else `note_unsure`.
pub fn note_as(
    conn: &Connection,
    place: &Place,
    dir: &Folder,
    path: &[u8],
    st: &Stat,
    failed: bool,
) -> Result<()> {
    match failed {
        true => note(conn, place, dir, path, st),
        false => note_unsure(conn, place, dir, path, st),
    }
}

/// `note_put_back` for a put back that a stop left open, now that somebody looked at it. The
/// other files of the folder are noted too only when a save of it was seen to fail (`failed`).
pub fn note_found_back(
    conn: &Connection,
    place: &Place,
    dir: &Folder,
    path: &[u8],
    st: &Stat,
    failed: bool,
) -> Result<()> {
    let how = if failed { How::PutBack } else { How::FoundBack };
    wait_for(&unsaved_wait::data_of(conn), place, dir, path, st, how);
    unsaved_wait::flush(conn, true, write)
}

/// As `note_put_back`, where there is no index to write to now.
pub fn note_later(place: &Place, dir: &Folder, path: &[u8], st: &Stat) {
    wait_for(&unsaved_wait::usual(), place, dir, path, st, How::PutBack);
}

/// As `note_found_back`, where there is no index to write to now.
pub fn note_found_later(place: &Place, dir: &Folder, path: &[u8], st: &Stat, failed: bool) {
    let how = if failed { How::PutBack } else { How::FoundBack };
    wait_for(&unsaved_wait::usual(), place, dir, path, st, how);
}

/// The save of the folder `path` of `place` failed while a thing went out of it.
pub fn note_near(conn: &Connection, place: &Place, dir: &Folder, path: &[u8]) -> Result<()> {
    let data = unsaved_wait::data_of(conn);
    unsaved_wait::add(&data, Look::at(place, dir).near(&data, dir, path), true);
    unsaved_wait::flush(conn, true, write)
}

/// As `note_near`, where there is no index at hand: it is written down by who asks next, or by
/// the worker's regular look.
pub fn note_near_later(place: &Place, dir: &Folder, path: &[u8]) {
    let data = unsaved_wait::usual();
    unsaved_wait::add(&data, Look::at(place, dir).near(&data, dir, path), true);
}

/// A thing of `place` was renamed or moved (`how`, from `disk::rename_new_told`): each of `from`
/// and `to` is the open folder and the thing's whole path. When a folder could not be saved, the
/// files that came into the one or the other since its last good save may not be on the disk.
/// When both were saved, the thing has its name for sure (`named`), and what was noted of another
/// one at that path before says nothing of it. The rename is done, so what cannot be written
/// down now waits, and is no error.
pub fn renamed(
    conn: &Connection,
    place: &Place,
    how: Renamed,
    from: (&Folder, &[u8]),
    to: (&Folder, &[u8]),
) {
    if how == Renamed::Saved {
        if let Ok(st) = to.0.stat(crate::paths::last_name(to.1)) {
            named(conn, place, to.0, to.1, &st, false);
        }
        return;
    }
    let (left, into) = (crate::shield::parent(from.1), crate::shield::parent(to.1));
    let mut near = vec![(to.0, into)];
    if left != into {
        near.push((from.0, left));
    }
    for (dir, path) in near {
        if let Err(e) = note_near(conn, place, dir, path) {
            tracing::warn!(problem = %format!("{e:#}"), "what a rename left in doubt waits to be written down");
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    /// The save of the folder failed.
    Failed,
    /// That too, and the Safe Bin's own books know of the thing.
    PutBack,
    /// Nobody saw whether it was saved.
    Unsure,
    /// That too, and the Safe Bin's own books know of the thing.
    FoundBack,
}

fn wait_for(data: &std::path::Path, place: &Place, dir: &Folder, path: &[u8], st: &Stat, how: How) {
    let look = Look::at(place, dir);
    // The thing itself first: a big folder takes a while to go through.
    let beside = matches!(how, How::Failed | How::Unsure);
    unsaved_wait::add(data, vec![look.row(path, st)], beside);
    unsaved_wait::add(data, look.below(dir, path, st), beside);
    if matches!(how, How::Failed | How::PutBack) {
        let mut near = look.near(data, dir, crate::shield::parent(path));
        near.retain(|r| r.path != path);
        unsaved_wait::add(data, near, true);
    }
}

/// The thing seen as `st` got its name at `path` of `place`, in the open folder `dir`, and that
/// name is on the disk. `fresh`: it was made for this, and never had a name of its own before.
///
/// A line about another thing that was at this path before (somebody took that copy away) says
/// nothing of this one: from now on it speaks of its own file only. And the number of a fresh
/// file or folder is no other's: a line with that number is of one that is gone. Where the
/// numbers are made up as the mount likes (`times_untrusted`) only at this very path. What was
/// noted of a thing that is not fresh stays: naming it once more takes no doubt away. So where
/// the numbers do not hold, a line at the path of such a thing stays too: it can be its own.
pub fn named(conn: &Connection, place: &Place, dir: &Folder, path: &[u8], st: &Stat, fresh: bool) {
    unsaved_near::saved(dir, st);
    if let Err(e) = let_go(conn, place, dir, path, st, fresh) {
        tracing::warn!(problem = %format!("{e:#}"), "what was noted of an earlier copy stays noted");
    }
}

fn let_go(
    conn: &Connection,
    place: &Place,
    dir: &Folder,
    path: &[u8],
    st: &Stat,
    fresh: bool,
) -> Result<()> {
    settle(conn)?;
    let numbers_hold = !dir.times_untrusted().unwrap_or(true);
    let lines: Vec<(i64, bool, bool)> = conn
        .prepare_cached(
            "SELECT id, dev=?1 AND ino=?2, path=?4 FROM unsaved
              WHERE place=?3 AND ((dev=?1 AND ino=?2) OR path=?4)",
        )?
        .query_map(params![st.dev, st.ino, place.word(), path], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut over = false;
    for (id, own, here) in lines {
        if own && fresh && (here || numbers_hold) {
            conn.execute("DELETE FROM unsaved WHERE id=?1", [id])?;
            over = true;
        } else if !own && (fresh || numbers_hold) {
            off_path(conn, id)?;
        }
    }
    if st.kind == Kind::Folder && (fresh || numbers_hold) {
        let_go_below(conn, place, dir, path)?;
    }
    if over && *place == Place::Archive {
        super::reindex::want(conn, &[(crate::shield::parent(path), false)])?;
    }
    Ok(())
}

/// The line speaks of its own file only from now on.
fn off_path(conn: &Connection, id: i64) -> Result<()> {
    conn.prepare_cached("INSERT OR IGNORE INTO unsaved_off_path(id) VALUES(?1)")?
        .execute([id])?;
    Ok(())
}

/// The folder at `path` (in the open folder `dir`) has its name there, saved: a line about a path
/// below it that something else has now, or nothing, is of what was in the folder that was at
/// this path before.
fn let_go_below(conn: &Connection, place: &Place, dir: &Folder, path: &[u8]) -> Result<()> {
    // Every path below begins with "<path>/", and '0' is the byte after '/'.
    let (from, to) = ([path, b"/"].concat(), [path, b"0"].concat());
    let lines: Vec<(i64, Vec<u8>, (i64, i64))> = conn
        .prepare_cached(
            "SELECT id,path,dev,ino FROM unsaved WHERE place=?1 AND path>?2 AND path<?3
                AND id NOT IN (SELECT id FROM unsaved_off_path)",
        )?
        .query_map(params![place.word(), from, to], |r| {
            Ok((r.get(0)?, r.get(1)?, (r.get(2)?, r.get(3)?)))
        })?
        .collect::<Result<_, _>>()?;
    if lines.is_empty() {
        return Ok(());
    }
    let (_, name) = super::verify::split(path);
    let folder = dir.open(&name).map_err(|e| anyhow!("{e}"))?;
    for (id, at, is) in lines {
        match super::verify::find(&folder, &at[from.len()..]) {
            Ok(f) if (f.stat.dev, f.stat.ino) == is => {}
            Ok(_) | Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => {
                off_path(conn, id)?;
            }
            // Nobody can say what is there: the line stays as it is.
            Err(_) => {}
        }
    }
    Ok(())
}

/// Writes down what waits. An error when that cannot be done, also in a step of somebody else,
/// which may be taken back, and while another is at it: then nobody can say now.
fn settle(conn: &Connection) -> Result<()> {
    unsaved_wait::flush(conn, false, |conn, rows| {
        if !conn.is_autocommit() {
            return Err(anyhow!("what may not be saved is not written down yet"));
        }
        write(conn, rows)
    })
}

/// The data folder what is found belongs in, when no index can be opened (`note_later`).
pub fn belongs_in(data: &std::path::Path) {
    unsaved_wait::set_usual(data);
}

/// The whole looks at big folders that are owed (`unsaved_near`) are made, and what they find
/// waits to be written down.
fn look_whole() {
    for (data, dir, path, files) in unsaved_near::owed() {
        let rows = Look::at(&Place::Archive, &dir).rows(&path, files);
        unsaved_wait::add(&data, rows, true);
    }
}

/// The worker's regular look, and a clean stop: what waits is written down, though nobody asks.
pub fn write_waiting(open: impl FnOnce() -> Result<Connection>) {
    look_whole();
    if !unsaved_wait::any_at_all() {
        return;
    }
    if let Err(e) = open().and_then(|conn| unsaved_wait::flush(&conn, true, write)) {
        tracing::warn!(problem = %format!("{e:#}"), "what may not be saved still waits to be written down");
    }
}

/// What all rows of one look at a place have in common.
struct Look {
    place: String,
    mount: Option<i64>,
    at: i64,
    up: Option<i64>,
}

impl Look {
    fn at(place: &Place, dir: &Folder) -> Look {
        Look {
            place: place.word(),
            mount: mount(place, dir),
            at: crate::db::now(),
            up: up(),
        }
    }

    fn row(&self, path: &[u8], st: &Stat) -> Row {
        Row {
            place: self.place.clone(),
            path: path.to_vec(),
            folder: st.kind == Kind::Folder,
            is: [st.dev, st.ino, st.size, st.mtime_ns],
            mount: self.mount,
            at: self.at,
            up: self.up.unwrap_or(0),
        }
    }

    /// The files of `dir` (`path`) that may have been in the save of it that failed.
    fn near(&self, data: &std::path::Path, dir: &Folder, path: &[u8]) -> Vec<Row> {
        let at = (self.place == Place::Archive.word()).then_some((data, path));
        self.rows(path, unsaved_near::in_doubt(dir, self.up, at))
    }

    fn rows(&self, path: &[u8], files: Vec<(Vec<u8>, Stat)>) -> Vec<Row> {
        (files.iter())
            .map(|(name, st)| self.row(&crate::paths::join(path, name), st))
            .collect()
    }

    /// Everything below the folder at `path`, in the open folder `dir`.
    fn below(&self, dir: &Folder, path: &[u8], st: &Stat) -> Vec<Row> {
        let mut rows = Vec::new();
        if st.kind != Kind::Folder {
            return rows;
        }
        let Ok(up) = dir.open_self() else {
            return rows;
        };
        // What cannot be read is under a folder that is written down, and that is asked too.
        let (_, name) = super::verify::split(path);
        let mut todo = crate::below::Below::default();
        todo.add(up, vec![(name, path.to_vec())]);
        while let Some((up, (name, at))) = todo.pop() {
            let Ok(dir) = up.open(&name) else { continue };
            let mut inside = Vec::new();
            for name in dir.names().unwrap_or_default() {
                let Ok(st) = dir.stat(&name) else { continue };
                let path = crate::paths::join(&at, &name);
                if matches!(st.kind, Kind::File | Kind::Folder) {
                    rows.push(self.row(&path, &st));
                }
                if st.kind == Kind::Folder {
                    inside.push((name, path));
                }
            }
            todo.add(dir, inside);
        }
        rows
    }
}

fn write(conn: &Connection, rows: &[Row]) -> Result<()> {
    // Test builds only: it cannot be written down.
    if super::failpoint::fails("unsaved_note") {
        return Err(anyhow!("a test made it fail"));
    }
    super::reindex::in_one(conn, || {
        // The same line again (a stop came before its file beside the index was taken away) is
        // one line.
        let mut add = conn.prepare_cached(
            "INSERT INTO unsaved(place,path,folder,dev,ino,size,mtime_ns,mount,at,up)
             SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10 WHERE NOT EXISTS(SELECT 1 FROM unsaved
               WHERE path=?2 AND place=?1 AND folder=?3 AND dev=?4 AND ino=?5 AND size=?6
                 AND mtime_ns=?7 AND mount IS ?8 AND up<=?11)",
        )?;
        // A scan beside may have listed the name before this: its row is written again, and
        // `unsaved_again` puts it right.
        let mut again =
            conn.prepare_cached("UPDATE files SET status=status WHERE dev=?1 AND ino=?2")?;
        let now = up().unwrap_or(0);
        for r in rows {
            let [dev, ino, size, mtime] = r.is;
            add.execute(params![
                r.place, r.path, r.folder, dev, ino, size, mtime, r.mount, r.at, r.up, now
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
    // What waits first: it can go into the index between the two.
    let mut all = unsaved_wait::folders(conn, &Place::Archive.word());
    let noted: Vec<Vec<u8>> = conn
        .prepare_cached(
            "SELECT path FROM unsaved WHERE place='archive' AND folder
                AND id NOT IN (SELECT id FROM unsaved_off_path)",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    all.extend(noted);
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
        look_whole();
        settle(conn)?;
        let mut noted =
            conn.prepare_cached(
                "SELECT dev,ino,folder,CASE WHEN id NOT IN (SELECT id FROM unsaved_off_path) THEN path END
                   FROM unsaved WHERE place='archive'",
            )?;
        let mut rows = noted.query([])?;
        while let Some(r) = rows.next()? {
            let id = (r.get(0)?, r.get(1)?);
            let in_it = match r.get(2)? {
                false => inside.inodes.contains(&id),
                true => {
                    let at: Option<Vec<u8>> = r.get(3)?;
                    folder
                        && (inside.folders.contains(&id)
                            || at.is_some_and(|at| crate::paths::at_or_below(&at, path)))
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
            "SELECT mount FROM unsaved WHERE place IN (?1,?8) AND ((dev=?2 AND ino=?3)
                  OR (path=?4 AND id NOT IN (SELECT id FROM unsaved_off_path)))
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
    look_whole();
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
    // Of the other files of the folder nothing is known to be wrong while no save of it failed.
    let unsaved = |failed: bool| -> Result<Again> {
        note_as(conn, place, dir, path, st, failed)?;
        Ok(Again::Unsaved)
    };
    if (st.size, st.mtime_ns) != as_copied {
        return unsaved(false);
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
        Err(_) => return unsaved(false),
    };
    let first_failed = first == super::disk::Renamed::Unsaved;
    match part.name_as(dir, dir, &name, "files_name_again") {
        Ok(super::disk::Renamed::Saved) if !first_failed => {
            let st = dir.stat(&name).unwrap_or(*st);
            named(conn, place, dir, path, &st, false);
            Ok(Again::Saved)
        }
        Ok(_) => unsaved(true),
        Err(e) if e != rustix::io::Errno::EXIST => unsaved(first_failed),
        Err(_) => {
            if first_failed {
                note_near(conn, place, dir, crate::shield::parent(path))?;
            }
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
    look_whole();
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
/// more, and that save counts. Gives too whether a save was seen to fail.
pub fn out_again(
    bin: &Folder,
    key: &[u8],
    dir: &Folder,
    name: &[u8],
    is: (i64, i64),
) -> (Out, bool) {
    use super::disk::{Renamed, rename_new_told};
    let step = "put_back_again";
    let first = rename_new_told(dir, name, bin, key, step, is);
    let second = first.and_then(|_| rename_new_told(bin, key, dir, name, step, is));
    let failed = [first, second].contains(&Ok(Renamed::Unsaved));
    let out = if !failed && second == Ok(Renamed::Saved) {
        Out::Saved
    } else if dir.holds(name, is) {
        Out::Unsaved
    } else if bin.holds(key, is) {
        Out::InBin
    } else {
        Out::Unknown
    };
    (out, failed)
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
///
/// Before that, what earlier programs could only write beside the index goes into it.
pub fn at_start(conn: &Connection) -> Result<()> {
    if let Err(e) = unsaved_wait::take_up(conn).and_then(|_| unsaved_wait::flush(conn, true, write))
    {
        tracing::warn!(problem = %format!("{e:#}"), "what may not be saved still waits to be written down");
    }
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
    conn.execute(
        "DELETE FROM unsaved_off_path WHERE id NOT IN (SELECT id FROM unsaved)",
        [],
    )?;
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
