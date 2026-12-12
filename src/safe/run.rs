//! Running a Plan: the one call that moves files into the Safe Bin.

use super::back::{BatchDir, purge_date};
use super::disk::{self, Folder, Kind};
use super::manifest::{self, Item, Line, Parent};
use super::plan::{self, PlanGroup, Thing};
use super::spot::{Place, Spot};
use super::verify::{self, Content, Look};
use super::{Engine, Lock, Refusal, Who, count, lossy, mirror, refuse, size_words};
use crate::scan::plan::Away;
use crate::shield::Shield;
use anyhow::{Result, anyhow};
use rusqlite::{Connection, params};
use rustix::io::Errno;
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;

pub use super::leftovers::{Leftover, LeftoversOutcome};

#[derive(Debug, Clone, Default, Serialize)]
pub struct RunOutcome {
    pub batch: Option<String>,
    pub moved_items: i64,
    pub moved_files: i64,
    pub bytes: i64,
    /// Plain sentences about what stayed in its place, and why.
    pub skipped: Vec<String>,
    /// Why the clean-up stopped before the end, when it did.
    pub stopped: Option<String>,
    pub restore_point: Option<String>,
    pub text: String,
}

/// The mode and owner of every folder above a path, from the top down.
pub(super) fn parents_of(root: &Folder, above: &[Vec<u8>]) -> Result<Vec<Parent>, Errno> {
    let mut out = Vec::new();
    let mut at = root.open_self()?;
    for name in above {
        let st = at.stat(name)?;
        out.push(Parent {
            mode: st.mode,
            uid: st.uid,
            gid: st.gid,
        });
        at = at.open(name)?;
    }
    Ok(out)
}

impl Engine {
    /// Runs a Plan the engine made. `confirm` is the text of the Plan's button, which a Plan
    /// that needs the dialog must be confirmed with.
    pub fn run(
        &self,
        conn: &Connection,
        who: &Who,
        plan_id: &str,
        confirm: &str,
    ) -> Result<RunOutcome> {
        self.refusal_logged(conn, who, plan_id, || {
            let lock = self.lock()?;
            self.run_inner(&lock, conn, who, plan_id, confirm, None)
        })
    }

    /// As `run`, for a caller that holds the Safe Bin lock already. Ruling M1: the lock is
    /// taken once per action, and nothing under it ever takes it again.
    pub fn run_locked(
        &self,
        lock: &Lock,
        conn: &Connection,
        who: &Who,
        plan_id: &str,
        confirm: &str,
    ) -> Result<RunOutcome> {
        self.refusal_logged(conn, who, plan_id, || {
            self.run_inner(lock, conn, who, plan_id, confirm, None)
        })
    }

    /// As `run_locked`, for the Undo of a new folder or file (`ops::undo`), which made the
    /// delete Plan itself from the History line `of`: the run's History line says it is that
    /// Undo, so it is not one of the person's own moves and the line is undone. Only the engine
    /// calls this; nothing a page sends reaches it.
    pub(crate) fn run_undo_locked(
        &self,
        lock: &Lock,
        conn: &Connection,
        who: &Who,
        plan_id: &str,
        confirm: &str,
        of: &UndoOf,
    ) -> Result<RunOutcome> {
        self.refusal_logged(conn, who, plan_id, || {
            self.run_inner(lock, conn, who, plan_id, confirm, Some(of))
        })
    }

    /// A refused clean-up gets its History line, after the lock is let go.
    fn refusal_logged(
        &self,
        conn: &Connection,
        who: &Who,
        plan_id: &str,
        run: impl FnOnce() -> Result<RunOutcome>,
    ) -> Result<RunOutcome> {
        let who_name = who.name(self.owner());
        let out = run();
        if let Err(e) = &out
            && let Some(r) = e.downcast_ref::<Refusal>()
        {
            self.log(
                Some(conn),
                &who_name,
                "refused",
                "",
                &format!("A clean-up by {who_name} was refused: {}", r.text),
                json!({"plan": plan_id}),
            )?;
        }
        out
    }

