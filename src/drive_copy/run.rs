//! Copy to Archive, the job: the worker goes through the job's own list of the drive, file by
//! file, writing down what became of each, and goes on after a restart where it was.

use super::ended::{End, end};
use super::file::{
    FolderTaken, Maker, clean_at_end, clean_parts, deepest_there, one_file, part_noted,
};
use super::landing::Landing;
use super::listed::{aside, brought_before, drop_aside, keep_chosen, take_place, ticks_words};
use super::lists::{Lists, archive_paths_for, list_path, write_lists};
use super::*;

pub(super) struct CopyRow {
    pub(super) drive: String,
    pub(super) part: String,
    pub(super) label: String,
    pub(super) path: String,
    pub(super) who: String,
    pub(super) who_key: String,
    pub(super) target: Vec<u8>,
    pub(super) step: String,
    pub(super) own_scan: Option<i64>,
    /// Into a folder the person picked: the lists go to the data folder.
    pub(super) picked: bool,
    /// What the person chose to copy; None is the whole drive.
    pub(super) pick: Option<pick::Chosen>,
    /// Files the Archive has already are shown in the copy's folder as second names (file 15 D).
    pub(super) names: bool,
    /// A copy from a Windows share: the device of the share's mount at the Plan.
    pub(super) source_dev: Option<i64>,
    /// And the kernel's id of that mount at the Plan.
    pub(super) source_mnt: Option<i64>,
    /// The mark of the drive the Plan was made for (`drives/mark.rs`).
    pub(super) mark: Option<String>,
}

impl CopyRow {
    /// A copy from a Windows share (`drive` is "share:<key>"; never a drive's UUID).
    pub(super) fn on_share(&self) -> bool {
        self.drive.starts_with("share:")
    }
}

/// Runs Copy to Archive. A restart goes on where it was: the files done are known from the
/// job's own list of the drive. Returns whether anything may have changed in the Archive.
pub fn run_copy(conn: &Connection, engine: &Engine, gate: &Gate, id: i64) -> Result<bool> {
    // Second names for a copy made before (file 15 G): a job of its own.
    let names_of: Option<i64> =
        conn.query_row("SELECT names_of FROM drive_copies WHERE id=?1", [id], |r| {
            r.get(0)
        })?;
    if let Some(old) = names_of {
        return super::old::run_names(conn, engine, gate, id, old);
    }
    let (row, state, pick) = conn.query_row(
        "SELECT drive,part,label,path,who,target,step,own_scan,state,who_key,picked,pick,names,source_dev,source_mnt,mark
           FROM drive_copies WHERE id=?1",
        [id],
        |r| {
            Ok((
                CopyRow {
                    drive: r.get(0)?,
                    part: r.get(1)?,
                    label: r.get(2)?,
                    path: r.get(3)?,
                    who: r.get(4)?,
                    target: r.get(5)?,
                    step: r.get(6)?,
                    own_scan: r.get(7)?,
                    who_key: r.get(9)?,
                    picked: r.get(10)?,
                    pick: None,
                    names: r.get(12)?,
                    source_dev: r.get(13)?,
                    source_mnt: r.get(14)?,
                    mark: r.get(15)?,
                },
                r.get::<_, String>(8)?,
                r.get::<_, Option<String>>(11)?,
            ))
        },
    )?;
    let mut row = row;
    if let Some(text) = pick {
        // A choice that cannot be read any more copies nothing rather than everything.
        let p: Pick = serde_json::from_str(&text)
            .map_err(|_| Refusal::new("The choice of what to copy cannot be read."))?;
        row.pick = Some(p.read()?);
    }
    if state == "stopping" {
        let began = super::ended::stop_waiting(conn, engine, id)?;
        // A list that was being made again when TidyDrive was stopped.
        drop_aside(conn)?;
        super::plan::forget_other_folder(conn, id)?;
        return Ok(began);
    }
    if !matches!(state.as_str(), "waiting" | "running") {
        return Ok(false);
    }
    let first = state == "waiting";
    // The folder named in the Plan may be taken since the press, also while TidyDrive was
    // stopped: then the next free name, as long as nothing of this copy is in it.
    if !row.picked
        && let Ok(root) = engine.root()
        && !super::plan::has_begun(conn, &root, id, &row.target)?
    {
        row.target = super::plan::settle_target(conn, &root, id, row.target)?;
    }
    conn.execute(
        "UPDATE drive_copies SET state='running', started=coalesce(started,?2) WHERE id=?1",
        params![id, db::now()],
    )?;
    if first {
        engine.log(
            Some(conn),
            &row.who,
            "drive",
            "",
            &format!(
                "Copy to Archive began: {} into {}.",
                row.label,
                target_words(engine, &row.target)
            ),
            copy_detail(id, &row),
        )?;
    }
    let part = part_noted(conn, id)?;
    let result = copy_steps(conn, engine, gate, id, &row);
    // A share copy is never resumed (file 12 P 9): when TidyDrive stops in the middle of one,
    // it ends stopped now, so no deploy or undo busy check waits on it (ruling BT.2.9).
    if row.on_share()
        && let Err(e) = &result
        && e.is::<Stopped>()
    {
        if let Ok(root) = engine.root() {
            let _ = clean_at_end(conn, &root, id, &row.target, &part);
        }
        // Its History line ends too: a share copy never goes on later (code round 1, SHOULD 5).
        end(
            conn,
            engine,
            End {
                id,
                who: &row.who,
                state: "stopped",
                line: "Copy to Archive stopped: TidyDrive stopped. The files copied and checked so far stay in the Archive.",
                message: "TidyDrive stopped. The files copied and checked so far stay in the Archive.",
                detail: copy_detail(id, &row),
            },
        )?;
    }
    // A part-file that cannot be taken away now keeps its note: the next start tries again.
    if let Ok(root) = engine.root()
        && let Err(e) = clean_at_end(conn, &root, id, &row.target, &part)
    {
        tracing::warn!(copy = id, "{e}");
    }
    // A stop of the program is no end: the next start goes on, and has to know.
    if row.on_share() || !matches!(&result, Err(e) if e.is::<Stopped>()) {
        super::cut::at_end(conn, engine, id);
        // A list that was made beside the old one, when an error ended its making.
        drop_aside(conn)?;
    }
    let copied: i64 = conn.query_row("SELECT copied FROM drive_copies WHERE id=?1", [id], |r| {
        r.get::<_, i64>(0)
    })?;
    // Files brought before a restart count too, also when their originals changed since.
    let copied = match engine.root() {
        Ok(root) if copied == 0 => brought_before(conn, &root, id)?.len() as i64,
        _ => copied,
    };
    let after = if copied == 0 {
        "Nothing was copied."
    } else {
        "The files copied so far stay in the Archive."
    };
    let ran_to_its_end = matches!(&result, Ok(Some(_)));
    let (state, mut text) = match result {
        // A walk on a share stopped at a cap: what was copied stays, and the job is stopped at
        // a limit, never done (file 12 P 7).
        Ok(Some((text, true))) => ("stopped", text),
        Ok(Some((text, false))) => ("done", text),
        Ok(None) => ("stopped", format!("Copy to Archive stopped. {after}")),
        Err(e) if e.is::<Stopped>() => return Err(e),
        // The share stopped answering: stopped, never done, with what was copied (P 4).
        Err(e) if e.is::<ShareStopped>() => (
            "stopped",
            format!("Copy to Archive stopped: {e} {}", copied_words(conn, id)?),
        ),
        Err(e) => {
            let reason = match e.downcast_ref::<Refusal>() {
                Some(r) => r.text.clone(),
                None => e.to_string(),
            };
            // A reason may end in "?" already: no stop is added after it.
            let end = if reason.ends_with(['.', '?', '!']) {
                ""
            } else {
                "."
            };
            (
                "failed",
                format!("Copy to Archive stopped: {reason}{end} {after}"),
            )
        }
    };
    // Where the files are, when that is not where the Plan said (a copy at its end said it).
    if !ran_to_its_end && copied > 0 && super::plan::other_folder(conn, id)? {
        text.push_str(super::plan::OTHER_FOLDER);
    }
    super::plan::forget_other_folder(conn, id)?;
    end(
        conn,
        engine,
        End {
            id,
            who: &row.who,
            state,
            line: &text,
            message: &text,
            detail: copy_detail(id, &row),
        },
    )?;
    Ok(true)
}

