//! The files a copy was making when the program was cut, right after they got their names: nobody
//! knows whether those names were saved on the disk. They are kept in the setting
//! `drive_copy_cut:<copy>` until the copy named each once more itself (`file::one_file`), or it
//! is over: then the ones left are written down as not saved (`unsaved`).
//!
//! The setting holds "<device>:<inode>", after it "@<number of the item>", and after that
//! "^<time since the machine started, as the part-file was made>" and "=<the item's path, in hex>",
//! apart by spaces. A program from before these reads the first and passes the others by. The path
//! is kept because the item's row is not: an original that changed is a new row when the drive is
//! listed again (`listed::take_place`).
//!
//! When the machine itself started again since, there is no doubt left: a file that is there was
//! read from the disk with its name, and its content was saved before it got that name. It is not
//! noted then; its folder is listed again, so the next pass reads it. One that is not there was
//! never said to be copied.

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

/// `drive_copies.part_up` is of the part-file that is written down with it: a program from before
/// it writes another part-file and leaves it as it is, so then it is taken away.
pub const PART_UP: &str = "
CREATE TRIGGER IF NOT EXISTS drive_copy_part_up AFTER UPDATE OF part_name ON drive_copies
  WHEN new.part_up IS NOT NULL AND new.part_up=old.part_up BEGIN
  UPDATE drive_copies SET part_up=NULL WHERE id=new.id; END;
";

/// A copy that is over could not be looked at: the worker's regular look tries again.
static AGAIN: AtomicBool = AtomicBool::new(false);

/// How many folders are looked in for a file whose number is not known.
const LOOK_IN: usize = 20;

pub(super) struct Cut {
    pub(super) dev: i64,
    pub(super) ino: i64,
    /// Its number in the copy's own list.
    n: Option<i64>,
    /// The time since the machine started when it was made, in billionths of a second.
    up: Option<i64>,
    /// The item's path below what is copied.
    rel: Option<Vec<u8>>,
}

impl Cut {
    /// Whether the machine started again since: that time counts from there, so it is lower now.
    fn over(&self) -> bool {
        (self.up.zip(unsaved::up_ns())).is_some_and(|(then, now)| now < then)
    }
}

fn key(id: i64) -> String {
    format!("drive_copy_cut:{id}")
}

pub(super) fn files(conn: &Connection, id: i64) -> Result<Vec<Cut>> {
    let text = db::setting(conn, &key(id))?.unwrap_or_default();
    let mut all: Vec<Cut> = Vec::new();
    for t in text.split(' ') {
        if let Some(n) = t.strip_prefix('@') {
            if let Some(last) = all.last_mut() {
                last.n = n.parse().ok();
            }
        } else if let Some(up) = t.strip_prefix('^') {
            if let Some(last) = all.last_mut() {
                last.up = up.parse().ok();
            }
        } else if let Some(rel) = t.strip_prefix('=') {
            if let Some(last) = all.last_mut() {
                last.rel = hex::decode(rel).ok();
            }
        } else if let Some((dev, ino)) = t.split_once(':')
            && let (Ok(dev), Ok(ino)) = (dev.parse(), ino.parse())
        {
            all.push(Cut {
                dev,
                ino,
                n: None,
                up: None,
                rel: None,
            });
        }
    }
    Ok(all)
}

fn set(conn: &Connection, id: i64, all: &[Cut]) -> Result<()> {
    if all.is_empty() {
        conn.execute("DELETE FROM settings WHERE key=?1", [key(id)])?;
        return Ok(());
    }
    let words: Vec<String> = (all.iter())
        .map(|c| {
            let n = c.n.map_or(String::new(), |n| format!(" @{n}"));
            let up = c.up.map_or(String::new(), |up| format!(" ^{up}"));
            let rel = (c.rel.as_ref()).map_or(String::new(), |r| format!(" ={}", hex::encode(r)));
            format!("{}:{}{n}{up}{rel}", c.dev, c.ino)
        })
        .collect();
    db::set_setting(conn, &key(id), &words.join(" "))
}

/// The part-file `part` of copy `id` has another name now, perhaps its own. A list the copy writes
/// (its part-name has no number) is no copy of anything, and not kept here. `up`: `Cut::up`.
pub(super) fn add(conn: &Connection, id: i64, part: &Part, up: Option<i64>) -> Result<()> {
    let mut all = files(conn, id)?;
    if !all.iter().any(|c| (c.dev, c.ino) == (part.dev, part.ino)) {
        let n: Option<i64> = (part.name.strip_prefix(&*transfer::prefix("drive", id)))
            .and_then(|rest| rest.split(|b| *b == b'.').next())
            .and_then(|n| std::str::from_utf8(n).ok()?.parse().ok());
        if n.is_none() {
            return Ok(());
        }
        let rel = conn
            .query_row(
                "SELECT f.rel FROM drive_files f JOIN drive_copies c ON c.own_scan=f.scan
                  WHERE c.id=?1 AND f.n=?2",
                params![id, n],
                |r| r.get(0),
            )
            .optional()?;
        all.push(Cut {
            dev: part.dev,
            ino: part.ino,
            n,
            up,
            rel,
        });
    }
    set(conn, id, &all)
}

