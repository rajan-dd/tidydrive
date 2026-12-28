//! The count step of a copy job (see copy.rs for every step): each chosen thing found again
//! on the disk, the folders walked live, the names of the folders that arrive settled, the
//! files and bytes counted and the free space checked, before anything is written. Moved out
//! of copy.rs unchanged (code review of group 2, SHOULD 7: files past about 800 lines; group 3
//! T7).

use super::FileJob;
use super::copy_list::{Counted, LeftOut, Work};
use super::plan::{FolderTaken, Plan};
use super::refs::said;
use crate::paths::join;
use crate::paths::last_name as last;
use crate::places::Ctx;
use crate::safe::disk::{Folder, Kind};
use crate::safe::{Engine, size_words};
use anyhow::{Result, anyhow};
use rusqlite::{Connection, params};
use serde_json::json;

use super::copy::{MOST_FILES, names_of, ours, refused};

impl Engine {
    /// The count step: the work list, from the disk as it is now.
    pub(super) fn copy_count(
        &self,
        conn: &Connection,
        who: &crate::safe::Who,
        job: &FileJob,
        plan: &Plan,
    ) -> Result<()> {
        // The Archive, or a drive held for this step with its identity checked (T8).
        let sides = self.copy_sides(job)?;
        let root = &sides.src;
        if sides.dst.is_read_only().unwrap_or(true) {
            return Err(refused(if sides.to_archive() {
                format!(
                    "{} is mounted read-only, so nothing can be copied.",
                    self.config.root.name
                )
            } else {
                crate::drives::change::ALLOW_FIRST.to_string()
            }));
        }
        let to = plan
            .to
            .as_ref()
            .ok_or_else(|| refused(super::refs::PICK_FOLDER))?;
        let to_path = to.path_bytes();
        let target = sides.dst.open_names(&names_of(&to_path)).map_err(|_| {
            refused(format!(
                "{} is not there any more. Nothing was copied.",
                said(&to_path)
            ))
        })?;
        let tst = target.stat_self().map_err(|e| anyhow!("{e}"))?;
        if sides.inode_trusted(!sides.to_archive()) && (tst.dev, tst.ino) != (to.dev, to.ino) {
            return Err(refused(format!(
                "{} changed since the Plan was made. Nothing was copied; make a new Plan.",
                said(&to_path)
            )));
        }
        // Planning AE MUST 1: the Plan waited for the worker (it lives an hour), so before
        // anything is written the rules are asked again, as `checked_again` does for an instant
        // action: nothing goes into a folder left alone, and the hidden-folder answer must still
        // be what the Plan said.
        // A drive has no folders left alone: its paths are never the Archive's.
        let shield = if sides.to_archive() {
            crate::shield::Shield::load(conn, &self.config.root)?
        } else {
            crate::shield::Shield::default()
        };
        super::instant::writes_into(&shield, &to_path)?;
        // With a layout, the folders below the target too (planning AS MUST 1).
        for f in super::overlap::arrival_folders(plan) {
            super::instant::writes_into(&shield, &f)?;
        }
        let (seen, root_id) = self.seen_for(conn, who)?;
        let cx = Ctx {
            conn,
            config: &self.config,
            root_id,
            seen: &seen,
        };
        let now = self.path_rules(&cx, plan)?;
        if now.leaves_hidden != plan.leaves_hidden || now.enters_hidden != plan.enters_hidden {
            return Err(refused(super::guard::CHANGED_SINCE));
        }
        let mut c = Counted::default();
        let mut decided: Vec<Vec<u8>> = target.names().map_err(|e| anyhow!("{e}"))?;
        // A copy that keeps the layout (T1b-2): the folders below the target each thing goes
        // into, as folders of the work list made as needed (or gone inside when there), each
        // with its source folder's mode and time; by their path below the target.
        let mut shells: std::collections::HashMap<Vec<u8>, usize> = Default::default();
        for (i, t) in plan.things.iter().enumerate() {
            let path = t.path_bytes();
            self.still_may(conn, who, &path, &to_path, false)?;
            let found = crate::safe::verify::find(root, &path).map_err(|_| {
                refused(format!(
                    "{} is not there any more. Nothing was copied.",
                    said(&path)
                ))
            })?;
            if (sides.inode_trusted(sides.reads_a_drive())
                && (found.stat.dev, found.stat.ino) != (t.dev, t.ino))
                || found.stat.kind != if t.folder { Kind::Folder } else { Kind::File }
            {
                return Err(refused(format!(
                    "{} changed since the Plan was made. Nothing was copied; make a new Plan.",
                    said(&path)
                )));
            }
            let own = last(&path).to_vec();
            let rel = plan
                .layout
                .get(i)
                .and_then(|h| hex::decode(h).ok())
                .unwrap_or_default();
            if !rel.is_empty() {
                let up = self.shell_works(root, &path, &rel, &mut shells, &mut c)?;
                self.walk(
                    &cx,
                    &found.parent,
                    &own,
                    &path,
                    Some(up),
                    &own,
                    None,
                    plan,
                    &mut c,
                    &join(&join(&to_path, &rel), &own),
                    &shield,
                    sides.to_fs,
                )?;
                if c.files > MOST_FILES {
                    return Err(refused(format!(
                        "This copy holds more than {MOST_FILES} files. Copy them in parts. Nothing was copied."
                    )));
                }
                continue;
            }
            // The name it arrives under at the top, settled on the disk as it is now.
            let (name, inside) = if t.folder {
                self.folder_arrival(&cx, &target, &decided, (&path, &own), &to_path, plan)?
            } else {
                (own.clone(), None)
            };
            decided.push(name.clone());
            // Planning AX 4: a name other than the Plan's (taken there since) is asked of the
            // hidden-folder rules again; a different answer refuses the job, nothing written.
            let planned = plan.arrive_as.get(i).and_then(|h| hex::decode(h).ok());
            if let Some(planned) = planned
                && planned != name
            {
                let rules = super::guard::Rules::load(conn)?;
                let was = rules.take(&cx, &path, &join(&to_path, &planned));
                let now = rules.take(&cx, &path, &join(&to_path, &name));
                if !matches!((was, now), (Ok(a), Ok(b)) if a == b) {
                    return Err(refused(super::guard::CHANGED_SINCE));
                }
            }
            self.walk(
                &cx,
                &found.parent,
                &own,
                &path,
                None,
                &name,
                inside,
                plan,
                &mut c,
                &join(&to_path, &name),
                &shield,
                sides.to_fs,
            )?;
            if c.files > MOST_FILES {
                return Err(refused(format!(
                    "This copy holds more than {MOST_FILES} files. Copy them in parts. Nothing was copied."
                )));
            }
        }
        let free = crate::drives::free_space(&target)?;
        if !sides.to_archive() {
            // A drive keeps the smaller of 256 MiB and 5 percent of its size free (BT.1 6).
            let keep = sides.keep_free();
            if free < c.bytes.saturating_add(keep) {
                return Err(refused(format!(
                    "There is not enough free space on the drive: {} is needed, and {} is always kept free; {} is free. Nothing was copied.",
                    size_words(c.bytes),
                    size_words(keep),
                    size_words(free)
                )));
            }
        } else if !super::plan::enough(free, c.bytes) {
            return Err(refused(format!(
                "There is not enough free space: {} is needed, and 1 GiB is always kept free; {} is free. Nothing was copied.",
                size_words(c.bytes),
                size_words(free)
            )));
        }
        conn.execute(
            "UPDATE file_jobs SET files=?2, bytes=?3, skipped=?4, done_files=0, done_bytes=0
              WHERE id=?1",
            params![job.id, c.files, c.bytes, c.left.len() as i64],
        )?;
        self.copy_note(job.id, json!({"counted": c}))
    }

