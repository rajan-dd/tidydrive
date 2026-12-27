//! Copy to Archive: the files of a USB drive that the Archive lacks go into
//! Archive/Drives/<drive>/<day>/, in the drive's own layout. No Scan is needed first, and each
//! drive file is read at most once: it is fingerprinted while it is copied, and a copy that turns
//! out to be in the Archive already is taken away again. Fingerprints from an earlier Scan are
//! used when the file has not changed since, so a known duplicate is not read at all.
//! Nothing on the drive is ever changed.

mod cut;
mod earlier;
mod ended;
mod file;
mod here;
mod landing;
mod link;
mod listed;
mod lists;
mod old;
pub mod pick;
mod plan;
mod run;
mod seen_by;
mod source;

pub use cut::{PART_UP, look_again};
pub use earlier::earlier_copies;
pub use ended::pay_later;
pub use file::clean_left_parts;
pub use here::{here_now, places_at_start, target_is_now};
pub use link::why_of_many;
pub use lists::list_path;
pub use old::{may_show_later, names_still, start_old_names};
pub use pick::Pick;
pub use plan::{
    CopyAsk, Into, MOST_NEW, Started, counting_now, plan_copy, start_copy, stop_counting,
};
pub use run::run_copy;
pub use seen_by::{for_person, shown_copy};
use source::{CopyFail, Source, SrcFile};
pub use source::{ShareStopped, StopAsked};

use crate::access::Seen;
use crate::db;
use crate::drive_match::{self, Among, Archive, Decided, HowDecided, quick_print};
use crate::drives::{
    ArchivePaths, KEEP_FREE, busy_on, folder_name, free_space, hash_fd, list_into, open_drive,
    open_rel, part_key, shown_name, split_all, stopping,
};
use crate::gate::{Gate, Stopped};
use crate::places::Place;
use crate::safe::disk::{self, Folder, Kind};
use crate::safe::transfer::{self, Part};
use crate::safe::unsaved;
use crate::safe::verify::split;
use crate::safe::{Engine, Refusal, Who, count, lossy, refuse, size_words};
use anyhow::{Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

/// At a start, before anything goes on: the copies that are over end (`ended`), and then what a
/// copy that is over left with its name, and nobody knows whether it was saved, is noted (`cut`).
pub fn ended_at_start(conn: &Connection, engine: &Engine) -> Result<()> {
    ended::at_start(conn, engine)?;
    if let Err(e) = cut::at_start(conn, engine) {
        tracing::warn!(problem = %format!("{e:#}"), "files that copies were cut at were not looked at");
    }
    Ok(())
}

/// The part-files of one job. Each has a name of this job's own (`.tidydrive-part-drive-<job>-`)
/// and is written down with the job, device and inode, the moment it exists. So after a cut
/// only that very file is taken away; a file of the same name that is not it stays (ruling M2).
struct Parts<'a> {
    conn: &'a Connection,
    job: i64,
}

impl Parts<'_> {
    /// Copies `src` into a new part-file in `dir`. Returns the part and the BLAKE3 written.
    fn make(
        &self,
        src: &OwnedFd,
        dir: &Folder,
        what: &str,
        mode: u32,
        mtime_ns: i64,
    ) -> Result<(Part, Vec<u8>)> {
        self.make_with(dir, what, &mut |name, made| {
            disk::copy_new_noted(src, dir, name, mode, mtime_ns, made).map_err(CopyFail::Disk)
        })
    }

    /// As `make`, from a file of the copy's source (a drive's or a share's).
    #[allow(clippy::too_many_arguments)]
    fn make_from(
        &self,
        src: &SrcFile,
        dir: &Folder,
        what: &str,
        mode: u32,
        mtime_ns: i64,
        beat: &dyn Fn() -> Result<bool>,
    ) -> Result<(Part, Vec<u8>)> {
        self.make_with(dir, what, &mut |name, made| {
            src.copy_into(dir, name, mode, mtime_ns, made, beat)
        })
    }

    #[allow(clippy::type_complexity)]
    fn make_with(
        &self,
        dir: &Folder,
        what: &str,
        copy: &mut dyn FnMut(
            &[u8],
            &mut dyn FnMut(&disk::Stat) -> Result<(), rustix::io::Errno>,
        ) -> Result<Vec<u8>, CopyFail>,
    ) -> Result<(Part, Vec<u8>)> {
        let base = [
            transfer::prefix("drive", self.job),
            what.as_bytes().to_vec(),
        ]
        .concat();
        // A file of that name that is not written down as ours is left as it is.
        let name = transfer::free_name(dir, &base, ".", "no free name for a part-file")?;
        let mut made: Option<(i64, i64)> = None;
        let mut noted: Result<()> = Ok(());
        let hash = copy(&name, &mut |st| {
            made = Some((st.dev, st.ino));
            noted = self
                .conn
                .execute(
                    "UPDATE drive_copies SET part_name=?2, part_dev=?3, part_ino=?4, part_up=?5 WHERE id=?1",
                    params![self.job, name, st.dev, st.ino, unsaved::up_ns()],
                )
                .map(drop)
                .map_err(anyhow::Error::from);
            noted.as_ref().map_err(|_| rustix::io::Errno::IO).copied()
        });
        noted?;
        let hash = match hash {
            Ok(h) => h,
            Err(CopyFail::Disk(e)) => return Err(e.into()),
            Err(CopyFail::Share(e)) => return Err(e),
        };
        let (dev, ino) = made.ok_or_else(|| anyhow!("the part-file was not made"))?;
        Ok((Part { name, dev, ino }, hash))
    }

    /// Takes the part-file away again, only while it is the very file that was made.
    fn drop(&self, dir: &Folder, part: &Part) {
        // The next part-file takes its place in the job's row, so this is the last that is known
        // of one that the disk does not let go of.
        if let Err(e) = part.remove(dir) {
            tracing::warn!(
                copy = self.job,
                "the part-file {} could not be taken away: {e}",
                lossy(&part.name)
            );
        }
    }
}

