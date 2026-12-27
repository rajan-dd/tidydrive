//! The Archive under another device number. A file system such as ZFS gets its number when it is
//! mounted, so after a restart of the server the same Archive can have a new one, and the
//! numbers a journal, a Plan or a History line holds fit nothing any more. The ruling: no fix by
//! guessing. When a stored device number no longer fits, what else was written down is compared,
//! on the device the Archive's root has now; if anything differs, it is refused, in words that
//! say what is known. What is compared depends on what may follow:
//!
//! - Before something goes to a Safe Bin (Undo of a copy, an upload or a move across), and before
//!   a job goes on over what it made: the inode, the size, the times and the fingerprint.
//! - An Undo that only renames (of a rename or a move inside the Archive), and a rename cut by a
//!   stop: a file by its inode, size and modified time, a folder by its inode; no fingerprint
//!   (ruling DS). It takes nothing away and never lands on a taken name, and a rename never read
//!   the file, so there is none to ask for.
//!
//! A part-file goes only by its name, device and inode (ruling M2). One left over from before
//! the restart stays and is named. Drives have their own rule (`undo::same_on_drive`).

use super::FileJob;
use super::copy_list::{NEW_DEV, Replay};
use super::plan::Plan;
use super::refs::said;
use crate::gate::{Gate, Stopped};
use crate::places::{FsKind, Place, WinFs};
use crate::safe::disk::{self, Folder, Kind, Stat};
use crate::safe::{Engine, Refusal};
use anyhow::Result;
use rusqlite::{Connection, params};
use serde_json::json;

/// Whether what is seen as `now` has the numbers written down (`dev`, `ino`): both of them, or,
/// when the number written down is not the one the root has now (`root_dev`), the same inode on
/// the root's own device. The callers compare the size, the times and the fingerprint.
pub(super) fn same_numbers(dev: i64, ino: i64, now: &Stat, root_dev: i64) -> bool {
    ino == now.ino && (dev == now.dev || (dev != root_dev && now.dev == root_dev))
}

/// The formats on which a file or folder can get another number at every mount.
pub(super) fn numbers_change(fs: FsKind) -> bool {
    matches!(fs, FsKind::Windows(WinFs::Vfat | WinFs::Exfat))
}

/// The mount the open folder is on, as a word: when the server started and the kernel's unique id
/// of the mount. None where the kernel gives none. Compared by `same_mount`. (Not by the id of the
/// start of the machine: the service sees nothing of /proc/sys.)
pub(super) fn mount_word(dir: &Folder) -> Option<String> {
    let id = crate::drives::change::mount_of(dir).ok()?.id?;
    Some(format!("{}:{id}", crate::drives::mark::started()?))
}

/// Whether two of `mount_word` are one mount: the numbers of FAT and exFAT hold only on that.
pub(super) fn same_mount(was: Option<&str>, now: Option<&str>) -> bool {
    let read = |word: Option<&str>| {
        let (start, id) = word?.split_once(':')?;
        Some((start.parse::<i64>().ok()?, id.parse::<u64>().ok()?))
    };
    let (Some(was), Some(now)) = (read(was), read(now)) else {
        return false;
    };
    was.1 == now.1 && crate::drives::mark::same_start(Some(was.0), Some(now.0))
}

/// The fingerprint (hex) of the file at `path` below `root`; None when it cannot be read.
pub(super) fn print_at(root: &Folder, path: &[u8]) -> Option<String> {
    let f = crate::safe::verify::find(root, path).ok()?;
    let fd = f.parent.open_file(&f.name).ok()?;
    let (hash, _) = disk::hash_open(&fd).ok()?;
    Some(hex::encode(hash))
}

impl Engine {
    /// Why a thing cannot be shown to be the one written down, when the device number written
    /// down is not the Archive's any more: never "it changed", as nobody knows that.
    pub(super) fn new_number_words(&self, path: &[u8]) -> String {
        format!(
            "{} has another disk number since a restart, and {} cannot be shown to be the very thing that was there before.",
            self.config.root.name,
            said(path)
        )
    }