    /// The name a chosen or inner folder arrives under in `dir` (which holds `taken_names`),
    /// and the folder there it goes inside when the answer is "inside" and a folder has the
    /// name (in any capitals).
    fn folder_arrival(
        &self,
        cx: &Ctx,
        dir: &Folder,
        taken_names: &[Vec<u8>],
        (from, own): (&[u8], &[u8]),
        into: &[u8],
        plan: &Plan,
    ) -> Result<(Vec<u8>, Option<Folder>)> {
        let key = crate::db::name_key(own);
        let same = taken_names
            .iter()
            .find(|n| crate::db::name_key(n) == key)
            .cloned();
        if let Some(there) = same {
            // Inside: when that answer was chosen, or when the folder there is one the stopped
            // copy this one finishes made itself ("Copy the rest").
            let st = dir.stat(&there).ok().filter(|s| s.kind == Kind::Folder);
            if let Some(st) = st
                && (plan.taken.folder == FolderTaken::Inside
                    || plan.own.iter().any(|o| (o.dev, o.ino) == (st.dev, st.ino)))
            {
                let inner = dir.open(&there).map_err(|e| anyhow!("{e}"))?;
                return Ok((there, Some(inner)));
            }
            let taken = taken_names.iter().map(|n| crate::db::name_key(n)).collect();
            let may = |n: &[u8]| super::guard::may_land(cx, from, &join(into, n)).is_ok();
            return Ok((super::guard::free_name(&taken, own, true, may)?, None));
        }
        Ok((own.to_vec(), None))
    }

