//! Copy to Archive, one file: skipped, or copied into a part-file and then named or taken
//! away again.

use super::run::{Item, Known, Outcome};
use super::*;
use std::cell::{Cell, RefCell};

/// One drive file: copied into a part-file while it is fingerprinted, then kept, or taken away
/// when the Archive has it. A file an earlier scan matched is read first, and is not copied when
/// the Archive's file still holds what was read. Never left out by a fingerprint from before,
/// the drive's or the Archive's (rulings CK B1, CL 2): both files are read, or the Archive's has
/// a mark that holds.
#[allow(clippy::too_many_arguments)]
pub(super) fn one_file(
    source: &Source,
    park: &Folder,
    target_path: &[u8],
    maker: &Maker,
    parts: &Parts,
    it: &mut Item,
    known: Option<&Known>,
    archive: &mut Archive,
    gate: &Gate,
    picked: bool,
    beat: &dyn Fn() -> Result<bool>,
) -> Result<Outcome> {
    let mut laps = super::Laps::new(it.n);
    let shown = lossy(&it.rel);
    let (above, name) = split(&it.rel);
    let from_dir = source.dir(&above, &shown)?;
    laps.lap("folder");
    let st = from_dir.stat(&name, &shown)?;
    laps.lap("stat");
    if st.kind != Kind::File {
        return refuse(format!("{shown} is not a plain file any more"));
    }
    // Empty is what it is now, not only what it was when the drive was listed: a program may
    // have filled it since. Its facts are kept as they are at its turn.
    if it.size == 0 && st.size == 0 {
        return Ok(Outcome {
            n: it.n,
            state: "empty",
            hash: None,
            archive: None,
            how: None,
            gaps: false,
        });
    }
    (it.size, it.mtime_ns) = (st.size, st.mtime_ns);
    (it.ctime_ns, it.ino) = (Some(st.ctime_ns), Some(st.ino));
    // What an earlier scan found only says which file is likely in the Archive.
    let known =
        known.filter(|k| k.holds_for(st.size, st.mtime_ns, Some(st.ctime_ns), Some(st.ino)));
    let src = from_dir.open(&name, &shown)?;
    laps.lap("open");
    // How it will be told apart. `compare` is Some when the copy must be compared after it is
    // made (with the files a quick fingerprint left, or with every file of its size).
    let (how, compare): (Decided, Option<Option<Among>>) = if !archive.has_size(st.size) {
        (Decided::Size, None)
    } else {
        match src.quick(st.size, &shown)? {
            Some(q) => {
                let among = archive.quick_matches(st.size, &q)?;
                if among.is_empty() {
                    (Decided::Quick, None)
                } else {
                    (Decided::Full, Some(Some(among)))
                }
            }
            None => (Decided::Full, Some(None)),
        }
    };
    laps.lap("quick");
    if known.is_some_and(|k| k.have)
        && let Some(among) = &compare
        && let SrcFile::Drive(fd) = &src
    {
        let mine = match hash_fd(fd, gate) {
            Ok(h) => h,
            Err(e) if e.is::<Stopped>() => return Err(e),
            Err(e) => return refuse(format!("{shown}: cannot be read ({e})")),
        };
        // Changed while it was read: it is copied, which looks at that again.
        let as_it_was = disk::stat_fd(fd).is_ok_and(|is| is.five_facts() == st.five_facts());
        if as_it_was && let Some(at) = archive.find(st.size, &mine, among.as_ref(), gate)? {
            return Ok(Outcome {
                n: it.n,
                state: "have",
                hash: Some(mine),
                archive: Some(at),
                how: Some(how),
                gaps: false,
            });
        }
        laps.lap("read before");
    }
    let free = free_space(park).unwrap_or(i64::MAX);
    if free < st.size.saturating_add(KEEP_FREE) {
        return Err(Refusal::not_allowed(format!(
            "the Archive is nearly full ({} free)",
            size_words(free)
        ))
        .into());
    }
    let file_mode = park.stat_self().map(|s| s.mode & 0o666).unwrap_or(0o644) | 0o600;
    // The part-file sits in the deepest folder of the target that is there already; the
    // target and the folders below it are made only for a file that is kept, as it is about
    // to arrive (3a must-fix d): a copy that brings nothing makes no folder.
    let (part, written) =
        match parts.make_from(&src, park, &it.n.to_string(), file_mode, st.mtime_ns, beat) {
            Ok(made) => made,
            Err(e) if e.downcast_ref::<rustix::io::Errno>() == Some(&rustix::io::Errno::NOSPC) => {
                return Err(Refusal::not_allowed("the Archive is full").into());
            }
            // The share stopped answering: the part-file is gone already (`disk` takes it away,
            // only while it is that very file), and the copy stops.
            Err(e) if e.is::<ShareStopped>() || e.is::<StopAsked>() || e.is::<Stopped>() => {
                return Err(e);
            }
            Err(e) => return Err(anyhow!("{shown}: cannot be copied ({e})")),
        };
    laps.lap("copy");
    // From here on the part-file goes again on every way out but its naming.
    let unnamed = Unnamed {
        parts,
        dir: park,
        part: &part,
        done: Cell::new(false),
    };
    let after = from_dir.stat_after(&name)?;
    laps.lap("stat after");
    if !after.is_some_and(|a| {
        a.size == st.size
            && a.mtime_ns == st.mtime_ns
            && a.ctime_ns == st.ctime_ns
            && a.ino == st.ino
    }) {
        return refuse(format!(
            "{shown}: it changed on the {} while it was copied, so the copy was taken away",
            source.word()
        ));
    }
    // All of it, by its size: a disk or a driver that ends a file early gives no error for it.
    let copied = match part.open(park).and_then(|fd| disk::stat_fd(&fd)) {
        Ok(w) => w.size,
        Err(e) => return refuse(format!("{shown}: cannot read the copy back ({e})")),
    };
    if copied != st.size {
        return refuse(format!(
            "{shown}: the {} did not give the whole file, so the copy was taken away",
            source.word()
        ));
    }
    // A copy whose content the Archive has: taken away again, nothing kept.
    if let Some(among) = compare
        && let Some(at) = archive.find(st.size, &written, among.as_ref(), gate)?
    {
        return Ok(Outcome {
            n: it.n,
            state: "have",
            hash: Some(written),
            archive: Some(at),
            how: Some(how),
            gaps: src.has_gaps(),
        });
    }
    // New: the copy is read back from the Archive and compared before it gets its name.
    let back = match part.open(park) {
        Ok(fd) => fd,
        Err(e) => return refuse(format!("{shown}: cannot read the copy back ({e})")),
    };
    let got = hash_fd(&back, gate)?;
    if !part.read_back_as(&got, None, &written) {
        return refuse(format!(
            "{shown}: the copy did not match the {}, so it was taken away",
            source.word()
        ));
    }
    let dir_rel = above.join(&b'/');
    let dir = maker.folder(&crate::paths::join(target_path, &dir_rel))?;
    // Its name: the same as on the drive, or " (2)" when another file has it. The same name
    // with the same content is this file, copied before a restart.
    let mut final_name = name.clone();
    let mut k = 2;
    loop {
        match dir.stat_maybe(&final_name).map_err(|e| anyhow!("{e}"))? {
            None => break,
            Some(there) => {
                let there_at = rel_with(&dir_rel, &final_name);
                let there_at = [target_path, b"/", there_at.as_slice()].concat();
                if there.kind == Kind::File
                    && there.size == st.size
                    && !unsaved::is(maker.conn, &Place::Archive, &dir, &there_at, &there)?
                {
                    let same = dir
                        .open_file(&final_name)
                        .ok()
                        .and_then(|fd| hash_fd(&fd, gate).ok())
                        .is_some_and(|h| h == written);
                    if same {
                        // Now: its part-name may be used below.
                        unnamed.away();
                        // Named before a restart, perhaps, and nobody knows whether that name was
                        // saved: in the job's own new folder it is named once more, and so is the
                        // very file the job was making when it was cut. Another file of a folder
                        // the person picked may be theirs, and is never renamed: there its folder
                        // is saved.
                        let cut = super::cut::files(maker.conn, maker.job)?;
                        let saved = if picked
                            && !cut.iter().any(|c| (c.dev, c.ino) == (there.dev, there.ino))
                        {
                            let saved = dir.sync().is_ok();
                            if !saved {
                                unsaved::note(
                                    maker.conn,
                                    &Place::Archive,
                                    &dir,
                                    &there_at,
                                    &there,
                                )?;
                            }
                            saved
                        } else {
                            let as_copied = (there.size, there.mtime_ns);
                            let how = unsaved::name_again(
                                maker.conn,
                                &Place::Archive,
                                &dir,
                                &there_at,
                                &part.name,
                                &there,
                                as_copied,
                            )?;
                            super::cut::settled(maker.conn, maker.job, there.dev, there.ino)?;
                            matches!(how, unsaved::Again::Saved)
                        };
                        if !saved {
                            return refuse(format!(
                                "{shown}: its copy may not be saved on the Archive's disk. Check the disk, and keep the original"
                            ));
                        }
                        // In the job's own new folder it is this file, copied before a
                        // restart. In a folder the person picked it may be theirs: it is
                        // counted as there already, not as copied (safety review 2b NIT 5).
                        return Ok(Outcome {
                            n: it.n,
                            state: if picked { "have" } else { "copied" },
                            hash: Some(written),
                            archive: Some(
                                [
                                    target_path,
                                    b"/",
                                    rel_with(&dir_rel, &final_name).as_slice(),
                                ]
                                .concat(),
                            ),
                            how: Some(how),
                            gaps: src.has_gaps(),
                        });
                    }
                }
                final_name = with_number(&name, k);
                k += 1;
            }
        }
    }
    let at: Vec<u8> = [
        target_path,
        b"/",
        rel_with(&dir_rel, &final_name).as_slice(),
    ]
    .concat();
    match part.name_as(park, &dir, &final_name, "drive_copy_rename") {
        Ok(disk::Renamed::Saved) => {
            unnamed.done.set(true);
            if let Ok(made) = dir.stat(&final_name) {
                unsaved::named(maker.conn, &Place::Archive, &dir, &at, &made, true);
            }
        }
        Ok(disk::Renamed::Unsaved) => {
            unnamed.done.set(true);
            // It stays, known as such; the list of files not copied has it, and the drive's file
            // is not said to be in the Archive.
            let st = dir.stat(&final_name).unwrap_or(disk::Stat {
                size: st.size,
                mtime_ns: st.mtime_ns,
                dev: part.dev,
                ino: part.ino,
                ..Default::default()
            });
            unsaved::note(maker.conn, &Place::Archive, &dir, &at, &st)?;
            // Its part-file waited in a folder above, perhaps: that save may be the one that
            // failed.
            let waited: Option<Vec<u8>> = maker.conn.query_row(
                "SELECT part_dir FROM drive_copies WHERE id=?1",
                [maker.job],
                |r| r.get(0),
            )?;
            if let Some(waited) = waited.filter(|w| *w != crate::shield::parent(&at)) {
                unsaved::note_near(maker.conn, &Place::Archive, park, &waited)?;
            }
            return refuse(format!(
                "{shown}: its copy may not be saved on the Archive's disk. Check the disk, and keep the original"
            ));
        }
        Err(e) => return Err(anyhow!("{shown}: cannot be named ({e})")),
    }
    // What the job made, written down as it is now (device, inode, size, both times) with the
    // fingerprint read back from it: a second equal file of the drive may become a second name
    // of it in this job, proved by this record (planning AG MUST 3). Only the very file that
    // was named; anything else at the name is not written down.
    if let Ok(made) = dir.stat(&final_name)
        && made.kind == Kind::File
        && (made.dev, made.ino) == (part.dev, part.ino)
    {
        // A record that cannot be written makes no second name of this file; the file stays.
        if let Err(e) = maker.conn.execute(
            "INSERT OR REPLACE INTO drive_copy_made(copy,n,path,dev,ino,size,mtime_ns,ctime_ns,hash)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                maker.job,
                it.n,
                at,
                made.dev,
                made.ino,
                made.size,
                made.mtime_ns,
                made.ctime_ns,
                got
            ],
        ) {
            tracing::warn!(copy = maker.job, "what the copy made was not written down: {e}");
        }
    }
    Ok(Outcome {
        n: it.n,
        state: "copied",
        hash: Some(written),
        archive: Some(
            [
                target_path,
                b"/",
                rel_with(&dir_rel, &final_name).as_slice(),
            ]
            .concat(),
        ),
        how: Some(how),
        gaps: src.has_gaps(),
    })
}