    fn run_inner(
        &self,
        _lock: &Lock,
        conn: &Connection,
        who: &Who,
        plan_id: &str,
        confirm: &str,
        undo: Option<&UndoOf>,
    ) -> Result<RunOutcome> {
        let Some((state, expires, body)) = plan::load(conn, plan_id)? else {
            return refuse(
                "That is not a Plan TidyDrive made. Make a Plan first; only a Plan can move files.",
            );
        };
        if state != "open" {
            return refuse("That Plan was used already. Make a new one.");
        }
        if expires < self.now() {
            return refuse(
                "That Plan is more than an hour old. Make a new one, as things may have changed.",
            );
        }
        if body.by != who.key() {
            return Err(Refusal::not_allowed("That Plan was made by someone else.").into());
        }
        // A Main folder set or taken back since the Plan was made changes what it keeps and
        // what it calls a copy: never run on old facts (handover 12 section Y rule 7).
        if body.labels.as_deref() != Some(plan::labels_stamp(conn)?.as_str()) {
            return refuse("The Main folders changed since this Plan was made. Make a new Plan.");
        }
        if body.needs_dialog && confirm != body.button {
            return refuse(format!(
                "This clean-up must be confirmed in the Plan, with \"{}\".",
                body.button
            ));
        }
        // A delete: the owner's, and the rules of the paths settings name and of busy jobs
        // asked again now, under the lock.
        if body.ask == plan::THINGS {
            self.things_again(conn, who, &body)?;
        }
        let quick: String = conn
            .query_row("PRAGMA quick_check", [], |r| r.get(0))
            .unwrap_or_else(|_| "damaged".into());
        if quick != "ok" {
            return refuse("The index is damaged, so nothing can be moved. Put back still works.");
        }
        let Spot {
            root,
            dev: root_dev,
            ..
        } = self.spot(&Place::Archive)?;
        if root.is_read_only().unwrap_or(true) {
            return refuse(format!(
                "{} is mounted read-only, so nothing can be moved. Changes have to be allowed on the server first.",
                self.config.root.name
            ));
        }
        conn.execute(
            "UPDATE cleanup_plans SET state='running' WHERE id=?1 AND state='open'",
            [plan_id],
        )?;
        let restore_point = match self.ensure_restore_point(conn) {
            Ok(p) => p,
            Err(e) => {
                conn.execute(
                    "UPDATE cleanup_plans SET state='refused' WHERE id=?1",
                    [plan_id],
                )?;
                return Err(e);
            }
        };
        // Making the Safe Bin and the batch: when that fails (a full disk), nothing has moved.
        let not_begun = |e: anyhow::Error| -> Result<RunOutcome> {
            conn.execute(
                "UPDATE cleanup_plans SET state='refused' WHERE id=?1",
                [plan_id],
            )?;
            refuse(format!(
                "The clean-up could not begin ({e:#}), so nothing was moved."
            ))
        };
        let bin = match self.bin(&root, true) {
            Ok(Some(b)) => b,
            Ok(None) => return not_begun(anyhow!("the Safe Bin cannot be made")),
            Err(e) => return not_begun(e),
        };
        if bin.stat_self().map_err(|e| anyhow!("{e}"))?.dev != root_dev {
            conn.execute(
                "UPDATE cleanup_plans SET state='refused' WHERE id=?1",
                [plan_id],
            )?;
            return refuse(
                "The Safe Bin is on another file system than the root, so nothing can be moved.",
            );
        }

        // The batch and its manifest, on the disk before the first rename.
        let id = manifest::batch_name(self.now());
        let made = bin
            .make_folder(id.as_bytes(), 0o700)
            .map_err(|e| anyhow!("cannot make a batch in the Safe Bin: {e}"))
            .and_then(|_| {
                bin.open(id.as_bytes())
                    .map_err(|e| anyhow!("cannot open the new batch: {e}"))
            })
            .and_then(|dir| {
                dir.make_folder(manifest::ITEMS, 0o700)
                    .map_err(|e| anyhow!("cannot make the batch's items folder: {e}"))
                    .map(|_| dir)
            });
        let dir = match made {
            Ok(d) => d,
            Err(e) => return not_begun(e),
        };
        bin.sync().ok();
        // Where the renames file ends now: the renames after this are the batch's to follow.
        let renames_at = match bin.stat(manifest::RENAMES) {
            Ok(st) => Some(st.size as u64),
            Err(rustix::io::Errno::NOENT) => Some(0),
            Err(_) => None,
        };
        let mut bd = BatchDir {
            dir,
            batch: manifest::Batch {
                id: id.clone(),
                created: self.now(),
                by: who.key(),
                plan: plan_id.to_string(),
                root_dev,
                items: Default::default(),
                bad_lines: 0,
                closed: false,
                renames_at,
            },
        };
        // The whole Plan goes into the manifest before anything moves. When that cannot be
        // written (a full disk), nothing has moved: a plain refusal.
        let written: Result<Vec<(usize, usize, u32)>> = (|| {
            bd.add(Line::Batch {
                batch: id.clone(),
                version: manifest::VERSION,
                created: self.now(),
                by: who.key(),
                plan: plan_id.into(),
                root_dev,
                renames_at,
            })?;
            let mut n: u32 = 0;
            let mut numbered = Vec::new();
            for (gi, g) in body.groups.iter().enumerate() {
                for (ti, t) in g.extras.iter().enumerate() {
                    bd.add(Line::Item(planned_item(n, g, t, body.retention_days)))?;
                    numbered.push((gi, ti, n));
                    n += 1;
                }
            }
            Ok(numbered)
        })();
        let numbered = match written {
            Ok(n) => n,
            Err(e) => {
                conn.execute(
                    "UPDATE cleanup_plans SET state='refused' WHERE id=?1",
                    [plan_id],
                )?;
                return refuse(format!(
                    "The Plan could not be written down before the first move ({e:#}), so nothing was moved."
                ));
            }
        };
        mirror::write(conn, &bd.batch)?;
        let items = bd.items()?;

        let shield = Shield::load(conn, &self.config.root)?;
        let away = Away::new(&self.config.root);
        let in_bin = mirror::in_bin_paths(conn)?;
        let mut out = RunOutcome {
            batch: Some(id.clone()),
            restore_point,
            ..Default::default()
        };
        let mut keeper_cache: HashMap<Vec<u8>, Result<(Content, disk::Stat), String>> =
            HashMap::new();
        let mut moved_detail = Vec::new();
        let mut since_write = 0;
        'groups: for (gi, g) in body.groups.iter().enumerate() {
            let ns: Vec<(usize, u32)> = numbered
                .iter()
                .filter(|x| x.0 == gi)
                .map(|x| (x.1, x.2))
                .collect();
            if out.stopped.is_some() {
                for (_, n) in &ns {
                    bd.add(Line::NotMoved {
                        n: *n,
                        at: self.now(),
                        why: "the clean-up stopped".into(),
                    })
                    .ok();
                }
                continue;
            }
            // The copy that stays, read again now. An only copy (finding 0) has none.
            let keeper = if body.only_copy || g.group == 0 {
                None
            } else {
                match self.check_keepers(&root, g, &mut keeper_cache) {
                    Ok(k) => Some(k),
                    Err(why) => {
                        let first = lossy(&g.extras[0].path_bytes());
                        out.skipped.push(format!("{first} stays: {why}."));
                        for (_, n) in &ns {
                            bd.add(Line::NotMoved {
                                n: *n,
                                at: self.now(),
                                why: why.clone(),
                            })
                            .ok();
                        }
                        continue;
                    }
                }
            };
            for (ti, n) in ns {
                let t = &g.extras[ti];
                let path = t.path_bytes();
                let shown = lossy(&path);
                let skip = |bd: &mut BatchDir, out: &mut RunOutcome, why: String| -> Result<()> {
                    out.skipped.push(format!("{shown} stays: {why}."));
                    // Best effort: an item left without a line is recorded as not moved later.
                    bd.add(Line::NotMoved {
                        n,
                        at: self.now(),
                        why,
                    })
                    .ok();
                    Ok(())
                };
                if !who.may_touch(&path) {
                    skip(&mut bd, &mut out, "it is not in your folders".into())?;
                    continue;
                }
                if in_bin.contains(&path) {
                    skip(&mut bd, &mut out, "it is in the Safe Bin already".into())?;
                    continue;
                }
                if away.uncounted_place(&path, t.kind == "folder")
                    && !self.config.safety.removable_allow_changes
                {
                    skip(
                        &mut bd,
                        &mut out,
                        "it is on a removable drive that may not be changed".into(),
                    )?;
                    continue;
                }
                let found = match verify::find(&root, &path) {
                    Ok(f) => f,
                    Err(Errno::NOENT) => {
                        skip(&mut bd, &mut out, "it is not there any more".into())?;
                        continue;
                    }
                    Err(Errno::LOOP) | Err(Errno::NOTDIR) => {
                        skip(
                            &mut bd,
                            &mut out,
                            "a folder on its way is now a link".into(),
                        )?;
                        continue;
                    }
                    Err(e) => {
                        skip(&mut bd, &mut out, format!("it cannot be found ({e})"))?;
                        continue;
                    }
                };
                let want = if t.kind == "folder" {
                    Kind::Folder
                } else {
                    Kind::File
                };
                if found.stat.kind == Kind::Symlink {
                    skip(
                        &mut bd,
                        &mut out,
                        "it is a link, which is never followed or moved".into(),
                    )?;
                    continue;
                }
                if found.stat.kind != want {
                    skip(
                        &mut bd,
                        &mut out,
                        "it was replaced by something else".into(),
                    )?;
                    continue;
                }
                if found.stat.dev != root_dev {
                    skip(
                        &mut bd,
                        &mut out,
                        "it is on another file system than the Safe Bin".into(),
                    )?;
                    continue;
                }
                // A folder that goes whole after things of this batch inside it (a whole copy
                // after its files): only when each of those went, so nothing that stayed for
                // a reason is taken along with it.
                if t.kind == "folder"
                    && bd.batch.items.values().any(|s| {
                        s.item.n != n
                            && crate::paths::below(&s.item.path_bytes(), &path)
                            && s.state != manifest::State::Moved
                    })
                {
                    skip(
                        &mut bd,
                        &mut out,
                        "something in it stayed, so the folder stays too".into(),
                    )?;
                    continue;
                }
                // A delete: two names of one file, looked at again at the move itself, narrowing
                // the window after the check under the lock (safety NIT 2).
                if body.ask == plan::THINGS {
                    let linked = if found.stat.kind == Kind::File {
                        found.stat.nlink > 1
                    } else {
                        super::ops::things::second_name(
                            &found.parent,
                            &found.name,
                            &found.stat,
                            &path,
                        )
                        .is_some()
                    };
                    if linked {
                        skip(
                            &mut bd,
                            &mut out,
                            "it has two names now, not two copies, so it stays".into(),
                        )?;
                        continue;
                    }
                }
                let look = Look {
                    now: self.now(),
                    // A delete names these very things and can be put back: the 24-hour rule
                    // is for clean-ups by rules and findings (03 section 6).
                    not_recent: body.ask != plan::THINGS,
                    not_in_use: true,
                    shield: Some((&shield, path.clone())),
                    dev: Some(root_dev),
                };
                let content = match verify::content(&found.parent, &found.name, &found.stat, &look)
                {
                    Ok(c) => c,
                    Err(why) => {
                        skip(&mut bd, &mut out, why)?;
                        continue;
                    }
                };
                if let Some(k) = &keeper {
                    // The copy that stays, looked at again just before this move: the same
                    // file, not changed or gone while the copies before were moved.
                    let still =
                        verify::find(&root, &k.path).is_ok_and(|f| f.stat.same_thing(&k.stat));
                    if !still {
                        keeper_cache.remove(&k.path);
                        skip(
                            &mut bd,
                            &mut out,
                            "the copy that stays changed during the clean-up".into(),
                        )?;
                        continue;
                    }
                    if content.hash != k.hash {
                        skip(
                            &mut bd,
                            &mut out,
                            "it is not the same as the copy that stays any more".into(),
                        )?;
                        continue;
                    }
                    if !content.inodes.is_disjoint(&k.inodes) {
                        skip(&mut bd, &mut out, "it and the copy that stays are two names of the same file, not two copies".into())?;
                        continue;
                    }
                }
                let (above, _) = verify::split(&path);
                let parents = match parents_of(&root, &above) {
                    Ok(p) => p,
                    Err(e) => {
                        skip(
                            &mut bd,
                            &mut out,
                            format!("its folder cannot be read ({e})"),
                        )?;
                        continue;
                    }
                };
                let mut item = planned_item(n, g, t, body.retention_days);
                item.parents = parents;
                item.size = found.stat.size;
                item.mtime_ns = found.stat.mtime_ns;
                item.mode = found.stat.mode;
                item.uid = found.stat.uid;
                item.gid = found.stat.gid;
                item.dev = found.stat.dev;
                item.ino = found.stat.ino;
                item.hash = hex::encode(&content.hash);
                item.files = content.files;
                item.bytes = content.bytes;
                item.keeper = keeper.as_ref().map(|k| hex::encode(&k.path));
                item.keeper_ino = keeper
                    .as_ref()
                    .filter(|_| t.kind == "file")
                    .and_then(|k| k.inodes.iter().next().map(|i| i.1));
                super::failpoint::slow("bin_move");
                match self.move_in(&mut bd, &items, &found, &item, body.retention_days)? {
                    MoveIn::Moved => {}
                    MoveIn::Stays(why) => {
                        out.skipped.push(format!("{shown} stays: {why}."));
                        continue;
                    }
                    MoveIn::Stopped(why) => {
                        out.stopped = Some(why);
                        continue 'groups;
                    }
                }
                out.moved_items += 1;
                out.moved_files += item.files;
                out.bytes += item.bytes;
                if moved_detail.len() < 1000 {
                    moved_detail.push(json!({
                        "n": n,
                        "path": shown,
                        "original_date": item.mtime_ns / 1_000_000_000,
                        "kept": keeper.as_ref().map(|k| lossy(&k.path)),
                    }));
                }
                since_write += 1;
                if since_write >= 200 {
                    mirror::write(conn, &bd.batch)?;
                    super::failpoint::hit("db_commit");
                    since_write = 0;
                }
            }
        }
        mirror::write(conn, &bd.batch)?;
        super::failpoint::hit("db_commit");
        conn.execute(
            "UPDATE cleanup_plans SET state='ran' WHERE id=?1",
            [plan_id],
        )?;
        let who_name = who.name(self.owner());
        let mut text = format!(
            "{who_name} moved {} ({}) to the Safe Bin, kept {}.",
            count(out.moved_files, "file", "files"),
            size_words(out.bytes),
            manifest::retention_word(body.retention_days)
        );
        if !out.skipped.is_empty() {
            text.push_str(&format!(
                " {} stayed where they were.",
                count(out.skipped.len() as i64, "thing", "things")
            ));
        }
        if let Some(why) = &out.stopped {
            text.push_str(&format!(
                " The clean-up stopped early: {why}. Everything moved so far can be put back."
            ));
        }
        if body.only_copy {
            text.push_str(" It was the only copy, so it stays until it is deleted by hand.");
        } else if out.moved_items > 0
            && body.groups.iter().any(|g| g.group == 0)
            && body.retention_days != manifest::NEVER
        {
            text.push_str(" The only copies among them stay until they are deleted by hand.");
        }
        // The Undo's own words only when something moved (design MUST 1); otherwise the run's
        // sentence says what stayed.
        if let Some(u) = undo.filter(|_| out.moved_items > 0) {
            text = format!(
                "{who_name} undid making {}: it is in the Safe Bin, until it is deleted by hand. Put back makes it again.",
                u.what
            );
        }
        out.text = text.clone();
        let mut detail = json!({
            "items": moved_detail,
            "skipped": out.skipped.iter().take(1000).collect::<Vec<_>>(),
            "files": out.moved_files,
            "bytes": out.bytes,
            "retention_days": body.retention_days,
            "restore_point": out.restore_point,
        });
        if let Some(u) = undo {
            // The Undo of something made: not one of the person's moves (safety NIT 9), and,
            // when it moved what was made, that History line is undone (`ops::undo`).
            detail["undo"] = json!(true);
            if out.moved_items > 0 {
                detail["of"] = json!(u.seq);
            }
        }
        self.log(Some(conn), &who_name, "moved", &id, &text, detail)?;
        // After the History line: a stop between the two gives the line twice, never not at all.
        bd.add(Line::Closed { at: self.now() }).ok();
        Ok(out)
    }

    /// Announce, move, record: the one way a thing goes into the Safe Bin, after every check
    /// on it was made. A stop between any two steps is finished at the next start.
    pub(super) fn move_in(
        &self,
        bd: &mut BatchDir,
        items: &Folder,
        found: &verify::Found,
        item: &Item,
        retention_days: i64,
    ) -> Result<MoveIn> {
        let n = item.n;
        let announced = bd
            .add(Line::Item(item.clone()))
            .and_then(|_| bd.add(Line::Moving { n, at: self.now() }));
        if let Err(e) = announced {
            if let Some(s) = bd.batch.items.get_mut(&n) {
                s.state = manifest::State::Planned;
            }
            return Ok(MoveIn::Stopped(format!(
                "the manifest could not be written ({e})"
            )));
        }
        super::failpoint::hit("journal_write");
        let key = n.to_string().into_bytes();
        if let Err(e) = disk::rename_new(&found.parent, &found.name, items, &key, "rename") {
            let why = match e {
                Errno::NOSPC | Errno::DQUOT => "the disk is full".to_string(),
                Errno::XDEV => "it is on another file system".to_string(),
                Errno::INVAL => {
                    "this file system cannot rename without the risk of replacing something"
                        .to_string()
                }
                other => format!("the rename failed ({other})"),
            };
            // Was it moved after all (the error came after the rename)?
            if items.stat(&key).is_ok_and(|st| st.ino == found.stat.ino) {
                self.record_moved(bd, n, found.stat.ino, retention_days)?;
            } else {
                bd.add(Line::NotMoved {
                    n,
                    at: self.now(),
                    why: why.clone(),
                })
                .ok();
            }
            return Ok(MoveIn::Stopped(why));
        }
        super::failpoint::hit("after_rename");
        let now_in_bin = items.stat(&key);
        if !now_in_bin.is_ok_and(|st| st.ino == found.stat.ino) {
            // Something was swapped in at the last moment: it goes straight back.
            match disk::rename_new(items, &key, &found.parent, &found.name, "rename") {
                Ok(()) => bd.add(Line::NotMoved {
                    n,
                    at: self.now(),
                    why: "it was replaced at the last moment".into(),
                })?,
                Err(_) => {
                    self.record_moved(
                        bd,
                        n,
                        now_in_bin.map(|s| s.ino).unwrap_or(0),
                        retention_days,
                    )?;
                    self.hold(
                        bd,
                        n,
                        "it was replaced at the last moment and could not go back",
                    )?;
                }
            }
            return Ok(MoveIn::Stays("it was replaced at the last moment".into()));
        }
        if let Err(e) = self.record_moved(bd, n, found.stat.ino, retention_days) {
            // On the disk it is in the bin; the next start records it from the disk.
            return Ok(MoveIn::Stopped(format!(
                "the manifest could not be written ({e})"
            )));
        }
        super::failpoint::hit("manifest");
        Ok(MoveIn::Moved)
    }

    fn record_moved(&self, bd: &mut BatchDir, n: u32, ino: i64, retention_days: i64) -> Result<()> {
        let at = self.now();
        let days = if bd.batch.items.get(&n).is_some_and(|s| s.item.only_copy) {
            manifest::NEVER
        } else {
            retention_days
        };
        bd.add(Line::Moved {
            n,
            at,
            ino,
            purge_after: purge_date(at, days),
        })
    }
}