/// What a History line of a copy holds: the copy, and for a copy from a share the share's key
/// (the plan's section 3: kind "drive" keeps its meaning).
fn copy_detail(id: i64, row: &CopyRow) -> Value {
    match row.drive.strip_prefix("share:") {
        Some(key) => json!({"copy": id, "share": key}),
        None => json!({"copy": id}),
    }
}

/// What a copy that stopped part-way kept, in words: "312 files copied and checked stay in
/// the Archive; it stopped at Photos/2019."
fn copied_words(conn: &Connection, id: i64) -> Result<String> {
    let (copied, at): (i64, Option<Vec<u8>>) = conn.query_row(
        "SELECT copied, (SELECT f.rel FROM drive_files f WHERE f.scan=drive_copies.own_scan
                           AND f.state IN ('listed','new') ORDER BY f.n LIMIT 1)
           FROM drive_copies WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let kept = if copied == 0 {
        "Nothing was copied.".to_string()
    } else {
        format!(
            "{} copied and checked stay in the Archive.",
            count(copied, "file", "files")
        )
    };
    Ok(match at {
        Some(at) => format!(
            "{kept} It stopped at {}; the list of files not copied is on the Drives and shares page.",
            lossy(&at)
        ),
        None => kept,
    })
}

/// The job's own list of the drive is closed: done, it stands for a finished scan (so Look
/// inside works and the drive shows as all in the Archive); otherwise it only keeps the
/// fingerprints it made.
pub(super) fn end_own_scan(conn: &Connection, id: i64, state: &str) -> Result<()> {
    conn.execute(
        "UPDATE drive_scans SET state=?2, step='', finished=?3,
                message=CASE WHEN ?2='done' THEN 'Made by Copy to Archive.' ELSE 'Copy to Archive did not finish.' END
          WHERE id=(SELECT own_scan FROM drive_copies WHERE id=?1) AND state='copying'",
        params![id, state, db::now()],
    )?;
    Ok(())
}

/// A share's list never stands for a scan: nothing of a share is trusted later (file 12 P 9),
/// and no "in the Archive" or "new" word is given on a share. A list of the chosen files only
/// does not stand for a scan of the whole drive: it is "partial", which the Plan and the Drives
/// page pass by (design review 2b #2); its fingerprints are still used by the next scan or copy.
pub(super) fn mark_partial(conn: &Connection, id: i64) -> Result<()> {
    conn.execute(
        "UPDATE drive_scans SET state='partial', message='Made by Copy to Archive of the chosen files only.'
          WHERE id=(SELECT own_scan FROM drive_copies
                     WHERE id=?1 AND (pick IS NOT NULL OR drive LIKE 'share:%'))",
        [id],
    )?;
    Ok(())
}

/// A fingerprint from an earlier scan or copy of the drive, with the facts the file had then.
pub(super) struct Known {
    pub(super) size: i64,
    pub(super) mtime_ns: i64,
    pub(super) ctime_ns: Option<i64>,
    pub(super) ino: Option<i64>,
    pub(super) have: bool,
}

impl Known {
    /// Whether the fingerprint still holds: the file has the same size, modified time, change
    /// time and inode, the facts the Archive's scan trusts. A program may change content and
    /// put size and modified time back (VeraCrypt does); the change time shows it. A fact
    /// that differs, or was not written down, means "read it again", never "the same".
    pub(super) fn holds_for(
        &self,
        size: i64,
        mtime_ns: i64,
        ctime_ns: Option<i64>,
        ino: Option<i64>,
    ) -> bool {
        self.size == size
            && self.mtime_ns == mtime_ns
            && self.ctime_ns.is_some()
            && self.ctime_ns == ctime_ns
            && self.ino.is_some()
            && self.ino == ino
    }
}