    /// The folders of a copy that keeps the layout (T1b-2): for a thing at `path` that goes into
    /// `rel` below the target, a folder work for each part of `rel` not yet listed, with the
    /// mode and time of the same folder at the source; gives the work of the last. Each goes
    /// inside a folder of its name there (never numbered), or is made.
    fn shell_works(
        &self,
        root: &Folder,
        path: &[u8],
        rel: &[u8],
        shells: &mut std::collections::HashMap<Vec<u8>, usize>,
        c: &mut Counted,
    ) -> Result<usize> {
        let up = match path.iter().rposition(|b| *b == b'/') {
            Some(cut) => &path[..cut],
            None => &b""[..],
        };
        let anchor = &up[..up.len().saturating_sub(rel.len())];
        let anchor = anchor.strip_suffix(b"/").unwrap_or(anchor);
        let mut at: Vec<u8> = Vec::new();
        let mut parent: Option<usize> = None;
        for comp in rel.split(|b| *b == b'/').filter(|p| !p.is_empty()) {
            at = join(&at, comp);
            if let Some(&n) = shells.get(&at) {
                parent = Some(n);
                continue;
            }
            let src = join(anchor, &at);
            let st = crate::safe::verify::find(root, &src)
                .map(|f| f.stat)
                .map_err(|e| anyhow!("cannot look at {}: {e}", said(&src)))?;
            let n = c.work.len();
            c.work.push(Work {
                n,
                up: parent,
                from: hex::encode(&src),
                name: hex::encode(comp),
                folder: true,
                inside: true,
                size: 0,
                mtime: st.mtime_ns,
                dev: st.dev,
                ino: st.ino,
                mode: st.mode,
            });
            shells.insert(at.clone(), n);
            parent = Some(n);
        }
        parent.ok_or_else(|| anyhow!("a layout with no folder"))
    }

