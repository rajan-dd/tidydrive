//! The end of a copy job: the check step (every copy is there as it was made), the index
//! step (the index learns of every folder and file made, at once), and the job's one History
//! line, however it ended.

use super::FileJob;
use super::copy_list::{FolderDone, Replay};
use super::plan::Plan;
use super::refs::said;
use crate::safe::disk::Kind;
use crate::safe::{Engine, Refusal, count, reindex, size_words};
use crate::scan::part::Now;
use crate::shield::parent;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn refused(text: impl Into<String>) -> anyhow::Error {
    Refusal::new(text).into()
}

/// The file a copy was made of.
struct Source {
    path: Vec<u8>,
    quick: Option<Vec<u8>>,
}

/// How many new rows are written in one go.
const ROWS_AT_ONCE: usize = 500;
/// And no longer than this: a slow disk or a busy machine takes as long for fewer rows.
const LOCKED: Duration = Duration::from_millis(250);

/// A block waits for its turn to write before it reads: it never ends for what somebody else
/// wrote in between.
fn block(conn: &Connection) -> rusqlite::Result<rusqlite::Transaction<'_>> {
    rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
}

impl Engine {
    /// The check step: every copy made is there, the very file, as it was made.
    pub(super) fn copy_check(&self, job: &FileJob) -> Result<()> {
        let r = Replay::of(&self.files_journal().lines(job.id));
        if job.place_to != "archive" {
            return self.drive_copy_check(job, &r);
        }
        let root = self.root()?;
        for m in &r.made {
            let good = crate::safe::verify::find(&root, &m.to).is_ok_and(|f| {
                f.stat.kind == Kind::File
                    && (f.stat.dev, f.stat.ino, f.stat.size, f.stat.mtime_ns)
                        == (m.dev, m.ino, m.size, m.mtime)
                    // Another change time only: its content is read and compared (A1).
                    && (m.ctime.is_none()
                        || m.is_as_made(&f.stat)
                        || f.parent.open_file(&f.name).is_ok_and(|fd| {
                            crate::safe::disk::hash_open(&fd)
                                .is_ok_and(|(h, _)| hex::encode(h) == m.hash)
                        }))
            });
            if !good {
                return Err(refused(format!(
                    "The copy {} is missing, or changed after it was made. What was copied stays",
                    said(&m.to)
                )));
            }
        }
        Ok(())
    }

    /// The check step on a drive (brief 18 d, j): every copy is there with the size and time it
    /// was made with, and its fingerprint read again from the drive is the one it was written
    /// with. Never by inode: a drive that came back may give other numbers.
    fn drive_copy_check(&self, job: &FileJob, r: &Replay) -> Result<()> {
        let sides = self.copy_sides(job)?;
        for m in &r.made {
            let good = crate::safe::verify::find(&sides.dst, &m.to).is_ok_and(|f| {
                f.stat.kind == Kind::File
                    && (f.stat.size, f.stat.mtime_ns) == (m.size, m.mtime)
                    && f.parent.open_file(&f.name).is_ok_and(|fd| {
                        crate::safe::disk::hash_open(&fd)
                            .is_ok_and(|(h, _)| hex::encode(h) == m.hash)
                    })
            });
            if !good {
                return Err(refused(format!(
                    "The copy {} is missing, or changed after it was made. What was copied stays",
                    said(&m.to)
                )));
            }
        }
        Ok(())
    }

    /// The index step: every folder and file made gets its row at once, in one transaction.
    /// A row the index cannot take is written down and left to the settling scan (A5). A file
    /// that is not as it was written down gets a row without a fingerprint (A1). Only the
    /// Archive has an index.
    pub(super) fn copy_index(&self, conn: &Connection, job: &FileJob) -> Result<()> {
        if job.place_to != "archive" {
            return Ok(());
        }
        let done = self.copy_index_rows(conn, job);
        // A failure is written down here, after the block of rows it was in is undone.
        let later = matches!(done, Ok(Some(Now::Later | Now::Reading)));
        reindex::heard(conn, "copy", b"", done.map(|_| true))?;
        self.changed_now();
        if later {
            self.settle_soon();
        }
        Ok(())
    }

