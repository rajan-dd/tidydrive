//! Copy to Archive, second names (file 15 E): a drive file the Archive already has can be shown
//! in the copy's folder too, as a second name (a hard link) of the Archive's file. It uses no
//! extra space. Every rule of part E is here, and the one call that links is `disk::link_new`.
//!
//! - E2: the Archive file is found again on the disk, one name at a time from the top, never
//!   through a link; a plain file with the device, inode, size, modified and change time of
//!   its index row, and that row holds the full fingerprint the drive file matched.
//!   What it holds was read just before, or has a mark that holds (`proved.rs`, ruling CL 1):
//!   never by the stored fingerprint alone.
//! - E3: after the link the new name must be that very file, or it is taken away again, only
//!   by its device and inode (in `link_new`).
//! - E4: written down before ("linking") and after ("linked"); after a cut a "linking" name is
//!   kept when it is that very file, else left alone. Nothing is ever removed here.
//! - E5, E6: which Archive file may be named, and by whom.
//! - E7: where the name arrives is checked by the caller with the copy's Landing rule.
//! - E8: whatever stops a second name leaves the file out and lists why; never a real copy.
//! - E10: the index follows at once (`reindex::linked`).

use super::file::deepest_there;
use super::*;
use crate::db::Paths;
use crate::proved::{self, Watch};
use crate::shield::Shield;
use std::collections::HashSet;

/// What became of one file's second name.
pub(super) enum Linked {
    /// Made (or made before a restart); written down with its path and the file it names.
    Made,
    /// Left out; the reason is written down with it.
    Left,
}

/// Why no Archive file with the content may be named. Ordered: a file in the Safe Bin is the
/// reason said first when one was among them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Why {
    NotYours,
    LeftAlone,
    SafeBin,
}

const XDEV: &str = "the Archive's file is on another part of the Archive (another dataset), where a second name cannot reach";

const WRONG_CONTENT: &str = "the Archive's file does not hold this content";

const NO_FILE: &str =
    "the Archive has no file with this content that a second name could be made of";

impl Why {
    fn words(self) -> &'static str {
        match self {
            Why::NotYours => {
                "the Archive's file with this content is outside your folders, so no second name of it is made for you"
            }
            Why::LeftAlone => {
                "the Archive's file with this content is left alone, so TidyDrive makes no second name of it"
            }
            Why::SafeBin => {
                "the Archive's file with this content waits in the Safe Bin, and a second name is never made of a file there"
            }
        }
    }
}

/// A reason of one file, said of many: "312 not shown: their Archive file is in the Safe Bin".
/// A reason that names its own case (an error) keeps its words.
pub fn why_of_many(why: &str) -> String {
    let many = if why == Why::SafeBin.words() {
        "their Archive file is in the Safe Bin"
    } else if why == Why::LeftAlone.words() {
        "their Archive file is left alone"
    } else if why == Why::NotYours.words() {
        "their Archive file is outside your folders"
    } else if why == NO_FILE {
        "the Archive has no such file now. Copy the drive again to be sure"
    } else if why == WRONG_CONTENT {
        "their Archive file holds something else now. Copy the drive again to be sure"
    } else if why == XDEV {
        "their Archive file is on another part of the Archive"
    } else if why == super::file::TAKEN_AWAY {
        "their folder of the copy was moved or removed since"
    } else {
        why
    };
    many.to_string()
}

/// One Archive file that may be named, as its index row has it, or as this copy wrote down the
/// file it made (`made`, planning AG MUST 3).
struct Candidate {
    path: Vec<u8>,
    row: disk::Stat,
    made: bool,
}

pub(super) struct Linker<'a> {
    conn: &'a Connection,
    engine: &'a Engine,
    root: &'a Folder,
    /// The copy the names belong to, and the job that makes them (the copy itself, or a later
    /// job for an old copy, file 15 G).
    copy: i64,
    job: i64,
    seen: &'a Seen,
    gate: &'a Gate,
    watch: &'a Watch<'a>,
    shield: Shield,
    mains: Vec<Vec<u8>>,
    in_bin: HashSet<Vec<u8>>,
    paths: Paths,
    done: i64,
}

/// Whether a path holds a name TidyDrive keeps for itself (the Safe Bin, a part-file, `.zfs`).
fn ours_on_the_way(path: &[u8]) -> bool {
    path.split(|b| *b == b'/').any(crate::places::ours)
}