    /// Walks one thing of the source live (never through a link), adding to the work list.
    /// `inside`: the folder there it goes into, when it goes inside one.
    #[allow(clippy::too_many_arguments)]
    fn walk(
        &self,
        cx: &Ctx,
        parent_dir: &Folder,
        own: &[u8],
        from: &[u8],
        up: Option<usize>,
        name: &[u8],
        inside: Option<Folder>,
        plan: &Plan,
        c: &mut Counted,
        at: &[u8],
        shield: &crate::shield::Shield,
        to_fs: crate::places::FsKind,
    ) -> Result<()> {
        let st = parent_dir
            .stat(own)
            .map_err(|e| anyhow!("cannot look at {}: {e}", said(from)))?;
        let n = c.work.len();
        let mut work = Work {
            n,
            up,
            from: hex::encode(from),
            name: hex::encode(name),
            folder: false,
            inside: false,
            size: st.size,
            mtime: st.mtime_ns,
            dev: st.dev,
            ino: st.ino,
            mode: st.mode,
        };
        // A drive of a Windows format (brief 18 k): a name it cannot hold, and on FAT32 a file
        // of 4 GiB or more, is left out and listed, before anything is written.
        if to_fs.windows() && matches!(st.kind, Kind::File | Kind::Folder) {
            let why = if crate::places::check_name(name, to_fs).is_err() {
                Some("its name cannot be used on this drive's format".to_string())
            } else if st.kind == Kind::File
                && st.size > super::copy_sides::FAT_MOST
                && to_fs == crate::places::FsKind::Windows(crate::places::WinFs::Vfat)
            {
                Some(super::copy_sides::TOO_LARGE.to_string())
            } else {
                None
            };
            if let Some(why) = why {
                c.left.push(LeftOut {
                    from: hex::encode(from),
                    why,
                });
                return Ok(());
            }
        }
        match st.kind {
            Kind::File => {
                c.files += 1;
                c.bytes += st.size;
                c.work.push(work);
                Ok(())
            }
            Kind::Symlink | Kind::Special => {
                c.left.push(LeftOut {
                    from: hex::encode(from),
                    why: "it is a link or a special file, which is never copied".into(),
                });
                Ok(())
            }
            Kind::Folder => {
                // Planning AX 6: a folder there that this one goes inside ("Inside") is written
                // into: one left alone refuses the whole job, before anything is written.
                if inside.is_some() {
                    super::instant::writes_into(shield, at)?;
                }
                work.folder = true;
                work.inside = inside.is_some();
                work.size = 0;
                c.work.push(work);
                let dir = parent_dir
                    .open(own)
                    .map_err(|e| anyhow!("cannot open {}: {e}", said(from)))?;
                let mut names = dir
                    .names()
                    .map_err(|e| anyhow!("cannot read {}: {e}", said(from)))?;
                names.sort();
                let mut there: Vec<Vec<u8>> = match &inside {
                    Some(d) => d.names().map_err(|e| anyhow!("{e}"))?,
                    None => Vec::new(),
                };
                // Never copied, and never passed by in silence: the folder may not go after a
                // move then (`why_it_stays`).
                for child in names.iter().filter(|c| ours(c)) {
                    c.left.push(LeftOut {
                        from: hex::encode(join(from, child)),
                        why:
                            "its name is one that TidyDrive keeps for itself, so it is never copied"
                                .into(),
                    });
                }
                for child in names.iter().filter(|c| !ours(c)) {
                    let child_from = join(from, child);
                    // Nothing goes to a hidden place: asked of its own name before anything
                    // says whether that name is taken there.
                    super::guard::name_allowed(cx.seen, &join(at, child))?;
                    let kind = dir.stat(child).map(|s| s.kind).unwrap_or(Kind::Special);
                    let (child_name, child_inside) = match (&inside, kind) {
                        (Some(d), Kind::Folder) => {
                            let (nm, ins) =
                                self.folder_arrival(cx, d, &there, (&child_from, child), at, plan)?;
                            there.push(nm.clone());
                            (nm, ins)
                        }
                        _ => (child.clone(), None),
                    };
                    self.walk(
                        cx,
                        &dir,
                        child,
                        &child_from,
                        Some(n),
                        &child_name,
                        child_inside,
                        plan,
                        c,
                        &join(at, &child_name),
                        shield,
                        to_fs,
                    )?;
                }
                Ok(())
            }
        }
    }
}