    /// What came of the findings, which for a copy are worked out with its last rows; None for
    /// the other jobs, whose pass comes later.
    fn copy_index_rows(&self, conn: &Connection, job: &FileJob) -> Result<Option<Now>> {
        crate::safe::failpoint::slow("copy_index");
        let r = Replay::of(&self.files_journal().lines(job.id));
        let root = self.root()?;
        // The quick fingerprint of each big copy, read before the index is locked: without it
        // the next scan reads every file of its size whole.
        let sources = self.copy_sources(conn, job, &r)?;
        let quick: Vec<Option<Vec<u8>>> = r
            .made
            .iter()
            .zip(&sources)
            .map(|(m, source)| {
                // The source's row has it already.
                if let Some(print) = source.as_ref().and_then(|s| s.quick.clone()) {
                    return Some(print);
                }
                let f = crate::safe::verify::find(&root, &m.to).ok()?;
                let fd = f.parent.open_file(&f.name).ok()?;
                let print = crate::drive_match::quick_print(&fd, m.size).ok()??;
                let is = crate::safe::disk::stat_fd(&fd).ok()?;
                ((is.dev, is.ino) == (m.dev, m.ino) && m.is_as_made(&is)).then_some(print)
            })
            .collect();
        let mut tx = block(conn)?;
        let mut began = Instant::now();
        // With the rows of each block: a stop, or a pass that ends between two blocks, leaves
        // the findings owed for the rows that are there.
        crate::scan::owed::part_findings(conn)?;
        let mut folders: Vec<(&usize, &FolderDone)> =
            r.folders.iter().filter(|(_, f)| f.made).collect();
        folders.sort_by_key(|(n, _)| **n);
        for (_, f) in folders {
            if let Ok(found) = crate::safe::verify::find(&root, &f.to)
                && (found.stat.dev, found.stat.ino) == (f.dev, f.ino)
            {
                let up = parent(&f.to);
                if !reindex::added_folder(conn, &self.config, up, &found.name, &found.stat)? {
                    reindex::heard(conn, "copied folder", &f.to, Ok(false))?;
                }
            }
        }
        for (i, ((m, quick), source)) in r.made.iter().zip(&quick).zip(&sources).enumerate() {
            // In blocks, so that the index is never locked for long: a person can act meanwhile.
            if i > 0 && (i % ROWS_AT_ONCE == 0 || began.elapsed() > LOCKED) {
                tx.commit()?;
                tx = block(conn)?;
                began = Instant::now();
                crate::scan::owed::part_findings(conn)?;
            }
            let Ok(hash) = hex::decode(&m.hash) else {
                continue;
            };
            if let Ok(found) = crate::safe::verify::find(&root, &m.to)
                && (found.stat.dev, found.stat.ino) == (m.dev, m.ino)
            {
                let proved = m.is_as_made(&found.stat).then_some(&hash[..]);
                let up = parent(&m.to);
                if !reindex::added_file(
                    conn,
                    &self.config,
                    up,
                    &found.name,
                    &found.stat,
                    proved,
                    proved.and(quick.as_deref()),
                )? {
                    reindex::heard(conn, "copied file", &m.to, Ok(false))?;
                }
            }
            if let (Some(source), Some(facts)) = (source, m.source) {
                self.source_row(conn, &root, source, facts, &hash, quick.as_deref())?;
            }
        }
        let now = match job.action {
            super::Action::Copy | super::Action::Upload => {
                Some(crate::scan::part::now(conn, &self.config)?)
            }
            _ => None,
        };
        if now == Some(Now::Later) && job.action == super::Action::Copy {
            // The folders it copied into and from: nothing else may wait to be listed.
            let mut own: std::collections::BTreeSet<&[u8]> = Default::default();
            own.extend(r.made.iter().map(|m| parent(&m.to)));
            own.extend(r.folders.values().map(|f| parent(&f.to)));
            own.extend(sources.iter().flatten().map(|s| parent(&s.path)));
            let own: Vec<&[u8]> = own.into_iter().collect();
            crate::scan::owed::rows_known_of(conn, &own)?;
        }
        tx.commit()?;
        Ok(now)
    }

    /// Where the source of each copy made is, when its facts were written down with its
    /// fingerprint, and the quick fingerprint its row has.
    fn copy_sources(
        &self,
        conn: &Connection,
        job: &FileJob,
        r: &Replay,
    ) -> Result<Vec<Option<Source>>> {
        let from: std::collections::HashMap<usize, &str> = match &r.counted {
            Some(c) if job.place_from == "archive" => {
                c.work.iter().map(|w| (w.n, w.from.as_str())).collect()
            }
            _ => Default::default(),
        };
        r.made
            .iter()
            .map(|m| {
                let (Some(facts), Some(path)) = (m.source, from.get(&m.n)) else {
                    return Ok(None);
                };
                let quick = conn
                    .prepare_cached(
                        "SELECT partial_hash FROM files WHERE dev=?1 AND ino=?2 AND size=?3 AND mtime_ns=?4
                            AND ctime_ns=?5 AND status IN ('ok','added') AND partial_hash IS NOT NULL LIMIT 1",
                    )?
                    .query_row(facts, |r| r.get(0))
                    .optional()?;
                Ok(Some(Source {
                    path: hex::decode(path)?,
                    quick,
                }))
            })
            .collect()
    }

