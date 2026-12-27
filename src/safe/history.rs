//! History: one plain sentence for every move, put back, purge, hold and refusal. Lines are only
//! ever added. Each carries the hash of the line before it, so a line changed or taken out is
//! found. The file beside the index is the record; the index keeps a copy for the pages, and
//! gets it back from the file when the index is lost.
//!
//! There is no code that changes or removes a line: test.sh checks that no such statement exists.

use crate::safe::Who;
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const FILE: &str = "history.log";
const START: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub seq: i64,
    pub at: i64,
    pub who: String,
    /// moved, put_back, purged, held, refused, snapshot, restore_point, copied_back, recovered, records, announced, skipped
    pub kind: String,
    pub batch: String,
    pub text: String,
    pub detail: Value,
    pub prev: String,
    pub hash: String,
    /// Which programs wrote it: 1 for those that write down what each action changed; older ones
    /// leave it out (and pass over it when they read). Not in the hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<u32>,
}

fn line_hash(l: &Line) -> String {
    let body = serde_json::json!([
        l.seq, l.at, l.who, l.kind, l.batch, l.text, l.detail, l.prev
    ]);
    blake3::hash(body.to_string().as_bytes())
        .to_hex()
        .to_string()
}

pub struct History {
    path: PathBuf,
}

/// What a check of the whole history found.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Check {
    pub lines: i64,
    /// Plain sentences about lines changed, taken out or out of order.
    pub problems: Vec<String>,
}

/// The drives a line is about, by the keys of its places.
pub fn drives_in(detail: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for k in ["place", "fromPlace", "toPlace"] {
        if let Some(key) = detail[k].as_str().and_then(|p| p.strip_prefix("drive:"))
            && !out.iter().any(|o| o == key)
        {
            out.push(key.to_string());
        }
    }
    out
}

/// The field with the mark of each such drive (`drives/mark.rs`): Undo asks whether the drive
/// plugged in then is that very one.
pub const DRIVE_MARKS: &str = "driveMarks";

/// A line of a job has the marks the job was made with, never those of what is plugged in now:
/// the job may just have ended because that is another drive.
fn note_drives(conn: Option<&Connection>, detail: &mut Value) {
    let keys = drives_in(detail);
    if keys.is_empty() {
        return;
    }
    let of_job: Option<Value> = detail["job"].as_i64().map(|job| {
        conn.and_then(|c| {
            c.query_row("SELECT marks FROM file_jobs WHERE id=?1", [job], |r| {
                r.get::<_, Option<String>>(0)
            })
            .ok()
            .flatten()
        })
        .and_then(|m| serde_json::from_str(&m).ok())
        .unwrap_or(Value::Null)
    });
    let marks: serde_json::Map<String, Value> = keys
        .into_iter()
        .filter_map(|key| {
            let mark = match &of_job {
                Some(marks) => marks.get(&key).cloned(),
                None => crate::drives::mark::seen(&key),
            };
            mark.map(|m| (key, m))
        })
        .collect();
    if let Some(o) = detail.as_object_mut()
        && !marks.is_empty()
    {
        o.insert(DRIVE_MARKS.into(), Value::Object(marks));
    }
}

impl History {
    pub fn new(data_dir: &Path) -> History {
        History {
            path: data_dir.join(FILE),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Adds one line to the file and, when it can, to the index. The file is locked while the
    /// line before is read, so two programs never give the same number.
    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &self,
        conn: Option<&Connection>,
        at: i64,
        who: &str,
        kind: &str,
        batch: &str,
        text: &str,
        mut detail: Value,
    ) -> Result<Line> {
        // A test build can play a History that is read and takes no line
        // (TIDYDRIVE_FAILSTEP=history_add:n).
        if super::failpoint::fails("history_add") {
            anyhow::bail!("cannot write to the History file: a test made it fail");
        }
        note_drives(conn, &mut detail);
        let mut file = OpenOptions::new()
            .append(true)
            .read(true)
            .create(true)
            .open(&self.path)
            .context("cannot open the History file")?;
        rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive)?;
        let (last, half) = last_line(&mut file)?;
        // Never a number that was given before: after a line that was cut, an older program
        // began at 1 again, and an Undo finds its line by the number.
        let highest = match conn.and_then(|c| highest_in_index(c).ok()) {
            Some(n) => n,
            None => (self.read_all()?.0.iter().map(|l| l.seq).max()).unwrap_or(0),
        };
        let (seq, prev) = match last {
            Some(l) => (l.seq.max(highest) + 1, l.hash),
            None => (highest + 1, START.to_string()),
        };
        let mut line = Line {
            seq,
            at,
            who: who.into(),
            kind: kind.into(),
            batch: batch.into(),
            text: text.into(),
            detail,
            prev,
            hash: String::new(),
            by: Some(1),
        };
        line.hash = line_hash(&line);
        let mut bytes = Vec::new();
        if half {
            // The end of the line that was cut: glued to it, this one could not be read either.
            bytes.push(b'\n');
        }
        serde_json::to_writer(&mut bytes, &line)?;
        bytes.push(b'\n');
        file.write_all(&bytes)
            .context("cannot write to the History file")?;
        file.sync_data()?;
        if let Some(conn) = conn
            && !super::failpoint::fails("history_index")
        {
            // The index copy is a help for the pages; the file above is the record.
            let _ = insert(conn, &line);
        }
        Ok(line)
    }