/// The highest number of an item among them, -1 when there is none.
pub(super) fn last_number(conn: &Connection, id: i64) -> Result<i64> {
    Ok((files(conn, id)?.iter().filter_map(|c| c.n))
        .max()
        .unwrap_or(-1))
}

/// The copy itself named this one once more, or wrote down that it may not be saved.
pub(super) fn settled(conn: &Connection, id: i64, dev: i64, ino: i64) -> Result<()> {
    let mut all = files(conn, id)?;
    let had = all.len();
    all.retain(|c| (c.dev, c.ino) != (dev, ino));
    if all.len() < had {
        set(conn, id, &all)?;
    }
    Ok(())
}

/// Copy `id` is over: each file it did not come to again may not be saved, and is written down
/// as such while it is there. What cannot be written down now waits (`unsaved`), and is found
/// here again at the worker's next look (`look_again`).
pub(super) fn at_end(conn: &Connection, engine: &Engine, id: i64) {
    let settle = || -> Result<()> {
        let all = files(conn, id)?;
        if all.is_empty() {
            return Ok(());
        }
        let root = engine.root()?;
        let target = super::plan::refind_target(conn, engine, id).or_else(|_| {
            conn.query_row("SELECT target FROM drive_copies WHERE id=?1", [id], |r| {
                r.get::<_, Vec<u8>>(0)
            })
        })?;
        for c in &all {
            if let Some((dir, path, st)) = find(conn, &root, id, &target, c)? {
                if c.over() {
                    let folder = crate::shield::parent(&path);
                    crate::safe::reindex::want(conn, &[(folder, false)])?;
                } else {
                    unsaved::note_unsure(conn, &Place::Archive, &dir, &path, &st)?;
                }
            } else if !c.over() {
                // Gone, or its folder was renamed or moved meanwhile: nobody can say which.
                tracing::warn!(
                    copy = id,
                    device = c.dev,
                    inode = c.ino,
                    "a file this copy was cut at is not where it was made any more; it was not written down that it may not be saved"
                );
            }
        }
        set(conn, id, &[])
    };
    if let Err(e) = settle() {
        AGAIN.store(true, Ordering::Relaxed);
        tracing::warn!(copy = id, problem = %format!("{e:#}"), "files a copy was cut at are looked at again later");
    }
}

/// The worker's regular look: the files that could not be looked at when their copy ended.
pub fn look_again(open: impl FnOnce() -> Result<Connection>, engine: &Engine) {
    if AGAIN.swap(false, Ordering::Relaxed)
        && let Err(e) = open().and_then(|conn| at_start(&conn, engine))
    {
        AGAIN.store(true, Ordering::Relaxed);
        tracing::warn!(problem = %format!("{e:#}"), "files that copies were cut at were not looked at");
    }
}

/// At the program's start, and later (`look_again`): the same for every copy that is over, or is not known any more.
pub(super) fn at_start(conn: &Connection, engine: &Engine) -> Result<()> {
    let ids: Vec<i64> = conn
        .prepare(
            "SELECT CAST(substr(key,16) AS INTEGER) AS id FROM settings
              WHERE key GLOB 'drive_copy_cut:*' AND NOT EXISTS(SELECT 1 FROM drive_copies c
                WHERE c.id=CAST(substr(key,16) AS INTEGER) AND c.state IN ('waiting','running','stopping'))",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in ids {
        at_end(conn, engine, id);
    }
    Ok(())
}

type Found = (Folder, Vec<u8>, disk::Stat);

/// Where the file is now, if it is still there: in the folder its item goes into, under any name.
/// Without a number, in the folders of the first items the copy did not do.
fn find(
    conn: &Connection,
    root: &Folder,
    id: i64,
    target: &[u8],
    c: &Cut,
) -> Result<Option<Found>> {
    let kept = c.rel.clone().map(|rel| vec![rel]);
    let rels: Vec<Vec<u8>> = match kept {
        Some(rel) => rel,
        None => conn
        .prepare(
            "SELECT f.rel FROM drive_files f JOIN drive_copies c ON c.own_scan=f.scan
              WHERE c.id=?1 AND CASE WHEN ?2 IS NULL THEN f.state IN ('listed','new') ELSE f.n=?2 END
              ORDER BY f.state='new', f.n LIMIT 2000",
        )?
        .query_map(params![id, c.n], |r| r.get(0))?
        .collect::<Result<_, _>>()?,
    };
    let mut folders: Vec<Vec<u8>> = Vec::new();
    for rel in rels {
        let folder = crate::paths::join(target, crate::shield::parent(&rel));
        if !folders.contains(&folder) {
            folders.push(folder);
        }
        if folders.len() >= LOOK_IN {
            break;
        }
    }
    for folder in folders {
        use rustix::io::Errno;
        let dir = match root.open_names(&split_all(&folder)) {
            Ok(dir) => dir,
            Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => continue,
            Err(e) => return Err(anyhow!("a folder of the copy cannot be opened: {e}")),
        };
        for name in dir.names().map_err(|e| anyhow!("{e}"))? {
            match dir.stat_maybe(&name) {
                Ok(Some(st)) if st.kind == Kind::File && (st.dev, st.ino) == (c.dev, c.ino) => {
                    return Ok(Some((dir, crate::paths::join(&folder, &name), st)));
                }
                Ok(_) => {}
                Err(e) => return Err(anyhow!("{e}")),
            }
        }
    }
    Ok(None)
}