impl<'a> Linker<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        conn: &'a Connection,
        engine: &'a Engine,
        root: &'a Folder,
        copy: i64,
        job: i64,
        seen: &'a Seen,
        gate: &'a Gate,
        watch: &'a Watch<'a>,
    ) -> Result<Linker<'a>> {
        let done: i64 = conn.query_row(
            "SELECT coalesce(max(generation),0) FROM runs WHERE state='done'",
            [],
            |r| r.get(0),
        )?;
        let mut linker = Linker {
            conn,
            engine,
            root,
            copy,
            job,
            seen,
            gate,
            watch,
            shield: Shield::load(conn, &engine.config.root)?,
            mains: crate::rollup::main_paths(conn)?,
            in_bin: crate::safe::mirror::in_bin_paths(conn, &engine.config.root.path)?,
            paths: Paths::default(),
            done,
        };
        linker.recover()?;
        Ok(linker)
    }

    /// E4 after a cut: a "linking" name that is that very file is kept and written down as
    /// made; anything else at that name is left alone, and the file is tried again.
    fn recover(&mut self) -> Result<()> {
        let rows: Vec<(i64, Vec<u8>, i64, i64)> = self
            .conn
            .prepare(
                "SELECT n,path,dev,ino FROM drive_copy_links WHERE copy=?1 AND state='linking'",
            )?
            .query_map([self.copy], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<Result<_, _>>()?;
        for (n, path, dev, ino) in rows {
            let (above, name) = split(&path);
            let ours = self
                .root
                .open_names(&above)
                .and_then(|d| d.stat(&name))
                .is_ok_and(|st| st.kind == Kind::File && (st.dev, st.ino) == (dev, ino));
            self.conn.execute(
                "UPDATE drive_copy_links SET state=?3, why=?4 WHERE copy=?1 AND n=?2",
                params![
                    self.copy,
                    n,
                    if ours { "linked" } else { "left" },
                    (!ours).then_some("cut by a restart before it was made")
                ],
            )?;
        }
        Ok(())
    }

    /// E6: who may have second names, into where. The owner anywhere; family only into their
    /// own folders. Never below a hidden prefix for anyone but the owner.
    pub(super) fn may_name_into(&self, target: &[u8]) -> bool {
        self.seen.is_owner()
            || (self.seen.access == crate::web_safe::Access::Family
                && self
                    .seen
                    .own
                    .iter()
                    .any(|o| crate::paths::within(target, o))
                && !self.seen.hidden_for_me(target))
    }

    /// E5 and E6: whether this Archive file may be named. Never in the Safe Bin, never a
    /// part-file or another of TidyDrive's own names, never a file left alone or inside a
    /// left-alone folder; protected ones may. Family: only inside their own folders, never
    /// below a hidden prefix.
    /// None when it may; otherwise why not, the most telling reason first (`Why` is ordered).
    fn may_name(&self, path: &[u8], hash: &[u8]) -> Option<Why> {
        if self.in_bin.contains(path) || ours_on_the_way(path) {
            return Some(Why::SafeBin);
        }
        if self.shield.file(path, Some(hash)).leave.is_some() {
            return Some(Why::LeftAlone);
        }
        if self.seen.is_owner() {
            return None;
        }
        let theirs = self.seen.access == crate::web_safe::Access::Family
            && self.seen.own.iter().any(|o| crate::paths::within(path, o))
            && !self.seen.hidden_for_me(path);
        (!theirs).then_some(Why::NotYours)
    }

    /// The Archive files that may be named for this content, best first: one in a Main folder,
    /// then the one the match found, then by a fixed order (the index's).
    fn candidates(
        &mut self,
        size: i64,
        hash: &[u8],
        found: &[u8],
    ) -> Result<(Vec<Candidate>, Option<Why>)> {
        // A file that went to the Safe Bin and whose place is listed since has a 'gone' row: it
        // is no candidate, and still the reason to say. One whose findings are still to be worked
        // out ('added': a copy a moment ago brought it) is a candidate, as the match takes it too:
        // `link` compares each with the disk and proves its content before it is named.
        let rows: Vec<(i64, Vec<u8>, i64, i64, i64, i64, i64, bool)> = self
            .conn
            .prepare_cached(
                "SELECT dir_id,name,dev,ino,size,mtime_ns,ctime_ns,status='gone' FROM files
                  WHERE full_hash=?1 AND size=?2
                    AND ((status IN ('ok','added') AND generation>=?3) OR status='gone') ORDER BY id",
            )?
            .query_map(params![hash, size, self.done], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            })?
            .collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        let mut not: Option<Why> = None;
        for (dir, name, dev, ino, size, mtime_ns, ctime_ns, gone) in rows {
            let path = self.paths.bytes(self.conn, dir, Some(&name))?;
            if gone {
                if self.in_bin.contains(&path) {
                    not = not.max(Some(Why::SafeBin));
                }
                continue;
            }
            if let Some(why) = self.may_name(&path, hash) {
                not = not.max(Some(why));
                continue;
            }
            out.push(Candidate {
                path,
                row: disk::Stat {
                    kind: Kind::File,
                    size,
                    mtime_ns,
                    ctime_ns,
                    dev,
                    ino,
                    ..disk::Stat::default()
                },
                made: false,
            });
        }
        if let Some(c) = self.found_unread(size, hash, found, &out)? {
            match c {
                Ok(c) => out.push(c),
                Err(why) => not = not.max(Some(why)),
            }
        }
        // The files this copy made itself, which the index may not hold yet (a second equal
        // file of the drive, planning AG MUST 3): as the copy wrote each down when it named it,
        // device, inode, size, both times and the fingerprint it read back from it. The same
        // rules of E5 and E6 hold for them.
        let made: Vec<(Vec<u8>, i64, i64, i64, i64, i64)> = self
            .conn
            .prepare_cached(
                "SELECT path,dev,ino,size,mtime_ns,ctime_ns FROM drive_copy_made
                  WHERE copy=?1 AND hash=?2 AND size=?3 ORDER BY n",
            )?
            .query_map(params![self.copy, hash, size], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<Result<_, _>>()?;
        for (path, dev, ino, size, mtime_ns, ctime_ns) in made {
            if out.iter().any(|c| c.path == path) {
                continue;
            }
            if let Some(why) = self.may_name(&path, hash) {
                not = not.max(Some(why));
                continue;
            }
            out.push(Candidate {
                path,
                row: disk::Stat {
                    kind: Kind::File,
                    size,
                    mtime_ns,
                    ctime_ns,
                    dev,
                    ino,
                    ..disk::Stat::default()
                },
                made: true,
            });
        }
        let in_main = |p: &[u8]| self.mains.iter().any(|m| crate::paths::within(p, m));
        out.sort_by_key(|c| (!in_main(&c.path), c.path != found));
        Ok((out, not))
    }

    /// The file the match found, when its row holds no fingerprint: the scan reads no file whose
    /// size no other file has, so most files of an Archive are such ones. The copy read it and
    /// found the content; `link` proves it again, as for every candidate, before it is named.
    fn found_unread(
        &mut self,
        size: i64,
        hash: &[u8],
        found: &[u8],
        out: &[Candidate],
    ) -> Result<Option<std::result::Result<Candidate, Why>>> {
        if found.is_empty() || out.iter().any(|c| c.path == found) {
            return Ok(None);
        }
        let root_id = crate::scan::root_id(self.conn, &self.engine.config)?;
        let (above, name) = split(found);
        let Some(dir) = db::dir_at(self.conn, root_id, &above.join(&b'/'))? else {
            return Ok(None);
        };
        let row = self
            .conn
            .prepare_cached(
                "SELECT dev,ino,mtime_ns,ctime_ns FROM files
                  WHERE dir_id=?1 AND name=?2 AND size=?3 AND full_hash IS NULL
                    AND status IN ('ok','added')
                    AND generation>=?4",
            )?
            .query_row(params![dir, name, size, self.done], |r| {
                Ok(disk::Stat {
                    kind: Kind::File,
                    size,
                    dev: r.get(0)?,
                    ino: r.get(1)?,
                    mtime_ns: r.get(2)?,
                    ctime_ns: r.get(3)?,
                    ..disk::Stat::default()
                })
            })
            .optional()?;
        let Some(row) = row else { return Ok(None) };
        Ok(Some(match self.may_name(found, hash) {
            Some(why) => Err(why),
            None => Ok(Candidate {
                path: found.to_vec(),
                row,
                made: false,
            }),
        }))
    }

    fn note(
        &self,
        n: i64,
        path: &[u8],
        named: Option<&[u8]>,
        st: Option<&disk::Stat>,
        state: &str,
        why: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO drive_copy_links(copy,n,path,named,dev,ino,state,why,at,job)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
             ON CONFLICT(copy,n) DO UPDATE SET path=?3, named=?4, dev=?5, ino=?6, state=?7, why=?8, at=?9, job=?10",
            params![
                self.copy,
                n,
                path,
                named,
                st.map(|s| s.dev),
                st.map(|s| s.ino),
                state,
                why,
                db::now(),
                self.job
            ],
        )?;
        Ok(())
    }

    pub(super) fn left(&self, n: i64, path: &[u8], why: &str) -> Result<Linked> {
        self.note(n, path, None, None, "left", Some(why))?;
        Ok(Linked::Left)
    }

    /// Shows the drive file `rel` (number `n` of the copy's list) in the copy's folder
    /// `target` as a second name of an Archive file with this content. `found` is where the
    /// match found it. The caller checked where it arrives (E7).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn link(
        &mut self,
        maker: &super::file::Maker,
        target: &[u8],
        n: i64,
        rel: &[u8],
        size: i64,
        hash: &[u8],
        found: &[u8],
    ) -> Result<Linked> {
        let path = crate::paths::join(target, rel);
        let made_before: bool = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM drive_copy_links WHERE copy=?1 AND n=?2 AND state='linked')",
                params![self.copy, n],
                |r| r.get(0),
            )?;
        if made_before {
            return Ok(Linked::Made);
        }
        if !self.may_name_into(target) {
            return self.left(n, &path, "second names are made only in your own folders");
        }
        let (candidates, not) = self.candidates(size, hash, found)?;
        if candidates.is_empty() {
            return self.left(n, &path, not.map_or(NO_FILE, Why::words));
        }
        let (above, name) = split(rel);
        let mut why = String::new();
        for c in candidates {
            // E2: the Archive file as its row has it, found again one name at a time.
            let (c_above, c_name) = split(&c.path);
            let Ok(from) = self.root.open_names(&c_above) else {
                why = "the Archive's file is not there any more".into();
                continue;
            };
            let same = from.stat(&c_name).is_ok_and(|st| {
                st.kind == Kind::File
                    && (st.dev, st.ino, st.size, st.mtime_ns, st.ctime_ns)
                        == (
                            c.row.dev,
                            c.row.ino,
                            c.row.size,
                            c.row.mtime_ns,
                            c.row.ctime_ns,
                        )
            });
            if !same {
                why = if c.made {
                    "the file this copy made changed since it was made".into()
                } else {
                    "the Archive's file changed since the last scan".into()
                };
                continue;
            }
            // E8 and E9: a file on another part of the Archive (another dataset) cannot be
            // named there; that is known from the folder the name would arrive in, or the
            // nearest one above it that is there, before any folder is made (AG SHOULD 6).
            let dir_path = crate::paths::join(target, &above.join(&b'/'));
            let here = match &maker.top {
                Some((top, open)) if !crate::paths::within(&dir_path, top) || dir_path == *top => {
                    open.stat_self().ok()
                }
                _ => deepest_there(self.root, &dir_path)
                    .ok()
                    .and_then(|(f, _)| f.stat_self().ok()),
            };
            if here.is_some_and(|h| h.dev != c.row.dev)
                || crate::safe::failpoint::fails("link_xdev")
            {
                why = XDEV.into();
                continue;
            }
            // What the Archive's file holds: read now, or by its mark (E2).
            match proved::prove(self.conn, self.root, &c.path, self.gate, Some(self.watch))? {
                Some(p) if p.stat.five_facts() == c.row.five_facts() && p.hash == hash => {}
                Some(p) if p.stat.five_facts() == c.row.five_facts() => {
                    why = WRONG_CONTENT.into();
                    continue;
                }
                _ => {
                    why = "the Archive's file changed while it was read".into();
                    continue;
                }
            }
            // E9: the folders are made only now, as the first file arrives.
            let dir = maker.folder(&dir_path)?;
            self.note(n, &path, Some(&c.path), Some(&c.row), "linking", None)?;
            return match disk::link_new(&from, &c_name, &dir, &name, &c.row) {
                Ok(made) => {
                    self.note(n, &path, Some(&c.path), Some(&c.row), "linked", None)?;
                    let got = crate::safe::reindex::linked(
                        self.conn,
                        &self.engine.config,
                        self.root,
                        &dir_path,
                        &name,
                        &c.row,
                        &made,
                    );
                    // Written down when it did not follow; the name itself is made (A5).
                    let _heard = crate::safe::reindex::heard(self.conn, "second name", &path, got);
                    Ok(Linked::Made)
                }
                Err(rustix::io::Errno::EXIST) => {
                    // That very file, named before a cut, is this copy's; anything else stays.
                    let ours = dir.stat(&name).is_ok_and(|st| {
                        st.kind == Kind::File && (st.dev, st.ino) == (c.row.dev, c.row.ino)
                    });
                    if ours {
                        self.note(n, &path, Some(&c.path), Some(&c.row), "linked", None)?;
                        Ok(Linked::Made)
                    } else {
                        self.left(
                            n,
                            &path,
                            "another file has that name there already, and it is never replaced",
                        )
                    }
                }
                Err(rustix::io::Errno::STALE) => self.left(
                    n,
                    &path,
                    "the Archive's file changed while it was named, so no second name was made",
                ),
                Err(rustix::io::Errno::XDEV) => self.left(n, &path, XDEV),
                Err(rustix::io::Errno::MLINK) => self.left(
                    n,
                    &path,
                    "the Archive's file has as many names as it can have",
                ),
                Err(e) => self.left(n, &path, &format!("no second name could be made ({e})")),
            };
        }
        self.left(n, &path, &why)
    }
}