/// One file of the job's own list.
pub(super) struct Item {
    pub(super) n: i64,
    pub(super) rel: Vec<u8>,
    pub(super) size: i64,
    pub(super) mtime_ns: i64,
    pub(super) ctime_ns: Option<i64>,
    pub(super) ino: Option<i64>,
    pub(super) state: String,
}

/// Running figures of a copy.
#[derive(Default)]
pub(super) struct Tally {
    pub(super) done_files: i64,
    pub(super) done_bytes: i64,
    pub(super) copied: i64,
    pub(super) copied_bytes: i64,
    pub(super) skipped: i64,
    pub(super) skipped_bytes: i64,
    pub(super) failed: i64,
    pub(super) failed_bytes: i64,
    pub(super) empty: i64,
    /// Folders and names of the drive that could not be read (counted in `failed` too).
    pub(super) unread: i64,
    /// Files whose content is not on the drive: left out, named in the list, in no other count.
    pub(super) online: i64,
    pub(super) how: HowDecided,
    /// Files of a share with long parts of zeros.
    pub(super) gaps: super::ended::Gaps,
}

impl Tally {
    pub(super) fn count(&mut self, state: &str, size: i64) {
        self.done_files += 1;
        self.done_bytes += size;
        match state {
            "copied" => {
                self.copied += 1;
                self.copied_bytes += size;
            }
            "have" => {
                self.skipped += 1;
                self.skipped_bytes += size;
            }
            "empty" => self.empty += 1,
            // A folder or a name that could not be read: not copied, named in the list.
            crate::drives::scan::UNREAD => {
                self.unread += 1;
                self.failed += 1;
            }
            crate::drives::scan::ONLINE => self.online += 1,
            _ => {
                self.failed += 1;
                self.failed_bytes += size;
            }
        }
    }
}

/// What became of one drive file, to be written down with the next save.
pub(super) struct Outcome {
    pub(super) n: i64,
    pub(super) state: &'static str,
    pub(super) hash: Option<Vec<u8>>,
    pub(super) archive: Option<Vec<u8>>,
    /// How it was told apart from the Archive's files, or found among them.
    pub(super) how: Option<Decided>,
    /// Copied or there already, but long parts of it came as zeros (`SrcFile::has_gaps`).
    pub(super) gaps: bool,
}

