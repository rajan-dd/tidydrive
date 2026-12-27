//! What a line of History, or a file job, may still say to the person whose it is (T10). Its words
//! and its facts name folders as they were when it was written; a family member may have lost one
//! since, or the owner may have hidden one. Such a line stays in the list, and says only that.

use super::history::Line;
use crate::access::Seen;
use crate::db;
use crate::safe::Who;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

/// Said instead of the words of a line or a job that names what the person may not see now.
pub const NOT_YOURS_NOW: &str = "What this was about is outside your folders now.";

/// What one person may still read of the lines of History: made once for a page.
pub struct Told<'a> {
    conn: &'a Connection,
    seen: &'a Seen,
    /// The person's folders, and the shared ones, from each line of History that set them.
    own: Vec<(i64, Vec<String>)>,
    shared: Vec<(i64, Vec<String>)>,
}

impl<'a> Told<'a> {
    pub fn new(conn: &'a Connection, seen: &'a Seen) -> Result<Told<'a>> {
        let mut told = Told {
            conn,
            seen,
            own: Vec::new(),
            shared: Vec::new(),
        };
        let Who::Family { id, .. } = &seen.who else {
            return Ok(told);
        };
        let rows: Vec<(i64, String)> = conn
            .prepare("SELECT seq,detail FROM history WHERE kind='people' ORDER BY seq")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (seq, detail) in rows {
            let detail: Value = serde_json::from_str(&detail).unwrap_or_default();
            if let Some(shared) = texts(&detail["shared"]) {
                told.shared.push((seq, shared));
            }
            if detail["id"].as_i64() == Some(*id)
                && let Some(folders) = texts(&detail["folders"])
            {
                told.own.push((seq, folders));
            }
        }
        Ok(told)
    }

    /// Whether the person may read this line of theirs as it was written.
    pub fn may_read(&self, line: &Line) -> Result<bool> {
        if self.seen.who.is_owner() {
            return Ok(true);
        }
        // What the person saw when the line was written; unknown counts as lost.
        let own = then(&self.own, line.seq);
        let had: Vec<&String> = own
            .into_iter()
            .chain(then(&self.shared, line.seq))
            .flatten()
            .collect();
        let lost: Vec<Vec<String>> = had
            .iter()
            .filter(|f| !self.seen.inside(f.as_bytes()))
            .map(|f| db::prefix_keys(f))
            .collect();
        // The hidden folders that lie in what they had, or around it.
        let hidden: Vec<&Vec<String>> = (self.seen.hidden.iter())
            .filter(|h| {
                (had.iter()).any(|f| db::touches_prefix(f.as_bytes(), std::slice::from_ref(*h)))
            })
            .collect();
        if own.is_some() && lost.is_empty() && hidden.is_empty() {
            return Ok(true);
        }
        let words = format!(
            "/{}/",
            db::prefix_keys(&line.text.replace(" > ", "/")).join("/")
        );
        if lost
            .iter()
            .chain(hidden)
            .any(|p| !p.is_empty() && words.contains(&p.join("/")))
        {
            return Ok(false);
        }
        let paths = self.paths(line)?;
        // A line whose folders are not written down says nothing once a folder was lost, unless
        // its words name no folder at all.
        let known = !paths.is_empty()
            || own.is_some() && lost.is_empty()
            || !line.text.contains('/') && !line.text.contains(" > ");
        Ok(known && paths.iter().all(|p| self.seen.sees(p)))
    }

    /// Every path of the Archive a line is about: from its facts, its Safe Bin batch, and the
    /// copy or merge it names.
    fn paths(&self, line: &Line) -> Result<Vec<Vec<u8>>> {
        let detail = &line.detail;
        let action = detail.get("action").is_some();
        let mut out = Vec::new();
        // A file action writes its paths in hex, the older kinds as text.
        let place = detail["place"].as_str().unwrap_or("archive");
        if place == "archive" {
            gather(detail, action, &mut out);
        }
        if !line.batch.is_empty() {
            let rows: Vec<[Option<Vec<u8>>; 3]> = self
                .conn
                .prepare_cached("SELECT path,keeper,put_back_to FROM bin_items WHERE batch=?1")?
                .query_map([&line.batch], |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?]))?
                .collect::<Result<_, _>>()?;
            out.extend(rows.into_iter().flatten().flatten());
        }
        if !action && let Some(job) = detail["job"].as_i64() {
            let plan: Option<String> = self
                .conn
                .prepare_cached("SELECT plan FROM copy_jobs WHERE id=?1")?
                .query_row(params![job], |r| r.get(0))
                .optional()?;
            let plan: Value = plan
                .and_then(|p| serde_json::from_str(&p).ok())
                .unwrap_or_default();
            for key in ["source", "target", "dest"] {
                out.extend(plan[key].as_str().and_then(|h| hex::decode(h).ok()));
            }
        }
        Ok(out)
    }
}

/// The folders as they were set last before line `seq`.
fn then(set: &[(i64, Vec<String>)], seq: i64) -> Option<&Vec<String>> {
    set.iter().rev().find(|(s, _)| *s < seq).map(|(_, f)| f)
}

/// The texts of a list, None when it is not one.
fn texts(list: &Value) -> Option<Vec<String>> {
    Some(
        list.as_array()?
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.trim_matches('/').to_string()))
            .collect(),
    )
}

/// The paths of a line's facts, under the keys every kind of line writes them.
fn gather(facts: &Value, in_hex: bool, out: &mut Vec<Vec<u8>>) {
    // (`from` of the older kinds is no path in their words: a restore point's name, or hex.)
    let keys = ["to", "path", "now_at", "twin", "from"];
    for key in &keys[..if in_hex { 5 } else { 4 }] {
        let one = &facts[*key];
        let all = one
            .as_array()
            .map_or(std::slice::from_ref(one), Vec::as_slice);
        for text in all.iter().filter_map(Value::as_str) {
            out.push(match hex::decode(text) {
                Ok(p) if in_hex => p,
                _ => text.as_bytes().to_vec(),
            });
        }
    }
    for item in facts["items"].as_array().into_iter().flatten() {
        gather(item, in_hex, out);
    }
}