/// The Undo a run is, when the engine runs the delete of something made for its Undo: the
/// History line of the making, and the words of what was made.
#[derive(Debug, Clone)]
pub(crate) struct UndoOf {
    pub seq: i64,
    pub what: String,
}

/// How one move into the Safe Bin ended.
pub(super) enum MoveIn {
    Moved,
    /// It stays in its place, for this plain reason.
    Stays(String),
    /// Nothing more can be moved now, for this plain reason.
    Stopped(String),
}

fn planned_item(n: u32, g: &PlanGroup, t: &Thing, retention_days: i64) -> Item {
    Item {
        n,
        kind: t.kind.clone(),
        path: t.path.clone(),
        parents: Vec::new(),
        size: t.size,
        mtime_ns: t.mtime_ns,
        mode: 0,
        uid: 0,
        gid: 0,
        dev: t.dev,
        ino: t.ino,
        hash: g.hash.clone(),
        files: t.files,
        bytes: t.bytes,
        group: g.group,
        keeper: None,
        keeper_ino: None,
        only_copy: g.group == 0,
        retention_days: if g.group == 0 {
            manifest::NEVER
        } else {
            retention_days
        },
        twins_at: None,
    }
}

/// Lets go of open Plans past their hour; used by the daily round.
pub fn expire_plans(conn: &Connection, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE cleanup_plans SET state='expired' WHERE state='open' AND expires<?1",
        params![now],
    )?;
    Ok(())
}