pub(super) fn copy_steps(
    conn: &Connection,
    engine: &Engine,
    gate: &Gate,
    id: i64,
    row: &CopyRow,
) -> Result<Option<(String, bool)>> {
    // `others`: other parts of the drive that hold files, which this copy is not of.
    let (source, miss, others) = Source::open(conn, engine, row)?;
    let root = engine.root()?;
    if root.is_read_only().unwrap_or(true) {
        return refuse(format!("{} is mounted read-only", engine.config.root.name));
    }
    // The folder it goes into, checked again as the planner's rules are now (08): nothing is
    // made or copied when it fails. A person not known any more, or not family or the owner any
    // more (made a viewer, say), gets nothing.
    let Some(planner) = Seen::of_key(conn, &row.who_key)? else {
        return Err(Refusal::not_allowed(
            "the person who made the Plan may not copy into the Archive any more",
        )
        .into());
    };
    // This job's part-file left by a cut (a crash, a power cut) goes first.
    clean_parts(conn, &root, id, &row.target)?;
    crate::safe::failpoint::slow("drive_copy_begins");
    // A picked folder is found again by its index id (3a must-fix b): followed when TidyDrive
    // renamed or moved it, refused when it is gone; never made again at its old path.
    let mut target_path = if row.picked {
        super::plan::refind_target(conn, engine, id)?
    } else {
        row.target.clone()
    };
    let mut landing = Landing::load(conn, engine, &planner)?.made_by(conn, id)?;
    if row.picked {
        landing = landing.picked(&target_path);
    }
    // Written down before the first file; the pass lists the target again (`scan::owed`).
    crate::safe::reindex::want(conn, &[(&target_path, true)])?;
    landing.target(&target_path, !row.picked)?;
    if row.picked {
        super::plan::set_target(conn, id, &target_path)?;
    }
    // Nothing is made yet: part-files wait in the deepest folder of the target that is there,
    // and the target is made when the first file arrives (3a must-fix d).
    let (mut park, mut park_path) = deepest_there(&root, &target_path)?;
    conn.execute(
        "UPDATE drive_copies SET part_dir=?2, message='' WHERE id=?1",
        params![id, park_path],
    )?;
    let maker = Maker {
        conn,
        job: id,
        root: &root,
        top: None,
        had: None,
        to_make: std::cell::RefCell::new(
            (!row.picked && !super::plan::has_begun(conn, &root, id, &target_path)?)
                .then(|| target_path.clone()),
        ),
    };
    let parts = Parts { conn, job: id };
    let mut lists = Lists {
        parts: &parts,
        root: &root,
        target: target_path.clone(),
        paths: archive_paths_for(conn, &row.who_key)?,
        data: row.picked.then(|| list_path(&engine.config, id)),
        kept: list_path(&engine.config, id),
        to_make: Some(&maker.to_make),
        copy: id,
        names: row.names,
        share: row.on_share(),
        left: Default::default(),
        gaps: Default::default(),
        ticks: Default::default(),
    };
    // A walk on a share stopped at a cap: its words, said at the end (file 12 P 7).
    let mut cap: Option<String> = None;
    // Second names asked for, but not made because the walk passed a folder by for depth.
    let mut no_names = false;
    // Between blocks of a share's file and folders of its walk: the job's Stop.
    let beat = || -> Result<bool> { stopping(conn, "drive_copies", id, gate) };
    // What is read of the Archive to be sure is written down for the card, with the words of a
    // wait, and the job's Stop is asked for between blocks.
    let read_before: i64 = conn.query_row(
        "SELECT proof_bytes FROM drive_copies WHERE id=?1",
        [id],
        |r| r.get(0),
    )?;
    let proof_beat = |read: i64, words: &str| -> Result<bool> {
        conn.execute(
            "UPDATE drive_copies SET proof_bytes=?2, message=?3 WHERE id=?1",
            params![id, read, words],
        )?;
        beat()
    };
    let watch = crate::proved::Watch::new(&proof_beat, read_before);
    // Second names (file 15 E), when the person chose them.
    let mut linker = if row.names {
        Some(super::link::Linker::new(
            conn, engine, &root, id, id, &planner, gate, &watch,
        )?)
    } else {
        None
    };
    // 1. The job's own list of the drive. It is kept as a scan of the drive, so the next copy
    // or scan can use the fingerprints this one makes.
    let own = match row.own_scan {
        Some(own) => own,
        None => {
            conn.execute(
                "INSERT INTO drive_scans(drive,part,label,path,who,who_key,state,step,created,mark)
                 VALUES(?1,?2,?3,?4,?5,?6,'copying','list',?7,(SELECT mark FROM drive_copies WHERE id=?8))",
                params![
                    row.drive,
                    row.part,
                    row.label,
                    row.path,
                    row.who,
                    row.who_key,
                    db::now(),
                    id
                ],
            )?;
            let own = conn.last_insert_rowid();
            conn.execute(
                "UPDATE drive_copies SET own_scan=?2 WHERE id=?1",
                params![id, own],
            )?;
            own
        }
    };
    // Whether files of the drive may not show; once said of this job it stays said.
    conn.execute(
        "UPDATE drive_scans SET incomplete=?2 WHERE id=?1 AND coalesce(incomplete,'')=''",
        params![own, miss],
    )?;
    let miss: String = conn.query_row(
        "SELECT incomplete FROM drive_scans WHERE id=?1",
        [own],
        |r| r.get(0),
    )?;
    // A copy that goes on after a restart lists the drive again: files may have come, gone or
    // changed since, and the old list would call the drive copied without them. The new list is
    // made beside the old one and takes its place whole, so a cut in between loses nothing.
    // (A share copy never goes on.)
    let again = row.step == "copy" && !row.on_share();
    let rows = if again { aside(own) } else { own };
    {
        drop_aside(conn)?;
        conn.execute(
            if again {
                "UPDATE drive_copies SET message='TidyDrive was started again: the drive is listed once more.' WHERE id=?1"
            } else {
                "UPDATE drive_copies SET step='list', files=0, bytes=0, done_files=0, done_bytes=0 WHERE id=?1"
            },
            [id],
        )?;
        let saved = |files, bytes| {
            if again {
                return Ok(());
            }
            conn.execute(
                "UPDATE drive_copies SET files=?2, bytes=?3 WHERE id=?1",
                params![id, files, bytes],
            )?;
            Ok(())
        };
        let listed = match &source {
            Source::Drive(drive, _) => list_into(
                conn,
                drive,
                own,
                rows,
                || stopping(conn, "drive_copies", id, gate),
                saved,
            )?,
            Source::Share(s) => {
                let Some(l) = crate::drives::list_share_into(
                    conn,
                    &s.top,
                    s.dev,
                    &s.name,
                    row.pick.as_ref(),
                    own,
                    &beat,
                    saved,
                )?
                else {
                    return Ok(None);
                };
                cap = l.cap;
                // A walk that passed a folder by for depth (a loop on that computer) makes no
                // second names: up to 64 levels of them would fill the Archive with a tree
                // nobody wanted (safety round 2, the condition on option (a)). Known now,
                // before the first file is copied.
                if l.left
                    .iter()
                    .any(|(_, why)| why == crate::shares::PASSED_DEEP)
                    && linker.is_some()
                {
                    linker = None;
                    lists.names = false;
                    no_names = true;
                }
                *lists.left.borrow_mut() = l.left;
                Some((l.files, l.bytes, l.unread))
            }
        };
        let Some((mut files, mut bytes, _)) = listed else {
            if again {
                drop_aside(conn)?;
                write_lists(conn, &lists, own, &HashMap::new());
            }
            return Ok(None);
        };
        if let Some(chosen) = &row.pick {
            (files, bytes) = keep_chosen(conn, &lists, rows, chosen)?;
            conn.execute(
                "UPDATE drive_scans SET files=?2, bytes=?3 WHERE id=?1",
                params![own, files, bytes],
            )?;
        }
        if again {
            let stop = || stopping(conn, "drive_copies", id, gate);
            if !take_place(conn, &root, id, own, source.times_untrusted(), stop)? {
                drop_aside(conn)?;
                write_lists(conn, &lists, own, &HashMap::new());
                return Ok(None);
            }
        }
        conn.execute(
            "UPDATE drive_copies SET step='copy', files=?2, bytes=?3, message='' WHERE id=?1",
            params![id, files, bytes],
        )?;
        conn.execute("UPDATE drive_scans SET step='copy' WHERE id=?1", [own])?;
    }
    // 2. What earlier scans and copies of this drive found: only a hint which files are likely in
    // the Archive and are read before they are copied (`one_file`). The newest scan that saw a
    // file wins, also when it kept no fingerprint of it. On FAT and
    // exFAT the change time and inode cannot show a change, so nothing is known there.
    let mut seen: HashMap<Vec<u8>, Option<Known>> = HashMap::new();
    if !source.times_untrusted() {
        let mut stmt = conn.prepare(
            "SELECT f.rel,f.size,f.mtime_ns,f.ctime_ns,f.ino,f.hash,f.state FROM drive_files f
               JOIN drive_scans s ON s.id=f.scan
              WHERE s.drive=?1 AND f.scan<>?2 ORDER BY f.scan",
        )?;
        let mut rows = stmt.query(params![row.drive, own])?;
        while let Some(r) = rows.next()? {
            let state: String = r.get(6)?;
            let hash: Option<Vec<u8>> = r.get(5)?;
            let known = match hash {
                Some(_) => Some(Known {
                    size: r.get(1)?,
                    mtime_ns: r.get(2)?,
                    ctime_ns: r.get(3)?,
                    ino: r.get(4)?,
                    have: state == "have" || state == "copied",
                }),
                None => None,
            };
            seen.insert(r.get(0)?, known);
        }
    }
    let mut known: HashMap<Vec<u8>, Known> = seen
        .into_iter()
        .filter_map(|(rel, k)| Some((rel, k?)))
        .collect();
    // Files the Archive had before a restart, to be done again (`take_place`): the same hint.
    {
        let mut stmt = conn.prepare(
            "SELECT rel,size,mtime_ns,ctime_ns,ino FROM drive_files
              WHERE scan=?1 AND state='listed' AND hash IS NOT NULL",
        )?;
        let mut rows = stmt.query([own])?;
        while let Some(r) = rows.next()? {
            let hint = Known {
                size: r.get(1)?,
                mtime_ns: r.get(2)?,
                ctime_ns: r.get(3)?,
                ino: r.get(4)?,
                have: true,
            };
            known.insert(r.get(0)?, hint);
        }
    }
    // A copy that an earlier version began: what it matched by a stored fingerprint alone is done
    // again, by reads (ruling CL 1), so every match below was made by this version.
    conn.execute(
        "UPDATE drive_files SET state='listed' WHERE scan=?1 AND state='have' AND proved=0",
        [own],
    )?;
    let mut items: Vec<Item> = conn
        .prepare(
            "SELECT n,rel,size,mtime_ns,ctime_ns,ino,state FROM drive_files WHERE scan=?1 ORDER BY n",
        )?
        .query_map([own], |r| {
            Ok(Item {
                n: r.get(0)?,
                rel: r.get(1)?,
                size: r.get(2)?,
                mtime_ns: r.get(3)?,
                ctime_ns: r.get(4)?,
                ino: r.get(5)?,
                state: r.get(6)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    let todo = |it: &Item| it.state == "listed" || it.state == "new";
    let mut archive = Archive::new(conn, Some(&root))?.watched(&watch);
    // Files done before a restart are counted, and the ones copied are Archive files now.
    let mut t = Tally::default();
    {
        let mut stmt = conn.prepare(
            "SELECT n,size,hash,archive FROM drive_files WHERE scan=?1 AND state='copied'",
        )?;
        let mut rows = stmt.query([own])?;
        while let Some(r) = rows.next()? {
            let size: i64 = r.get(1)?;
            let (Some(hash), Some(at)) = (r.get::<_, Option<Vec<u8>>>(2)?, r.get(3)?) else {
                continue;
            };
            archive.add(size, hash, at);
        }
    }
    // So are those whose originals went or changed: a file or folder renamed on the drive while
    // TidyDrive was stopped is found by its content, and not copied a second time. One with the
    // size and time of such a copy is read before it is copied, and needs no room; that is a
    // hint only, as after a scan.
    let mut brought: HashMap<(i64, i64), i64> = HashMap::new();
    for b in brought_before(conn, &root, id)? {
        *brought.entry((b.size, b.mtime_ns)).or_default() += 1;
        archive.add(b.size, b.hash, b.path);
    }
    if !brought.is_empty() {
        for it in items.iter().filter(|it| todo(it)) {
            let Some(left) = brought
                .get_mut(&(it.size, it.mtime_ns))
                .filter(|left| **left > 0)
            else {
                continue;
            };
            *left -= 1;
            let hint = Known {
                size: it.size,
                mtime_ns: it.mtime_ns,
                ctime_ns: it.ctime_ns,
                ino: it.ino,
                have: true,
            };
            known.insert(it.rel.clone(), hint);
        }
    }
    for it in items.iter().filter(|it| !todo(it)) {
        t.count(&it.state, it.size);
    }
    // How the files done before a restart were decided is kept with the job.
    t.how = conn.query_row(
        "SELECT by_size,by_quick,by_full FROM drive_copies WHERE id=?1",
        [id],
        |r| {
            Ok(HowDecided {
                size: r.get(0)?,
                quick: r.get(1)?,
                full: r.get(2)?,
            })
        },
    )?;
    // 3. Room for the worst case: every file not known to be in the Archive is new.
    let worst: i64 = items
        .iter()
        .filter(|it| todo(it) && it.size > 0)
        .filter(|it| {
            !known
                .get(&it.rel)
                .is_some_and(|k| k.have && k.holds_for(it.size, it.mtime_ns, it.ctime_ns, it.ino))
        })
        .map(|it| it.size)
        .sum();
    let free = free_space(&park).unwrap_or(i64::MAX);
    if free < worst.saturating_add(KEEP_FREE) {
        return Err(Refusal::not_allowed(format!(
            "the Archive has {} free, and this copy may need up to {} and 1 GB to spare. {}",
            size_words(free),
            size_words(worst),
            if row.on_share() {
                "Tick less of the share, or make room"
            } else {
                "Scan the drive first to see how much of it is new, or make room"
            }
        ))
        .into());
    }
    // 4. Each file, read once.
    let mut kept_by_name = 0i64;
    let mut why: HashMap<i64, String> = HashMap::new();
    // Files macOS compressed have words of their own in the list of files not copied.
    for it in items
        .iter()
        .filter(|it| it.state == crate::drives::scan::UNREAD)
    {
        if let Some(words) = source.why_unread(&it.rel) {
            why.insert(it.n, words.into());
        }
    }
    let mut pending: Vec<Outcome> = Vec::new();
    // When the program itself stops: a copy from a share ends there, so it has its lists too. One
    // from a drive goes on at the next start, and writes them at its end.
    let lists_at_a_stop = |lists: &Lists, why: &HashMap<i64, String>| {
        if row.on_share() {
            write_lists(conn, lists, own, why);
        }
    };
    let mut since = Instant::now();
    for it in items.iter_mut().filter(|it| todo(it)) {
        let mut laps = super::Laps::new(it.n);
        if since.elapsed() > Duration::from_millis(700) {
            save(conn, id, own, &mut pending, &t)?;
            match stopping(conn, "drive_copies", id, gate) {
                Ok(false) => {}
                Ok(true) => {
                    write_lists(conn, &lists, own, &why);
                    return Ok(None);
                }
                Err(e) => {
                    lists_at_a_stop(&lists, &why);
                    return Err(e);
                }
            }
            since = Instant::now();
        }
        laps.lap("saved and asked for stop");
        // The folder came while the drive was listed, or while files the Archive has were read:
        // it is not this copy's, and no part-file waits in it.
        let to_make = maker.to_make.borrow().clone();
        if to_make.is_some_and(|t| super::plan::on_disk(&root, &t)) {
            save(conn, id, own, &mut pending, &t)?;
            move_target(conn, id, &landing, &maker, &mut lists, &mut target_path)?;
        }
        // Every file is checked where it arrives: never below a hidden prefix for anyone but
        // the owner, never in a protected or left-alone folder (MUST 1).
        if let Some((reason, by_name)) = landing.file(&crate::paths::join(&target_path, &it.rel)) {
            if by_name {
                kept_by_name += 1;
            }
            why.insert(it.n, reason);
            let outcome = failed(it.n);
            t.count(outcome.state, it.size);
            pending.push(outcome);
            continue;
        }
        // Once the target is made, the part-files go into it, as they always did.
        if park_path != target_path
            && let Ok((there, path)) = deepest_there(&root, &target_path)
            && path == target_path
        {
            conn.execute(
                "UPDATE drive_copies SET part_dir=?2 WHERE id=?1",
                params![id, path],
            )?;
            (park, park_path) = (there, path);
        }
        let listed = (it.size, it.mtime_ns, it.ctime_ns, it.ino);
        let mut tries = 0;
        let outcome = loop {
            let got = one_file(
                &source,
                &park,
                &target_path,
                &maker,
                &parts,
                it,
                known.get(&it.rel),
                &mut archive,
                gate,
                row.picked,
                &beat,
            );
            // Taken while this file was read: once more, for the next free folder.
            match got {
                Err(e) if e.is::<FolderTaken>() && tries < 5 => {
                    tries += 1;
                    save(conn, id, own, &mut pending, &t)?;
                    move_target(conn, id, &landing, &maker, &mut lists, &mut target_path)?;
                }
                got => break got,
            }
        };
        laps.lap("one file in all");
        // It changed since the drive was listed: the list and the figures have it as it was read.
        if listed != (it.size, it.mtime_ns, it.ctime_ns, it.ino) {
            conn.execute(
                "UPDATE drive_files SET size=?3, mtime_ns=?4, ctime_ns=?5, ino=?6 WHERE scan=?1 AND n=?2",
                params![own, it.n, it.size, it.mtime_ns, it.ctime_ns, it.ino],
            )?;
        }
        // A drive that is gone is not a file that cannot be read: the copy ends there.
        let mut outcome = match outcome.or_else(|e| source.still_here().and(Err(e))) {
            Ok(o) => o,
            Err(e) if e.is::<Stopped>() => {
                save(conn, id, own, &mut pending, &t)?;
                lists_at_a_stop(&lists, &why);
                return Err(e);
            }
            // Stop pressed in the middle of a share's file, or of a read of the Archive's: the
            // part-file is gone already.
            Err(e) if e.is::<StopAsked>() => {
                save(conn, id, own, &mut pending, &t)?;
                watch.flush();
                write_lists(conn, &lists, own, &why);
                return Ok(None);
            }
            // The share stopped answering: what was copied and checked stays and is listed.
            Err(e) if e.is::<ShareStopped>() => {
                save(conn, id, own, &mut pending, &t)?;
                write_lists(conn, &lists, own, &why);
                return Err(e);
            }
            Err(e) => match e.downcast::<Refusal>() {
                // A full Archive stops everything; one unreadable file does not.
                Ok(r) if r.not_allowed => {
                    save(conn, id, own, &mut pending, &t)?;
                    write_lists(conn, &lists, own, &why);
                    return Err(r.into());
                }
                Ok(r) => {
                    why.insert(it.n, r.text);
                    failed(it.n)
                }
                Err(e) => {
                    why.insert(it.n, e.to_string());
                    failed(it.n)
                }
            },
        };
        // What this copy itself brought before a restart is no file that was there already, and
        // gets no second name: it can be the only one.
        if outcome.state == "have"
            && let Some(at) = &outcome.archive
            && conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM drive_copy_made WHERE copy=?1 AND n=?2 AND path=?3)",
                params![id, it.n, at],
                |r| r.get(0),
            )?
        {
            outcome.state = "copied";
        }
        if outcome.state == "copied"
            && let (Some(h), Some(at)) = (&outcome.hash, &outcome.archive)
        {
            archive.add(it.size, h.clone(), at.clone());
        }
        // A file the Archive has: a second name of it in the copy's folder, or left out and
        // listed with the reason (file 15 E8); never a real copy.
        if outcome.state == "have"
            && let Some(linker) = linker.as_mut()
            && let (Some(h), Some(at)) = (&outcome.hash, &outcome.archive)
        {
            let mut tries = 0;
            let linked = loop {
                match linker.link(&maker, &target_path, it.n, &it.rel, it.size, h, at) {
                    Err(e) if e.is::<FolderTaken>() && tries < 5 => {
                        tries += 1;
                        save(conn, id, own, &mut pending, &t)?;
                        move_target(conn, id, &landing, &maker, &mut lists, &mut target_path)?;
                    }
                    got => break got,
                }
            };
            match linked {
                Ok(_) => {}
                Err(e) if e.is::<Stopped>() => {
                    save(conn, id, own, &mut pending, &t)?;
                    lists_at_a_stop(&lists, &why);
                    return Err(e);
                }
                Err(e) if e.is::<StopAsked>() => {
                    save(conn, id, own, &mut pending, &t)?;
                    watch.flush();
                    write_lists(conn, &lists, own, &why);
                    return Ok(None);
                }
                Err(e) => {
                    linker.left(
                        it.n,
                        &crate::paths::join(&target_path, &it.rel),
                        &format!("no second name could be made ({e})"),
                    )?;
                }
            }
        }
        if outcome.gaps {
            t.gaps.add(&it.rel);
            lists.gaps.borrow_mut().push(it.rel.clone());
        }
        t.count(outcome.state, it.size);
        if let Some(how) = outcome.how {
            t.how.add(how);
        }
        pending.push(outcome);
    }
    save(conn, id, own, &mut pending, &t)?;
    watch.flush();
    write_lists(conn, &lists, own, &why);
    let decided_once = t.how.size + t.how.quick + t.how.full <= t.copied + t.skipped;
    if !decided_once {
        t.how = HowDecided::default();
        save(conn, id, own, &mut pending, &t)?;
    }
    // Is it still that drive, and could the kernel read all of it (DRIVES-2, DRIVES-4)?
    let miss = match source.miss_at_end(engine, row)? {
        now if miss.is_empty() && !now.is_empty() => {
            conn.execute(
                "UPDATE drive_scans SET incomplete=?2 WHERE id=?1",
                params![own, now],
            )?;
            now.to_string()
        }
        _ => miss,
    };
    // The job's list now stands for a scan of the drive.
    conn.execute(
        "UPDATE drive_scans SET done_files=files, done_bytes=bytes, new_files=?2, new_bytes=?3,
                have_files=?4, have_bytes=?5, empty_files=?6, by_size=?7, by_quick=?8, by_full=?9,
                proved=1, proof_bytes=?10 WHERE id=?1",
        params![
            own,
            // What could not be read is said by itself, not as new.
            t.failed - t.unread,
            t.failed_bytes,
            t.copied + t.skipped,
            t.copied_bytes + t.skipped_bytes,
            t.empty,
            t.how.size,
            t.how.quick,
            t.how.full,
            watch.bytes()
        ],
    )?;
    // Files brought before a restart whose originals are not as they were: brought all the same,
    // but nothing is said of the drive by them (the figures above are without them).
    let brought = brought_before(conn, &root, id)?;
    let (before, before_bytes) = (
        brought.len() as i64,
        brought.iter().map(|b| b.size).sum::<i64>(),
    );
    if before > 0 {
        t.copied += before;
        t.copied_bytes += before_bytes;
        conn.execute(
            "UPDATE drive_copies SET copied=?2, copied_bytes=?3 WHERE id=?1",
            params![id, t.copied, t.copied_bytes],
        )?;
    }
    // A copy that brought nothing made no folder (3a must-fix d); its lists are kept by
    // TidyDrive and offered on the Drives page. One that came under its name is not its own.
    let made = target_path.is_empty()
        || (maker.to_make.borrow().is_none() && super::plan::on_disk(&root, &target_path));
    // Every second name this copy made, as the page counts them; and those of files in the list,
    // for what was left out (after a restart some may be of files that changed or went).
    let (linked, linked_here): (i64, i64) = conn.query_row(
        "SELECT count(*), coalesce(sum(EXISTS(SELECT 1 FROM drive_files f
                 WHERE f.scan=?2 AND f.n=l.n AND f.state='have')),0)
           FROM drive_copy_links l WHERE l.copy=?1 AND l.state='linked'",
        [id, own],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    // "Nothing new" is said only of a drive that was looked at whole.
    let ticks = lists.ticks.borrow();
    let whole =
        miss.is_empty() && t.online == 0 && t.unread == 0 && t.failed == 0 && ticks.is_empty();
    let mut text = if items.is_empty() && !ticks.is_empty() && before == 0 {
        format!(
            "Nothing was copied from {}: nothing to copy was found in what you ticked.{}",
            row.label,
            if made { "" } else { " No folder was made." }
        )
    } else if items.is_empty()
        && (lists.left.borrow().iter()).all(|(_, why)| why == crate::shares::LINK)
        && before == 0
    {
        format!(
            "No files were found on {}, so nothing was copied{}. That does not show that it is empty: do not wipe it because of this.",
            row.label,
            if made { "" } else { " and no folder was made" }
        )
    } else if row.names && !no_names && made {
        format!(
            "Copied {} ({}) from {} into {}; {} shown as second names of files the Archive already has (no extra space), {} left out.",
            count(t.copied, "file", "files"),
            size_words(t.copied_bytes),
            row.label,
            target_words(engine, &target_path),
            count(linked, "file", "files"),
            count(t.skipped - linked_here, "file", "files"),
        )
    } else if made {
        format!(
            "Copied {} ({}) from {} into {}; {} already in the Archive.",
            count(t.copied, "file", "files"),
            size_words(t.copied_bytes),
            row.label,
            target_words(engine, &target_path),
            count(t.skipped, "file was", "files were"),
        )
    } else if whole {
        format!(
            "Nothing new came from {}: {} already in the Archive, so no folder was made. The lists are on the Drives and shares page.",
            row.label,
            count(t.skipped, "file was", "files were"),
        )
    } else {
        format!(
            "No file was copied from {}, but not everything on it could be looked at. {} already in the Archive. No folder was made. The lists are on the Drives and shares page.",
            row.label,
            count(t.skipped, "file was", "files were"),
        )
    };
    let from = if row.on_share() { "share" } else { "drive" };
    if made && super::plan::other_folder(conn, id)? {
        text.push_str(super::plan::OTHER_FOLDER);
    }
    // Files done again after a restart were decided twice: no figures then that do not add up.
    if decided_once {
        text.push(' ');
        text.push_str(&drive_match::words(&t.how));
    }
    if t.unread > 0 {
        text.push_str(&format!(
            " {} on the {from} could not be read; not copied.",
            count(t.unread, "folder or name", "folders or names")
        ));
    }
    text.push_str(&ticks_words(&ticks));
    if before > 0 {
        text.push_str(&format!(
            " {} copied before TidyDrive was started again: the original changed on the drive since, or was not found there again under its name. What was copied stays in the Archive.",
            count(before, "file was", "files were")
        ));
    }
    if t.online > 0 {
        text.push_str(&format!(
            " {} online only, not on this {}; not copied. {} in the list of files not copied.",
            count(t.online, "file is", "files are"),
            source.word(),
            if t.online == 1 { "It is" } else { "They are" }
        ));
    }
    text.push_str(&super::ended::Gaps::words_of(conn, id)?);
    if !miss.is_empty() {
        text.push(' ');
        text.push_str(crate::drives::past_words(&miss, true, ""));
    }
    if others > 0 {
        text.push(' ');
        text.push_str(&crate::drives::others_words(others, "copy"));
    }
    if t.failed > t.unread {
        text.push_str(&format!(
            " {} could not be copied; {}.",
            count(t.failed - t.unread, "file", "files"),
            if row.picked || !made {
                "the list of files not copied is on the Drives and shares page"
            } else {
                "see not-copied.csv there"
            }
        ));
    }
    // A walk on a share that met a limit: stopped, never done (file 12 P 7), and every folder
    // passed by or never looked at is named in the list of files not copied (safety round 1,
    // MUST 2).
    let capped = cap.is_some();
    let left = lists.left.borrow();
    let with = |why: &str| -> Vec<Vec<u8>> {
        left.iter()
            .filter(|(_, w)| w == why)
            .map(|(rel, _)| rel.clone())
            .collect()
    };
    let unlooked = with(crate::shares::NOT_LOOKED_AT);
    let unread = with(crate::shares::UNREAD).len() as i64;
    // Counted by themselves below, not here too (T9 code R3-N1).
    let links = with(crate::shares::LINK).len() as i64;
    let passed = left.len() as i64 - unread - unlooked.len() as i64 - links;
    // Folders or names that could not be read: never passed by in silence (safety round 2,
    // MUST 3), and said first: such a copy is not whole (planning, 20 Dec 12:32, ruling 1).
    if unread > 0 {
        conn.execute(
            "UPDATE drive_copies SET unread=?2 WHERE id=?1",
            params![id, unread],
        )?;
        text = format!("{} {text}", not_whole_words(unread, made && t.copied > 0));
    }
    if let Some(cap) = cap.filter(|c| !c.is_empty()) {
        text.push(' ');
        text.push_str(&cap);
        text.push_str(" The folders after it on the share were not looked at.");
    }
    if passed > 0 {
        text.push_str(&format!(
            " {} passed by: too deep (it may be a loop on that computer) or on another disk.",
            count(passed, "folder was", "folders were")
        ));
    }
    // After a whole-walk cap: how many folders were never looked at, and the first of them
    // (planning's ruling on round 1 question 1, option (b)).
    if !unlooked.is_empty() {
        text.push_str(&format!(
            " {} not looked at: {}.",
            count(unlooked.len() as i64, "folder was", "folders were"),
            crate::shares::first_names(&unlooked)
        ));
    }
    match passed + unlooked.len() as i64 {
        0 => {}
        1 => text
            .push_str(" It is in the list of files not copied; tick a smaller folder to copy it."),
        _ => text.push_str(
            " They are in the list of files not copied; tick a smaller folder to copy them.",
        ),
    }
    if links > 0 {
        text.push_str(&format!(
            " {} not followed and not copied; {} in the list of files not copied.",
            count(links, "link was", "links were"),
            if links == 1 { "it is" } else { "they are" }
        ));
    }
    drop(left);
    if no_names {
        text.push_str(" No second names were made: a folder on the share was too deep (it may be a loop on that computer).");
    }
    if kept_by_name > 0 {
        // Ruling Q(f): never advice to copy into the same folder again, which would keep them
        // out again; a new folder takes them whole. So "Same folder as last time" lets go of
        // this folder (safety review 2b R4-1). Only the remembered suggestion goes; no file.
        conn.execute(
            "DELETE FROM settings WHERE key=?1 AND value=?2",
            params![
                format!("drive_target:{}", row.drive),
                hex::encode(&target_path)
            ],
        )?;
        text.push_str(&format!(
            " This copy is not whole: {} went into folders left alone because of their name (such as .git) and stayed out. To bring the rest, copy this {from} to the Archive again into a new folder.",
            count(kept_by_name, "file", "files")
        ));
    }
    Ok(Some((text, capped)))
}