    /// The source of a copy was read whole while it was copied, and its five facts were the same
    /// before and after: while the disk and its row still say the same five, its row gets the
    /// fingerprint, under each of its names. A row that says anything else is doubtful: its
    /// folder is listed again, its findings go, and a whole scan is owed.
    fn source_row(
        &self,
        conn: &Connection,
        root: &crate::safe::disk::Folder,
        source: &Source,
        facts: [i64; 5],
        hash: &[u8],
        quick: Option<&[u8]>,
    ) -> Result<()> {
        let now = crate::safe::verify::find(root, &source.path);
        let [dev, ino, size, mtime, ctime] = facts;
        let as_read = now.is_ok_and(|f| {
            f.stat.kind == Kind::File && f.stat.five_facts() == (dev, ino, size, mtime, ctime)
        });
        let root_id = crate::scan::root_id(conn, &self.config)?;
        let Some(id) = crate::db::file_at(conn, root_id, &source.path)? else {
            return Ok(());
        };
        type Row = (i64, [i64; 5], String, Option<Vec<u8>>);
        let (dir, row, status, had): Row = conn
            .prepare_cached(
                "SELECT dir_id,dev,ino,size,mtime_ns,ctime_ns,status,full_hash FROM files WHERE id=?1",
            )?
            .query_row([id], |r| {
                Ok((
                    r.get(0)?,
                    [r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?],
                    r.get(6)?,
                    r.get(7)?,
                ))
            })?;
        if status != "ok" && status != reindex::ADDED {
            return Ok(());
        }
        let other = had.is_some_and(|h| h != hash);
        // Only another change time, and nothing against its hash: a rename of another name of the
        // file gives that. Its row gets no hash here; the pass lists it again.
        if as_read && !other && row != facts && row[..4] == facts[..4] {
            return reindex::want(conn, &[(parent(&source.path), false)]);
        }
        if !as_read || row != facts || other {
            reindex::not_as_thought(conn, &[(id, dir)])?;
            // Its fingerprint goes too, under each name: the findings worked out with this
            // job's last rows would make it a copy again by it.
            conn.prepare_cached(
                "UPDATE files SET full_hash=NULL,partial_hash=NULL,hashed_at=NULL,
                        status=CASE status WHEN 'ok' THEN ?3 ELSE status END
                  WHERE dev=?1 AND ino=?2 AND status<>'gone'",
            )?
            .execute(params![row[0], row[1], reindex::ADDED])?;
            if other && as_read && row == facts {
                conn.prepare_cached(
                    "UPDATE files SET full_hash=?6,partial_hash=?7,hashed_at=?8
                      WHERE dev=?1 AND ino=?2 AND size=?3 AND mtime_ns=?4 AND ctime_ns=?5",
                )?
                .execute(params![
                    dev,
                    ino,
                    size,
                    mtime,
                    ctime,
                    hash,
                    quick,
                    crate::db::now()
                ])?;
            }
            return reindex::want_scan(conn);
        }
        conn.prepare_cached(
            "UPDATE files SET full_hash=?6,partial_hash=coalesce(partial_hash,?7),hashed_at=?8
              WHERE dev=?1 AND ino=?2 AND size=?3 AND mtime_ns=?4 AND ctime_ns=?5
                AND full_hash IS NULL AND status IN ('ok','added')",
        )?
        .execute(params![
            dev,
            ino,
            size,
            mtime,
            ctime,
            hash,
            quick,
            crate::db::now()
        ])?;
        Ok(())
    }