    /// The number of the last whole line of the file; 0 when it has none.
    pub fn last_seq(&self) -> Result<i64> {
        let mut file = match std::fs::File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e.into()),
        };
        Ok(last_line(&mut file)?.0.map_or(0, |l| l.seq))
    }

    /// The number of the last line, and whether an older program wrote one after line `seen`.
    pub fn older_after(&self, seen: i64) -> Result<(i64, bool)> {
        let text = match std::fs::read(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((0, false)),
            Err(e) => return Err(e.into()),
        };
        let mut last = 0;
        for raw in text.rsplit(|b| *b == b'\n').filter(|raw| !raw.is_empty()) {
            // A line that cannot be read is told of by the check of the whole History.
            let Ok(line) = serde_json::from_slice::<Line>(raw) else {
                continue;
            };
            last = last.max(line.seq);
            if line.seq <= seen {
                break;
            }
            if line.by.is_none() {
                return Ok((last, true));
            }
        }
        Ok((last, false))
    }

    /// Every line in the file, and what is wrong with the chain.
    pub fn read_all(&self) -> Result<(Vec<Line>, Check)> {
        let mut text = Vec::new();
        match std::fs::File::open(&self.path) {
            Ok(mut f) => {
                f.read_to_end(&mut text)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let mut lines = Vec::new();
        let mut check = Check::default();
        let mut prev = START.to_string();
        let mut want_seq = 1;
        for (i, raw) in text.split(|b| *b == b'\n').enumerate() {
            if raw.is_empty() {
                continue;
            }
            let Ok(line) = serde_json::from_slice::<Line>(raw) else {
                check
                    .problems
                    .push(format!("History line {} cannot be read.", i + 1));
                continue;
            };
            if line.seq != want_seq {
                check.problems.push(format!(
                    "History line {} comes after line {}: something was taken out.",
                    line.seq,
                    want_seq - 1
                ));
            }
            if line.prev != prev {
                check.problems.push(format!(
                    "History line {} does not follow the line before it: a line was changed or taken out.",
                    line.seq
                ));
            }
            if line_hash(&line) != line.hash {
                check.problems.push(format!(
                    "History line {} was changed after it was written.",
                    line.seq
                ));
            }
            prev = line.hash.clone();
            want_seq = line.seq + 1;
            lines.push(line);
        }
        check.lines = lines.len() as i64;
        Ok((lines, check))
    }

    /// Checks the file, compares the index copy with it, and fills the index from the file
    /// when lines are missing there (for example after the index was lost).
    pub fn check_and_restore(&self, conn: Option<&Connection>) -> Result<Check> {
        let (lines, mut check) = self.read_all()?;
        if let Some(conn) = conn {
            let mut stmt = conn.prepare("SELECT seq,hash FROM history ORDER BY seq")?;
            let have: Vec<(i64, String)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            let in_file: std::collections::HashMap<i64, &str> =
                lines.iter().map(|l| (l.seq, l.hash.as_str())).collect();
            for (seq, hash) in &have {
                match in_file.get(seq) {
                    Some(h) if h == hash => {}
                    Some(_) => check.problems.push(format!(
                        "History line {seq} differs between the file and the index."
                    )),
                    None => check.problems.push(format!(
                        "History line {seq} is in the index but not in the file: the file lost it."
                    )),
                }
            }
            let known: std::collections::HashSet<i64> = have.iter().map(|h| h.0).collect();
            for line in &lines {
                if !known.contains(&line.seq) {
                    insert(conn, line)?;
                }
            }
        }
        Ok(check)
    }
}

fn insert(conn: &Connection, l: &Line) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO history(seq,at,who,kind,batch,text,detail,prev,hash)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![
            l.seq,
            l.at,
            l.who,
            l.kind,
            l.batch,
            l.text,
            l.detail.to_string(),
            l.prev,
            l.hash
        ],
    )?;
    Ok(())
}

fn highest_in_index(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT coalesce(max(seq),0) FROM history", [], |r| r.get(0))
}

