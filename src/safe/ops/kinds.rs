//! The History kinds of the file actions (04 I, 03 section 9). Ruling M17: never an existing
//! kind with a new meaning, as old lines keep theirs and old binaries must still read the
//! chain. So `copied` and `copy` stay the Main folder copy's, `renamed` a merge's rename, and the
//! file actions get their own words. Delete stays `moved`: it is a Safe Bin move, and the "first
//! three moves" count of the typed MOVE rule counts it.

use super::Action;
use crate::safe::Engine;
use crate::safe::history::Line;
use anyhow::Result;
use rusqlite::Connection;
use serde_json::{Value, json};

/// A new folder or a new file.
pub const MADE: &str = "made";
/// A rename (a merge's rename line is `renamed`).
pub const RENAMED_TO: &str = "renamed_to";
/// A move, inside one place or between places.
pub const MOVED_TO: &str = "moved_to";
/// A copy (the Main folder copy writes `copy` and, in older lines, `copied`).
pub const COPIED_TO: &str = "copied_to";
pub const UPLOADED: &str = "uploaded";
/// An Undo of one of these; it is not undone again.
pub const UNDONE: &str = "undone";
/// Delete: a Safe Bin move, as every clean-up.
pub const MOVED: &str = "moved";

/// Every kind this program wrote before the file actions. None of the file actions' own kinds
/// may be one of them.
pub const EARLIER: [&str; 20] = [
    "moved",
    "put_back",
    "purged",
    "held",
    "refused",
    "snapshot",
    "restore_point",
    "copied_back",
    "recovered",
    "records",
    "announced",
    "skipped",
    "copy",
    "copied",
    "merged",
    "merge_undone",
    "renamed",
    "drive",
    "label",
    "people",
];

impl Action {
    /// The History kind of a finished action.
    pub fn history_kind(self) -> &'static str {
        match self {
            Action::NewFolder | Action::NewFile => MADE,
            Action::Rename | Action::RenameMany => RENAMED_TO,
            Action::Move => MOVED_TO,
            Action::Copy => COPIED_TO,
            Action::Upload => UPLOADED,
            Action::Delete => MOVED,
        }
    }
}

/// The `detail` of an action's History line (03 section 9): `{action, job?, place, from, to,
/// files, bytes}`, paths in hex. `action` is what tells a file action's line from any other:
/// only a line with it may offer Undo.
pub struct Detail<'a> {
    pub action: Action,
    pub job: Option<i64>,
    pub place: &'a str,
    pub from: &'a [Vec<u8>],
    pub to: Option<&'a [u8]>,
    pub files: i64,
    pub bytes: i64,
}

impl Detail<'_> {
    pub fn json(&self) -> Value {
        let mut out = json!({
            "action": self.action, "place": self.place,
            "from": self.from.iter().map(hex::encode).collect::<Vec<_>>(),
            "files": self.files, "bytes": self.bytes,
        });
        if let Some(job) = self.job {
            out["job"] = json!(job);
        }
        if let Some(to) = self.to {
            out["to"] = json!(hex::encode(to));
        }
        out
    }
}

/// Whether a History line is a file action's that Undo may be offered on: one of the kinds
/// above (not Delete, which keeps Put back, and not an Undo), written with its `action`. An
/// old `copied`, `copy` or `renamed` line never offers it (UI handover check #3).
pub fn offers_undo(line: &Line) -> bool {
    // A move between a drive and the Archive (T8): its own kind, with the move's action.
    if line.kind == super::move_across::MOVED_ACROSS {
        return line.detail.get("action").and_then(Value::as_str) == Some("move");
    }
    matches!(
        line.kind.as_str(),
        MADE | RENAMED_TO | MOVED_TO | COPIED_TO | UPLOADED
    ) && line
        .detail
        .get("action")
        .and_then(Value::as_str)
        .and_then(Action::parse)
        .is_some_and(|a| a.history_kind() == line.kind)
}

impl Engine {
    /// Writes the History line of a finished file action other than Delete: a whole plain
    /// sentence and its detail. A History that cannot be written stops the step that wanted it.
    pub fn log_action(
        &self,
        conn: &Connection,
        who_name: &str,
        detail: &Detail,
        text: &str,
    ) -> Result<Line> {
        if detail.action == Action::Delete {
            // A move to the Safe Bin writes its own `moved` line with its batch (run.rs).
            anyhow::bail!("a move to the Safe Bin is written by the Safe Bin run");
        }
        self.history.add(
            Some(conn),
            self.now(),
            who_name,
            detail.action.history_kind(),
            "",
            text,
            detail.json(),
        )
    }
}