/// "photo (2).jpg". A folder gets the number before its last dot too ("Photos (2).2019"), as
/// it always has here.
/// A folder of the Archive as the words of a copy name it: "Drives > Cam > 2026-12-12".
pub(crate) fn folder_words(path: &[u8]) -> String {
    lossy(path).replace('/', " > ")
}

fn with_number(name: &[u8], k: usize) -> Vec<u8> {
    crate::paths::with_tag(name, &k.to_string(), false)
}

fn rel_with(dir: &[u8], name: &[u8]) -> Vec<u8> {
    if dir.is_empty() {
        name.to_vec()
    } else {
        [dir, b"/", name].concat()
    }
}

/// One cell of a list. A drive file may be named like a formula ("=HYPERLINK(...).txt"), and
/// spreadsheets would run it, so the same mark goes in front as in the findings export.
fn csv_field(text: &str) -> String {
    let text = crate::export::safe_cell(text);
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

/// Where a copy's time goes (part-3 ruling 2): a step of one file that took a second or more
/// is logged at debug level with the file's number and the step's name. Never a path.
pub(crate) struct Laps {
    at: std::time::Instant,
    n: i64,
}

impl Laps {
    pub(crate) fn new(n: i64) -> Laps {
        Laps {
            at: std::time::Instant::now(),
            n,
        }
    }

    pub(crate) fn lap(&mut self, step: &'static str) {
        let took = self.at.elapsed();
        if took >= std::time::Duration::from_secs(1) {
            tracing::debug!(
                n = self.n,
                step,
                took_ms = took.as_millis() as u64,
                "copy step"
            );
        }
        self.at = std::time::Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::csv_field;

    /// Stage 0 NIT: a part-file name that cannot be looked at (no permission, a disk error) is
    /// an error that says so, never taken as "in use" until no name is left.
    #[test]
    fn a_part_file_name_that_cannot_be_looked_at_is_an_error_not_a_name_in_use() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(tmp.path().join("source"), b"x").unwrap();
        let dir = super::Folder::open_path(&target).unwrap();
        let src: rustix::fd::OwnedFd = std::fs::File::open(tmp.path().join("source"))
            .unwrap()
            .into();
        // Readable, but nothing in it can be looked at.
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let parts = super::Parts {
            conn: &conn,
            job: 3,
        };
        let got = parts.make(&src, &dir, "1", 0o644, 0);
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
        let e = got.err().expect("an error");
        assert!(!e.to_string().contains("no free name"), "{e}");
        assert!(e.to_string().contains("Permission denied"), "{e}");
    }

    #[test]
    fn list_cells_never_start_a_formula() {
        for bad in [
            "=1+1.txt", "+1.txt", "-1.txt", "@a.txt", "\ta.txt", "\ra.txt",
        ] {
            assert!(
                csv_field(bad).trim_start_matches('"').starts_with('\''),
                "{bad:?}"
            );
        }
        assert_eq!(csv_field("=a,b.txt"), "\"'=a,b.txt\"");
        assert_eq!(csv_field("Photos/=a.jpg"), "Photos/=a.jpg");
        assert_eq!(csv_field("say \"hi\".txt"), "\"say \"\"hi\"\".txt\"");
    }
}