/// A part-file that has no name yet: it goes again when this is let go of, whatever ended the
/// work on it, so no error can leave it among the person's files. The next file's part-file
/// takes its place in the job's row, and then nothing would find it any more.
struct Unnamed<'a> {
    parts: &'a Parts<'a>,
    dir: &'a Folder,
    part: &'a Part,
    done: Cell<bool>,
}

impl Unnamed<'_> {
    fn away(&self) {
        if !self.done.replace(true) {
            self.parts.drop(self.dir, self.part);
        }
    }
}

impl Drop for Unnamed<'_> {
    fn drop(&mut self) {
        self.away();
    }
}

/// Takes away this job's part-file left by a cut: only the one written down with the job, at
/// the top of its folder, and only while its name, device and inode all match. The note is
/// let go only once the part-file is gone or is known not to be ours; when the folder cannot
/// be opened or the file system refuses, the note stays and this is an error, so the next
/// start tries again (safety review 2b #3).
pub(super) fn clean_parts(conn: &Connection, root: &Folder, id: i64, target: &[u8]) -> Result<()> {
    clean(conn, root, id, target, true)
}

/// The part-file written down with a copy: its name, device and inode.
type Noted = (Option<Vec<u8>>, Option<i64>, Option<i64>);

pub(super) fn part_noted(conn: &Connection, id: i64) -> Result<Noted> {
    Ok(conn.query_row(
        "SELECT part_name,part_dev,part_ino FROM drive_copies WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?)
}

/// `clean_parts` as the copy ends. `before`: what was written down as it began to run. Another
/// part-file is one it made itself since, and it saw what became of that one: it is no file the
/// copy was cut at.
pub(super) fn clean_at_end(
    conn: &Connection,
    root: &Folder,
    id: i64,
    target: &[u8],
    before: &Noted,
) -> Result<()> {
    let own = part_noted(conn, id)? != *before
        || conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM drive_copy_made m JOIN drive_copies c ON c.id=m.copy
                WHERE c.id=?1 AND (m.dev,m.ino)=(c.part_dev,c.part_ino))",
            [id],
            |r| r.get(0),
        )?;
    clean(conn, root, id, target, !own)
}

