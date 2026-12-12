//! Recovery of file jobs at start (03 section 7, ruling M2), after `Engine::recover` and before
//! the worker takes the unfinished jobs again: a part-file a job was making when the program
//! stopped is taken away, but only while its name, device and inode all match the journal's
//! `making` line; nothing is ever removed at a final name. A job that was asked to stop is
//! stopped. What a step wrote of its own goes on from the journal at its step.

use super::job::STOPPED;
use super::{BUSY, State};
use crate::places::Place;
use crate::safe::Engine;
use crate::safe::transfer::Part;
use anyhow::Result;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

/// The journal line written before a part-file gets anything: where it is and which file it is.
pub fn making(place: &Place, dir: &[u8], part: &Part) -> Value {
    json!({"making": {
        "place": place.word(), "dir": hex::encode(dir), "part": hex::encode(&part.name),
        "dev": part.dev, "ino": part.ino,
    }})
}

/// The journal line written once the part-file has its final name (or was taken away).
pub fn made(part: &Part) -> Value {
    json!({"made": {"part": hex::encode(&part.name)}})
}

/// A part-file named in a `making` line with no `made` or `dropped` line after it.
struct Open {
    place: String,
    dir: Vec<u8>,
    part: Part,
}

fn open_parts(lines: &[Value]) -> Vec<Open> {
    let mut out: Vec<Open> = Vec::new();
    for line in lines {
        if let Some(m) = line.get("making") {
            let text = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or_default();
            let (Ok(dir), Ok(name)) = (hex::decode(text("dir")), hex::decode(text("part"))) else {
                continue;
            };
            let (Some(dev), Some(ino)) = (
                m.get("dev").and_then(Value::as_i64),
                m.get("ino").and_then(Value::as_i64),
            ) else {
                continue;
            };
            out.push(Open {
                place: text("place").to_string(),
                dir,
                part: Part { name, dev, ino },
            });
        }
        for closed in ["made", "dropped"] {
            if let Some(part) = line
                .get(closed)
                .and_then(|c| c.get("part"))
                .and_then(Value::as_str)
            {
                out.retain(|o| hex::encode(&o.part.name) != part);
            }
        }
    }
    out
}

impl Engine {
    /// Cleans up after file jobs that were busy when the program stopped. Returns notes for the
    /// log. A part-file on a place that cannot be opened now (a drive away) stays named in the
    /// journal for the next start.
    pub fn recover_files(&self, conn: &Connection) -> Result<Vec<String>> {
        let mut notes = self.recover_instant(conn)?;
        let busy: Vec<(i64, String)> = conn
            .prepare(&format!(
                "SELECT id,state FROM file_jobs WHERE state IN {BUSY} ORDER BY id"
            ))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let journal = self.files_journal();
        for (id, state) in busy {
            for open in open_parts(&journal.lines(id)) {
                let place = Place::parse(&open.place);
                if place != Some(Place::Archive) {
                    notes.push(format!(
                        "file job {id}: a part-file on {} waits until it can be opened",
                        open.place
                    ));
                    continue;
                }
                let names: Vec<Vec<u8>> = if open.dir.is_empty() {
                    Vec::new()
                } else {
                    open.dir.split(|b| *b == b'/').map(<[u8]>::to_vec).collect()
                };
                let dir = match self.root().and_then(|r| {
                    r.open_names(&names)
                        .map_err(|e| anyhow::anyhow!("cannot open the folder: {e}"))
                }) {
                    Ok(dir) => dir,
                    Err(e) => {
                        notes.push(format!("file job {id}: {e}"));
                        continue;
                    }
                };
                match open.part.remove(&dir) {
                    Ok(gone) => {
                        journal.add(
                            id,
                            json!({"dropped": {"part": hex::encode(&open.part.name), "removed": gone}}),
                            self.now(),
                        )?;
                        notes.push(format!(
                            "file job {id}: {} part-file {}",
                            if gone {
                                "took away its"
                            } else {
                                "left another file at its"
                            },
                            String::from_utf8_lossy(&open.part.name)
                        ));
                    }
                    Err(e) => notes.push(format!("file job {id}: part-file not taken away: {e}")),
                }
            }
            if state == State::Stopping.word() {
                conn.execute(
                    "UPDATE file_jobs SET state='stopped', finished=?2, message=?3
                      WHERE id=?1 AND state='stopping'",
                    params![id, self.now(), STOPPED],
                )?;
            }
        }
        Ok(notes)
    }