    /// The one History line of a copy job, however it ended, written once: a line already
    /// written for this job (a stop of the program between the line and the end of the row)
    /// is used again. Gives its number and the words for the job's row.
    pub(super) fn copy_history(
        &self,
        conn: &Connection,
        job: &FileJob,
        ended: super::State,
        why: &str,
    ) -> Result<(i64, String)> {
        if let Some(row) = conn
            .query_row(
                "SELECT seq,text FROM history WHERE kind=?1 AND json_extract(detail,'$.job')=?2
                  AND json_extract(detail,'$.action')='copy' AND at>=?3 ORDER BY seq LIMIT 1",
                params![super::kinds::COPIED_TO, job.id, job.created],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
        {
            return Ok(row);
        }
        let plan: Plan = serde_json::from_value(job.body.clone())?;
        let r = Replay::of(&self.files_journal().lines(job.id));
        let who = &job.who.name_now(conn);
        let to = plan.to.as_ref().map(|t| t.path_bytes()).unwrap_or_default();
        let made = r.made.len() as i64;
        let bytes: i64 = r.made.iter().map(|m| m.size).sum();
        let from_words = match plan.things.as_slice() {
            [one] => said(&one.path_bytes()),
            many => {
                let up = many.first().map(|t| t.path_bytes()).unwrap_or_default();
                format!(
                    "{} in {}",
                    count(many.len() as i64, "thing", "things"),
                    said(parent(&up))
                )
            }
        };
        let what = if made > 0 {
            format!("{} ({})", count(made, "file", "files"), size_words(bytes))
        } else {
            "no file".to_string()
        };
        let on = |place: &str| match crate::places::Place::parse(place) {
            Some(crate::places::Place::Drive(key)) => format!(" on {}", self.drive_name(&key)),
            _ => String::new(),
        };
        // Copied, but not for sure on the disk: "no file" would say more than is known.
        let did = if made == 0 && !r.unsaved.is_empty() {
            "started a copy".to_string()
        } else {
            format!("copied {what}")
        };
        let mut text = format!(
            "{who} {did} from {from_words}{} to {}{}.",
            on(&job.place_from),
            said(&to),
            on(&job.place_to)
        );
        let total = r.counted.as_ref().map_or(0, |c| c.files);
        let there = r.there.len() as i64;
        let left = (r.left.len() + r.counted.as_ref().map_or(0, |c| c.left.len())) as i64;
        if there > 0 {
            text.push_str(&format!(
                " {} {} there already.",
                count(there, "file", "files"),
                if there == 1 { "was" } else { "were" }
            ));
        }
        if left > 0 {
            text.push_str(&format!(
                " {} {} left out.",
                count(left, "thing", "things"),
                if left == 1 { "was" } else { "were" }
            ));
        }
        text.push_str(&r.unsaved_words(&self.disk_name(&job.place_to)));
        let handled = made + there + r.left.len() as i64;
        match ended {
            super::State::Done => {}
            super::State::Stopped if why == super::copy_sides::FULL => text.push_str(&format!(
                " The drive filled up after {handled} of {total} files, so it stopped{}.",
                if made > 0 {
                    "; what was copied stays and can be undone"
                } else {
                    ""
                }
            )),
            // Read or write errors of a drive still there (planning, T8 part 4, B).
            // So does a job kept for a drive known by its number alone (drive safety update).
            super::State::Stopped
                if [
                    super::drive_job::IO_WORDS,
                    super::drive_job::NUMBER_ALONE,
                    crate::drives::NOT_SURE,
                ]
                .contains(&why) =>
            {
                text.push_str(&format!(
                    " It stopped after {handled} of {total} files. {why}"
                ))
            }
            super::State::Stopped => text.push_str(&format!(
                " It was stopped after {handled} of {total} files{}.",
                if made > 0 {
                    "; what was copied stays and can be undone"
                } else {
                    ""
                }
            )),
            _ => text.push_str(&format!(
                " Then it stopped: {}.{}",
                why.trim_end_matches('.'),
                if made > 0 {
                    " What was copied stays and can be undone."
                } else {
                    ""
                }
            )),
        }
        let from: Vec<Vec<u8>> = plan.things.iter().map(|t| t.path_bytes()).collect();
        let mut detail = super::kinds::Detail {
            action: super::Action::Copy,
            job: Some(job.id),
            place: &job.place_to,
            from: &from,
            to: Some(to.as_slice()),
            files: made,
            bytes,
        }
        .json();
        let items = r.top_made();
        if items.len() > super::refs::MOST_THINGS {
            detail["items"] = json!([]);
            detail["tooMany"] = json!(true);
        } else {
            detail["items"] = Value::Array(items);
        }
        detail["there"] = json!(there);
        detail["left"] = json!(left);
        if !r.unsaved.is_empty() {
            detail["unsaved"] = json!(r.unsaved.len());
        }
        if ended != super::State::Done {
            detail["partly"] = json!(true);
        }
        super::ended::say(&mut detail, ended);
        let line = self.history.add(
            Some(conn),
            self.now(),
            who,
            super::kinds::COPIED_TO,
            "",
            &text,
            detail,
        )?;
        crate::safe::failpoint::hit("files_logged");
        Ok((line.seq, text))
    }
}