    /// Before a copy, or a move between a drive and the Archive, goes on: when the Archive has
    /// another number than its Plan or its journal says, everything the job relies on is compared
    /// (the target folder; each folder it made; each copy it made, its fingerprint too; before
    /// the count, each chosen thing), and then the new number is written down in the Plan and in
    /// the journal. What is still to be copied is compared at its turn, by inode, size and time.
    /// The job is then as it was; a refusal says why it cannot go on.
    pub(super) fn with_new_number(
        &self,
        conn: &Connection,
        gate: &Gate,
        job: FileJob,
    ) -> Result<FileJob> {
        let Ok(mut plan) = serde_json::from_value::<Plan>(job.body.clone()) else {
            return Ok(job);
        };
        let (from_archive, to_archive) = (job.place_from == "archive", job.place_to == "archive");
        if !from_archive && !to_archive {
            return Ok(job);
        }
        // An Archive that cannot be opened is the step's to say.
        let Ok(spot) = self.spot(&Place::Archive) else {
            return Ok(job);
        };
        let (root, now) = (&spot.root, spot.dev);
        let r = Replay::of(&self.files_journal().lines(job.id));
        let to_dev = plan.to.as_ref().filter(|_| to_archive).map(|t| t.dev);
        let was_plan = to_dev.or_else(|| {
            let first = plan.things.first().filter(|_| from_archive);
            first.map(|t| t.dev)
        });
        let was_made = (r.made.iter().chain(&r.unsaved).map(|m| m.dev))
            .chain(r.folders.values().map(|f| f.dev))
            .find(|d| to_archive && *d != now);
        let was_work = (r.counted.iter().flat_map(|c| &c.work).map(|w| w.dev))
            .find(|d| from_archive && *d != now);
        let Some(was) = was_plan.filter(|d| *d != now).or(was_made).or(was_work) else {
            return Ok(job);
        };
        let refuse = |path: &[u8], more: &str| -> anyhow::Error {
            let words = self.new_number_words(path);
            Refusal::new(format!("{words} {more}")).into()
        };
        let stays = "What was copied stays.";
        let find = |path: &[u8]| -> Option<Stat> {
            if path.is_empty() {
                return root.stat_self().ok();
            }
            crate::safe::verify::find(root, path).ok().map(|f| f.stat)
        };
        let folder_fits = |path: &[u8], dev: i64, ino: i64| {
            find(path).is_some_and(|st| st.kind == Kind::Folder && same_numbers(dev, ino, &st, now))
        };
        if let Some(t) = plan.to.as_ref().filter(|_| to_archive) {
            let path = t.path_bytes();
            if !folder_fits(&path, t.dev, t.ino) {
                return Err(refuse(&path, stays));
            }
        }
        if from_archive && r.counted.is_none() {
            for t in &plan.things {
                let path = t.path_bytes();
                let fits = find(&path).is_some_and(|st| {
                    same_numbers(t.dev, t.ino, &st, now)
                        && (st.kind == Kind::Folder) == t.folder
                        && (t.folder || (Some(st.size), Some(st.mtime_ns)) == (t.size, t.mtime_ns))
                });
                if !fits {
                    return Err(refuse(&path, "Nothing was copied; make a new Plan."));
                }
            }
        }
        if to_archive {
            for f in r.folders.values() {
                if !folder_fits(&f.to, f.dev, f.ino) {
                    return Err(refuse(&f.to, stays));
                }
            }
            for m in r.made.iter().chain(&r.unsaved) {
                if gate.stopping() {
                    return Err(Stopped.into());
                }
                crate::safe::failpoint::slow("files_new_number");
                // Each is read whole: Stop is not kept waiting for all of them.
                if super::stop_asked(conn, job.id)? {
                    return Err(super::job::StopAsked.into());
                }
                let fits = find(&m.to).is_some_and(|st| {
                    st.kind == Kind::File
                        && same_numbers(m.dev, m.ino, &st, now)
                        && (st.size, st.mtime_ns) == (m.size, m.mtime)
                }) && print_at(root, &m.to).is_some_and(|h| h == m.hash);
                if !fits {
                    return Err(refuse(&m.to, stays));
                }
            }
        }
        // All of it fits: the new number, in the journal and then in the Plan. A stop between the
        // two finds the Plan's number old and does the same once more.
        self.files_journal().add(
            job.id,
            json!({NEW_DEV: {"was": was, "now": now, "made": to_archive, "work": from_archive}}),
            self.now(),
        )?;
        let archives = plan
            .things
            .iter_mut()
            .filter(|_| from_archive)
            .chain(plan.to.iter_mut().filter(|_| to_archive));
        for t in archives {
            t.dev = now;
        }
        if to_archive {
            for o in &mut plan.own {
                o.dev = now;
            }
        }
        let body = serde_json::to_value(&plan)?;
        conn.execute(
            "UPDATE file_jobs SET body=?2 WHERE id=?1",
            params![job.id, body.to_string()],
        )?;
        tracing::info!(
            job = job.id,
            was,
            now,
            "the Archive has another device number; the job was compared with it and goes on"
        );
        Ok(FileJob { body, ..job })
    }
}