fn clean(conn: &Connection, root: &Folder, id: i64, target: &[u8], cut: bool) -> Result<()> {
    type Row = (Noted, Option<Vec<u8>>, Option<i64>);
    let ((name, dev, ino), at, up): Row = conn.query_row(
        "SELECT part_name,part_dev,part_ino,part_dir,part_up FROM drive_copies WHERE id=?1",
        [id],
        |r| Ok(((r.get(0)?, r.get(1)?, r.get(2)?), r.get(3)?, r.get(4)?)),
    )?;
    if let (Some(name), Some(dev), Some(ino)) = (name, dev, ino) {
        // The folder the part-file was made in, as written down; a copy from before this
        // version made it at the top of its target.
        let folder = at.as_deref().unwrap_or(target);
        let dir = root.open_names(&split_all(folder)).map_err(|e| {
            anyhow!(
                "the folder {} cannot be opened ({e}), and a part-file of TidyDrive may still be in it",
                lossy(folder)
            )
        })?;
        let part = Part { name, dev, ino };
        let removed = part
            .remove(&dir)
            .map_err(|e| anyhow!("a part-file of TidyDrive could not be taken away ({e})"))?;
        if !removed && cut {
            // It has its name already, perhaps: `one_file` knows it by this.
            super::cut::add(conn, id, &part, up)?;
        }
    }
    conn.execute(
        "UPDATE drive_copies SET part_name=NULL, part_dev=NULL, part_ino=NULL WHERE id=?1",
        [id],
    )?;
    Ok(())
}