/// The copy's new folder was taken before the copy made it: from here on it goes to the next free
/// one, asked by the same rules.
fn move_target(
    conn: &Connection,
    id: i64,
    landing: &Landing,
    maker: &Maker,
    lists: &mut Lists,
    target: &mut Vec<u8>,
) -> Result<()> {
    let now = super::plan::settle_target(conn, maker.root, id, target.clone())?;
    landing.target(&now, true)?;
    crate::safe::reindex::want(conn, &[(&now, true)])?;
    *maker.to_make.borrow_mut() = Some(now.clone());
    lists.target = now.clone();
    *target = now;
    Ok(())
}

/// The first line of a share copy that could not read some folders or files: it is not whole
/// (planning, 20 Dec 12:32, ruling 1).
pub(super) fn not_whole_words(unread: i64, copied: bool) -> String {
    let what = count(unread, "folder or file", "folders or files");
    if copied {
        format!("Copied, but {what} could not be read on the share; see the not-copied list.")
    } else {
        format!(
            "Not everything was read: {what} could not be read on the share; see the not-copied list."
        )
    }
}

/// The folder a copy goes into, in words: its path, or the Archive's name for its top (safety
/// review 2b NIT 7).
fn target_words(engine: &Engine, target: &[u8]) -> String {
    if target.is_empty() {
        engine.config.root.name.clone()
    } else {
        super::folder_words(target)
    }
}