    /// An instant action (or an Undo) cut by a stop of the program part-way: what its journal
    /// says was done, and a step it was in that the disk shows was made (the very thing, by
    /// device and inode, at its new place), becomes its History line, so it can be undone;
    /// nothing done goes unrecorded (safety review 3a MUST 2). A step that cannot be shown to
    /// have happened is left out. Then the job ends.
    pub fn recover_instant(&self, conn: &Connection) -> Result<Vec<String>> {
        let rows: Vec<(i64, String, String)> = conn
            .prepare("SELECT id,who,body FROM file_jobs WHERE state='running' ORDER BY id")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let mut notes = Vec::new();
        let mut history: Option<Vec<crate::safe::history::Line>> = None;
        for (id, who, body) in rows {
            let Ok(plan) = serde_json::from_str::<super::plan::Plan>(&body) else {
                continue;
            };
            if !plan.instant {
                continue;
            }
            let who_name = serde_json::from_str::<crate::safe::copy::WhoSaved>(&who)
                .map(|w| w.name)
                .unwrap_or_else(|_| self.owner().to_string());
            let lines = self.files_journal().lines(id);
            // Its History line was written (it names this row), or the journal says it ended:
            // only the row's end was cut. Never a second line for one action. The History
            // file is the record (the index copy of a line can be missing), read once.
            if history.is_none() {
                history = Some(self.history.read_all()?.0);
            }
            let written = history.iter().flatten().find(|l| {
                l.detail
                    .get(super::instant::ACTION_ID)
                    .and_then(Value::as_i64)
                    == Some(id)
            });
            if written.is_some() || lines.iter().any(|l| l.get("ended").is_some()) {
                // A line of part of the action ends the row failed, with its words (safety
                // NIT 4).
                let part_way = written.is_some_and(|l| {
                    l.detail.get("partly") == Some(&Value::Bool(true))
                        || l.detail.get("whole") == Some(&Value::Bool(false))
                });
                conn.execute(
                    "UPDATE file_jobs SET state=?4, finished=?2, seq=coalesce(seq,?3),
                       message=CASE WHEN ?4='failed' THEN ?5 ELSE message END
                      WHERE id=?1 AND state='running'",
                    params![
                        id,
                        self.now(),
                        written.map(|l| l.seq),
                        if part_way { "failed" } else { "done" },
                        written.map(|l| l.text.clone()).unwrap_or_default()
                    ],
                )?;
                continue;
            }
            let root = self.root()?;
            let mut done = Vec::new();
            let mut doing: Option<Value> = None;
            for line in &lines {
                if let Some(step) = line.get("doing") {
                    doing = Some(step.clone());
                }
                if let Some(d) = line.get("did").and_then(done_of) {
                    done.push(d);
                    doing = None;
                }
            }
            if let Some(step) = doing
                && let Some(d) = made_meanwhile(&root, &step)
            {
                done.push(d);
            }
            if done.is_empty() {
                conn.execute(
                    "UPDATE file_jobs SET state='failed', finished=?2,
                       message='The program stopped before anything was changed.'
                      WHERE id=?1 AND state='running'",
                    params![id, self.now()],
                )?;
                continue;
            }
            // The records kept by path follow each rename and move that was done, as the run
            // would have done next (design review 3a round 2, R2-1): the index row keeps its id,
            // marks, labels and Safe Bin records name the new place. Safe to repeat for a step
            // whose records had followed already: nothing is kept at the old path any more.
            for d in &done {
                let Some(from) = &d.from else { continue };
                // The thing as it is now (its change time, for the index row), when it is still
                // the very thing; else what the journal says.
                let ctime = look(&root, &d.to)
                    .filter(|st| (st.dev, st.ino) == (d.stat.dev, d.stat.ino))
                    .map(|st| st.ctime_ns);
                if let Err(e) = self.follows(conn, from, &d.to, ctime) {
                    notes.push(format!(
                        "file action {id}: the records of a rename could not follow: {e:#}"
                    ));
                }
            }
            let (text, said) =
                super::lines::part_way(&plan, &who_name, &done, "the program stopped");
            self.end_instant(conn, id, &plan, &who_name, &text, &said, &done, false)?;
            notes.push(format!(
                "file action {id}: {} things done before the stop are in History",
                done.len()
            ));
        }
        Ok(notes)
    }
}

/// A `did` line back into what was done.
fn done_of(v: &Value) -> Option<super::instant::Done> {
    let text = |k: &str| v.get(k).and_then(Value::as_str);
    let num = |k: &str| v.get(k).and_then(Value::as_i64);
    let kind = match text("kind")? {
        "folder" => crate::safe::disk::Kind::Folder,
        _ => crate::safe::disk::Kind::File,
    };
    Some(super::instant::Done {
        from: text("from").and_then(|h| hex::decode(h).ok()),
        to: hex::decode(text("to")?).ok()?,
        stat: crate::safe::disk::Stat {
            kind,
            size: num("size").unwrap_or(0),
            mtime_ns: num("mtime").unwrap_or(0),
            dev: num("dev")?,
            ino: num("ino")?,
            ..Default::default()
        },
    })
}

/// What is at `path` below the top now.
fn look(root: &crate::safe::disk::Folder, path: &[u8]) -> Option<crate::safe::disk::Stat> {
    let (above, name) = crate::safe::verify::split(path);
    root.open_names(&above).ok()?.stat(&name).ok()
}

/// A step the program was in when it stopped, when the disk shows it was made: a rename or a
/// move whose very thing (device, inode) is at its new place, or a new folder or empty file at
/// its name that holds nothing (taken as made by the step; its Undo only puts it in the Safe
/// Bin, and only while it is still empty).
fn made_meanwhile(root: &crate::safe::disk::Folder, step: &Value) -> Option<super::instant::Done> {
    use crate::safe::disk::Kind;
    let to = hex::decode(step.get("to")?.as_str()?).ok()?;
    let (above, name) = crate::safe::verify::split(&to);
    let dir = root.open_names(&above).ok()?;
    let st = dir.stat(&name).ok()?;
    match step.get("dev").and_then(Value::as_i64) {
        Some(dev) => {
            let ino = step.get("ino").and_then(Value::as_i64)?;
            ((st.dev, st.ino) == (dev, ino)).then(|| super::instant::Done {
                from: step
                    .get("from")
                    .and_then(Value::as_str)
                    .and_then(|h| hex::decode(h).ok()),
                to,
                stat: st,
            })
        }
        None => {
            let empty = match st.kind {
                Kind::Folder => dir.open(&name).ok()?.names().ok()?.is_empty(),
                Kind::File => st.size == 0,
                _ => false,
            };
            empty.then_some(super::instant::Done {
                from: None,
                to,
                stat: st,
            })
        }
    }
}