/// The last line of the file that can be read, looked for from its end, and whether the file
/// ends in the middle of a line (a full disk or a power cut while it was written).
fn last_line(file: &mut std::fs::File) -> Result<(Option<Line>, bool)> {
    let len = file.seek(SeekFrom::End(0))?;
    let mut want = 64 * 1024u64;
    loop {
        let from = len.saturating_sub(want);
        file.seek(SeekFrom::Start(from))?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;
        let half = buf.last().is_some_and(|b| *b != b'\n');
        // What stands before the first line end may be the rest of a longer line.
        let start = match from {
            0 => 0,
            _ => buf.iter().position(|b| *b == b'\n').unwrap_or(buf.len()),
        };
        let mut lines = buf[start..].rsplit(|b| *b == b'\n');
        let last = lines.find_map(|raw| serde_json::from_slice(raw).ok());
        if last.is_some() || from == 0 {
            return Ok((last, half));
        }
        want *= 4;
    }
}

/// One page of History from the index, newest first.
pub fn page(conn: &Connection, before: Option<i64>, limit: i64) -> Result<Vec<Line>> {
    rows(
        conn,
        "SELECT seq,at,who,kind,batch,text,detail,prev,hash FROM history
          WHERE seq < ?1 ORDER BY seq DESC LIMIT ?2",
        params![before.unwrap_or(i64::MAX), limit],
    )
}

fn rows(conn: &Connection, sql: &str, given: impl rusqlite::Params) -> Result<Vec<Line>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map(given, |r| {
        let detail: String = r.get(6)?;
        Ok(Line {
            seq: r.get(0)?,
            at: r.get(1)?,
            who: r.get(2)?,
            kind: r.get(3)?,
            batch: r.get(4)?,
            text: r.get(5)?,
            detail: serde_json::from_str(&detail).unwrap_or(Value::Null),
            prev: r.get(7)?,
            hash: r.get(8)?,
            by: None,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The names a person has had, each with the first and the last second in which lines under it are
/// theirs. Lines are kept by name, so nobody gets the lines of who had their name before, and a
/// person keeps their own under a new name. None for the owner, whose are all.
type Names = Vec<(String, i64, i64)>;

fn names_of(conn: &Connection, who: &Who) -> Result<Option<Names>> {
    let Who::Family { id, name, .. } = who else {
        return Ok(None);
    };
    let created: Option<i64> = conn
        .prepare_cached("SELECT created FROM people WHERE id=?1")?
        .query_row([id], |r| r.get(0))
        .optional()?;
    let Some(created) = created else {
        return Ok(Some(Vec::new()));
    };
    let mut names = former_names(conn, *id)?;
    let since = names.last().map_or(created, |(_, _, last)| last + 1);
    names.push((name.clone(), since, i64::MAX));
    Ok(Some(names))
}

fn names_key(id: i64) -> String {
    format!("person_names_{id}")
}

fn former_names(conn: &Connection, id: i64) -> Result<Names> {
    let kept = crate::db::setting(conn, &names_key(id))?;
    kept.map_or(Ok(Vec::new()), |s| Ok(serde_json::from_str(&s)?))
}

/// Person `id` gets the name `new` now: the one they had until this second is kept, for their
/// older lines. Asked before the row changes; nothing when the name stays.
pub fn named_now(conn: &Connection, id: i64, new: &str) -> Result<()> {
    let had: Option<(String, i64)> = conn
        .query_row("SELECT name,created FROM people WHERE id=?1", [id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let Some((had, created)) = had.filter(|(had, _)| had != new) else {
        return Ok(());
    };
    let mut names = former_names(conn, id)?;
    let since = names.last().map_or(created, |(_, _, last)| last + 1);
    names.push((had, since, crate::db::now()));
    crate::db::set_setting(conn, &names_key(id), &serde_json::to_string(&names)?)
}

/// Whether a line is this person's to see and undo: the owner's are all, anyone else's the ones
/// they wrote.
pub fn is_theirs(conn: &Connection, who: &Who, line: &Line) -> Result<bool> {
    Ok(names_of(conn, who)?.is_none_or(|names| {
        (names.iter()).any(|(n, from, to)| line.who == *n && (*from..=*to).contains(&line.at))
    }))
}

/// `page` of the lines that are this person's (`is_theirs`), however many of others lie between.
pub fn page_of(conn: &Connection, who: &Who, before: Option<i64>, limit: i64) -> Result<Vec<Line>> {
    match names_of(conn, who)? {
        None => page(conn, before, limit),
        Some(names) => rows(
            conn,
            "SELECT seq,at,who,kind,batch,text,detail,prev,hash FROM history
              WHERE seq < ?1 AND EXISTS(SELECT 1 FROM json_each(?3)
                     WHERE who=value->>0 AND at BETWEEN value->>1 AND value->>2)
              ORDER BY seq DESC LIMIT ?2",
            params![
                before.unwrap_or(i64::MAX),
                limit,
                serde_json::to_string(&names)?
            ],
        ),
    }
}

pub fn one(conn: &Connection, seq: i64) -> Result<Option<Line>> {
    Ok(page(conn, Some(seq + 1), 1)?
        .into_iter()
        .find(|l| l.seq == seq))
}