pub(super) fn failed(n: i64) -> Outcome {
    Outcome {
        n,
        state: "new",
        hash: None,
        archive: None,
        how: None,
        gaps: false,
    }
}

/// Writes down what became of the files since the last save, with the job's figures.
pub(super) fn save(
    conn: &Connection,
    id: i64,
    own: i64,
    pending: &mut Vec<Outcome>,
    t: &Tally,
) -> Result<()> {
    let tx = db::begin_write(conn)?;
    {
        let mut set = tx.prepare_cached(
            "UPDATE drive_files SET state=?3, hash=?4, archive=?5, proved=(?3='have') WHERE scan=?1 AND n=?2",
        )?;
        for o in pending.drain(..) {
            set.execute(params![own, o.n, o.state, o.hash, o.archive])?;
        }
    }
    tx.execute(
        "UPDATE drive_copies SET done_files=?2, done_bytes=?3, copied=?4, skipped=?5, failed=?6,
                copied_bytes=?7, by_size=?8, by_quick=?9, by_full=?10, gaps=COALESCE(?11,gaps)
          WHERE id=?1",
        params![
            id,
            t.done_files,
            t.done_bytes,
            t.copied,
            t.skipped,
            t.failed,
            t.copied_bytes,
            t.how.size,
            t.how.quick,
            t.how.full,
            t.gaps.kept()?
        ],
    )?;
    tx.commit()?;
    Ok(())
}