/// At start: every part-file still written down with a copy is taken away, whatever became of
/// the copy (stopped while stopping, failed, or a clean-up that did not work last time).
pub fn clean_left_parts(conn: &Connection, engine: &Engine) -> Result<()> {
    let rows: Vec<(i64, Vec<u8>)> = conn
        .prepare("SELECT id,target FROM drive_copies WHERE part_name IS NOT NULL ORDER BY id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    if rows.is_empty() {
        return Ok(());
    }
    let root = engine.root()?;
    for (id, target) in rows {
        if let Err(e) = clean_parts(conn, &root, id, &target) {
            tracing::warn!(
                copy = id,
                "a part-file is not taken away yet, tried again at the next start: {e}"
            );
        }
    }
    Ok(())
}

/// Makes the folders of a copy's target that are missing, each written down with the copy:
/// its path before it is made, its device and inode once it is there (3a must-fix a, ruling
/// Q(f) term 2), so they are the copy's own also after a restart (`Landing::made_by`). A name
/// someone else made meanwhile is used, never taken for the copy's own (M6: EEXIST is an
/// error of `make_new_folder`). The record is not in `dirs` or `files`.
pub(super) struct Maker<'a> {
    pub(super) conn: &'a Connection,
    pub(super) job: i64,
    pub(super) root: &'a Folder,
    /// The copy's own folder, found at the start as the very folder it must be (planning AG
    /// MUST 1, file 15 G), with its path now. Folders are then made only below it, from this
    /// open folder: it, and every folder above it, are never made again.
    pub(super) top: Option<(Vec<u8>, Folder)>,
    /// For a later job on an old copy: the folders below the copy's folder (as on the drive)
    /// that its own list says it had. One it had and that is gone, or another one now, was
    /// taken away by a person: it is never made again (backlog 19 a).
    pub(super) had: Option<std::collections::HashSet<Vec<u8>>>,
    /// The copy's own new folder while it is not made yet: only this job may make it. One that is
    /// there by then is somebody's (`FolderTaken`).
    pub(super) to_make: RefCell<Option<Vec<u8>>>,
}

/// The new folder of a copy came to be there before the copy made it.
#[derive(Debug)]
pub(super) struct FolderTaken;
impl std::fmt::Display for FolderTaken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the folder named in the Plan was taken by then")
    }
}
impl std::error::Error for FolderTaken {}

/// Why a left-out file of such a folder gets no second name.
pub(super) const TAKEN_AWAY: &str = "this folder of the copy was moved or removed since";

impl Maker<'_> {
    /// Whether a folder on the way from the copy's folder down to `path` was in the copy and
    /// is not there any more as that very folder: the copy's record names it (its device and
    /// inode), or, where nothing was written down (copies made before 3a), its list has a file
    /// that arrived at or below it.
    pub(super) fn taken_away(&self, path: &[u8]) -> Result<bool> {
        let (Some(had), Some((top, open))) = (&self.had, &self.top) else {
            return Ok(false);
        };
        if !crate::paths::within(path, top) {
            return Ok(false);
        }
        let mut at = Some(open.open_self().map_err(|e| anyhow!("{e}"))?);
        let (mut so_far, mut below) = (top.clone(), Vec::new());
        for name in split_all(&path[top.len()..]) {
            so_far = crate::paths::join(&so_far, &name);
            below = crate::paths::join(&below, &name);
            let made: Option<(Option<i64>, Option<i64>)> = self
                .conn
                .prepare_cached("SELECT dev,ino FROM drive_copy_folders WHERE copy=?1 AND path=?2")?
                .query_row(params![self.job, so_far], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            at = match &at {
                None => None,
                Some(f) => match f.open(&name) {
                    Ok(next) => Some(next),
                    Err(rustix::io::Errno::NOENT) => None,
                    // A file or a link has its name now: what was there is gone.
                    Err(rustix::io::Errno::NOTDIR | rustix::io::Errno::LOOP) => {
                        return Ok(true);
                    }
                    Err(e) => return Err(anyhow!("cannot open the folder {}: {e}", lossy(&name))),
                },
            };
            let gone = match (&made, &at) {
                (None, None) => had.contains(&below),
                (Some(_), None) => true,
                (Some((Some(dev), Some(ino))), Some(f)) => {
                    let st = f.stat_self().map_err(|e| anyhow!("{e}"))?;
                    (st.dev, st.ino) != (*dev, *ino)
                }
                (_, Some(_)) => false,
            };
            if gone {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn folder(&self, path: &[u8]) -> Result<Folder> {
        if self.taken_away(path)? {
            return refuse(TAKEN_AWAY);
        }
        let (mut at, mut so_far, rest) = match &self.top {
            Some((top, open)) => {
                if !crate::paths::within(path, top) {
                    return refuse(format!(
                        "{} is outside the folder of this copy",
                        lossy(path)
                    ));
                }
                let rest = path[top.len()..].to_vec();
                (
                    open.open_self()
                        .map_err(|e| anyhow!("cannot open the folder of this copy: {e}"))?,
                    top.clone(),
                    rest,
                )
            }
            None => (
                self.root
                    .open_self()
                    .map_err(|e| anyhow!("cannot open the Archive: {e}"))?,
                Vec::new(),
                path.to_vec(),
            ),
        };
        for name in split_all(&rest) {
            so_far = crate::paths::join(&so_far, &name);
            let may_be_gone = || {
                refuse(format!(
                    "the folder {} may not be saved on the Archive's disk. Check the disk",
                    lossy(&so_far)
                ))
            };
            let there = at.stat_maybe(&name).map_err(|e| anyhow!("{e}"))?;
            let own = self.to_make.borrow().as_ref() == Some(&so_far);
            if own && there.is_some() {
                return Err(FolderTaken.into());
            }
            if let Some(st) = &there {
                if unsaved::is(self.conn, &Place::Archive, &at, &so_far, st)? {
                    return may_be_gone();
                }
            } else {
                let st = at.stat_self().map_err(|e| anyhow!("{e}"))?;
                self.conn.execute(
                    "INSERT OR REPLACE INTO drive_copy_folders(copy,path,dev,ino) VALUES(?1,?2,NULL,NULL)",
                    params![self.job, so_far],
                )?;
                match disk::make_new_folder(&at, &name, st.mode | 0o700) {
                    Ok(()) => {
                        let _ = at.set_folder_owner_mode(&name, st.mode & 0o7777, st.uid, st.gid);
                        let made = at.stat(&name).map_err(|e| anyhow!("{e}"))?;
                        unsaved::named(self.conn, &Place::Archive, &at, &so_far, &made, true);
                        self.conn.execute(
                            "UPDATE drive_copy_folders SET dev=?3, ino=?4 WHERE copy=?1 AND path=?2",
                            params![self.job, so_far, made.dev, made.ino],
                        )?;
                        if own {
                            *self.to_make.borrow_mut() = None;
                        }
                    }
                    Err(rustix::io::Errno::EXIST) if own => return Err(FolderTaken.into()),
                    // Made by someone else just now: it is used, but it is not the copy's own.
                    Err(rustix::io::Errno::EXIST) => {}
                    Err(_) if matches!(at.stat_maybe(&name), Ok(Some(_))) => {
                        unsaved::folder_made(self.conn, &Place::Archive, &at, &so_far)?;
                        return may_be_gone();
                    }
                    Err(e) => {
                        return Err(anyhow!("cannot make the folder {}: {e}", lossy(&name)));
                    }
                }
            }
            at = at
                .open(&name)
                .map_err(|e| anyhow!("cannot open the folder {}: {e}", lossy(&name)))?;
        }
        Ok(at)
    }
}

/// The deepest folder at or above `path` that is there now, and its path: where a copy's
/// part-files wait while the target itself may not be made yet (3a must-fix d).
pub(super) fn deepest_there(root: &Folder, path: &[u8]) -> Result<(Folder, Vec<u8>)> {
    let names = split_all(path);
    let mut at = root
        .open_self()
        .map_err(|e| anyhow!("cannot open the Archive: {e}"))?;
    let mut so_far: Vec<u8> = Vec::new();
    for name in names {
        match at.open(&name) {
            Ok(next) => {
                at = next;
                so_far = crate::paths::join(&so_far, &name);
            }
            Err(rustix::io::Errno::NOENT) => break,
            Err(e) => return Err(anyhow!("cannot open the folder {}: {e}", lossy(&name))),
        }
    }
    Ok((at, so_far))
}
