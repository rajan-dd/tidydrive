//! The wire types of a Plan (04 E "Requests"): what the page sends (`Request`, `RefWire`,
//! `PickWire`), what the engine keeps and answers (`Plan`, `Thing`, the name-taken answers).
//! Moved out of plan.rs unchanged (code review of group 2, SHOULD 7: files past about 800
//! lines; group 3 T7); `plan` re-exports them, so every path to them stays.

use super::Action;
use super::plan::{changed, enough};
use crate::places::{self, Open, Ref};
use crate::safe::Refusal;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// How the page names a thing (03 section 3): a place and an index id, a path in hex, or a
/// Safe Bin item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefWire {
    pub place: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,
}

impl RefWire {
    /// A path in the Archive, by its bytes (one constructor in place of four; code review of
    /// group 2, NIT 9; group 3 T7).
    pub fn archive(path: &[u8]) -> RefWire {
        RefWire {
            place: "archive".into(),
            id: None,
            rel: Some(hex::encode(path)),
            batch: None,
            n: None,
        }
    }

    pub fn parse(&self) -> Result<Ref, Refusal> {
        Ref::from_parts(
            &self.place,
            self.id.as_deref(),
            self.rel.as_deref(),
            self.batch.as_deref(),
            self.n,
        )
    }
}

/// `POST /api/files/plan` (04 E).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub action: Action,
    /// Copy, move, delete, rename (exactly one for rename).
    #[serde(default)]
    pub things: Vec<RefWire>,
    /// Copy, move: the target folder; new folder, new file, upload: the folder to make it in.
    #[serde(default)]
    pub to: Option<RefWire>,
    /// Rename, new folder, new file: the new name, hex of its bytes.
    #[serde(default)]
    pub name: Option<String>,
    /// Delete: the Safe Bin days.
    #[serde(default)]
    pub days: Option<i64>,
    /// A tick selection instead of `things` (10 A): the folder the ticks are in, what is ticked
    /// and what is unticked inside a ticked folder.
    #[serde(default)]
    pub pick: Option<PickWire>,
    /// Copy or move: what happens where a name is taken in the target folder (11 A). Nothing is ever
    /// replaced, whatever is chosen.
    #[serde(default)]
    pub taken: Option<Taken>,
    /// Copy: "Copy the rest" of this stopped (or failed) copy job: a new Plan, made afresh, of
    /// that job's things into its target; the folders that job made are gone inside, and a
    /// file already there with the same content counts as there. `things`, `to` and `pick`
    /// are not sent with it.
    #[serde(default)]
    pub rest_of: Option<i64>,
    /// Set only by the engine itself, for the Undo of this History line: the action is the
    /// reverse one, with every check of an action (safety review 3a MUST 1).
    #[serde(skip)]
    pub undo_of: Option<i64>,
    /// Set only by the engine itself (Undo of a move): the name each thing goes back to.
    #[serde(skip)]
    pub names: Vec<Vec<u8>>,
    /// Rename many only: the new name of each thing, hex of its bytes, in the order of
    /// `things`. Any other action refuses it; the engine's own `names` is never sent.
    #[serde(default, rename = "names")]
    pub new_names: Vec<String>,
    /// Engine only: the folder below `to` each thing goes into (the Undo of a move that kept
    /// the layout puts each thing back into its own folder).
    #[serde(skip)]
    pub layout: Vec<Vec<u8>>,
    /// Upload only (group 3 T5): the browser's files, in the order it sends them.
    #[serde(default)]
    pub files: Vec<UploadWire>,
}

/// One file the browser will send for an upload (group 3 T5): its name, its size, and for a
/// dropped folder the folders it is in below that folder (each name in hex, joined by `/`
/// after decoding; hex of the bytes as the page has them).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadWire {
    pub name: String,
    pub size: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel: Option<String>,
}

/// What a copy does where a name is taken in the target folder (11 A, "file-exists answers").
/// None of the answers ever replaces anything.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Taken {
    #[serde(default)]
    pub file: FileTaken,
    #[serde(default)]
    pub folder: FolderTaken,
}

/// A file whose name is taken: "Keep both, as name (2)" (the default) or "Leave out files
/// whose name is taken". The same content at that name is always already there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileTaken {
    #[default]
    Number,
    Leave,
}

/// A folder whose name is taken: "Arrive as name (2)" (the default) or "Put inside the
/// existing folder", where the files inside follow the file answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderTaken {
    #[default]
    Number,
    Inside,
}

/// A folder a stopped copy made, which "Copy the rest" goes inside (by device and inode).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnFolder {
    /// Hex of its path when that copy made it.
    pub path: String,
    pub dev: i64,
    pub ino: i64,
}

/// Said when "Copy the rest" names a job that has no rest to copy.
pub const NO_REST: &str =
    "Only a copy that was stopped, or stopped on a problem, has a rest to copy.";

/// A name of a copy's chosen things that is taken in the target folder, as the Plan found it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clash {
    /// The name, as a person reads it.
    pub name: String,
    pub folder: bool,
    /// The name it arrives under; None when it is left out or goes inside.
    #[serde(rename = "as")]
    pub arrives_as: Option<String>,
    /// A folder whose things go inside the folder that is there.
    #[serde(default)]
    pub inside: bool,
}

/// Said when a copy names something outside the Archive (drives and Safe Bins come later).
pub const COPY_ARCHIVE_ONLY: &str = "Copy works in the Archive, from the Archive to a drive and inside a drive; never out of a Safe Bin. Nothing was changed.";
/// 03 section 4 rule 10, for a copy.
pub const COPY_INTO_ITSELF: &str =
    "A folder cannot be copied into itself or into a folder inside it.";

/// A tick selection as the page sends it (10 A).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PickWire {
    pub base: RefWire,
    #[serde(default)]
    pub include: Vec<RefWire>,
    #[serde(default)]
    pub exclude: Vec<RefWire>,
}

/// Said when unticked things inside a ticked folder would have to stay behind in a move.
pub const PICK_PART: &str =
    "Tick whole folders, all in one folder, and try again. Nothing was changed.";
/// Said when ticked things are in more than one folder and would need new folders made.
pub const PICK_SPREAD: &str =
    "Tick whole folders, all in one folder, and try again. Nothing was changed.";

/// One thing of a Plan, as it was found when the Plan was made, so the run can tell it is the
/// same thing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thing {
    /// How the page named it.
    pub r: RefWire,
    /// The place's word ("archive", "drive:<key>", "bin").
    pub place: String,
    /// Hex of the path below the place's top (for a Safe Bin item, below the item).
    pub path: String,
    /// The path as a person reads it.
    pub shown: String,
    pub folder: bool,
    pub dev: i64,
    pub ino: i64,
    /// A file's size and modified time when the Plan was made.
    pub size: Option<i64>,
    pub mtime_ns: Option<i64>,
    /// What a folder on a drive held, in a Plan that takes the folder itself (ruling CQ 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<super::held_drive::HeldOnDrive>,
}

impl Thing {
    pub(super) fn of(r: &RefWire, open: &Open) -> Result<Thing> {
        let (folder, facts) = match &open.thing {
            places::Thing::Folder(f) => (true, f.facts().map_err(|_| changed())?),
            places::Thing::File(v) => (false, v.facts),
        };
        Ok(Thing {
            r: r.clone(),
            place: open.place.word(),
            path: hex::encode(open.names.join(&b'/')),
            shown: open.shown.clone(),
            folder,
            dev: facts.dev,
            ino: facts.ino,
            size: (!folder).then_some(facts.size),
            mtime_ns: (!folder).then_some(facts.mtime_ns),
            held: None,
        })
    }

    pub fn path_bytes(&self) -> Vec<u8> {
        hex::decode(&self.path).unwrap_or_default()
    }

    /// Still the very thing the Plan was made for: the same file or folder, and a file not
    /// changed since.
    pub(super) fn same_as(&self, now: &Thing) -> bool {
        self.place == now.place
            && self.path == now.path
            && self.folder == now.folder
            && (self.dev, self.ino) == (now.dev, now.ino)
            && (self.size, self.mtime_ns) == (now.size, now.mtime_ns)
    }
}

/// What the engine will do: the body of a `file_jobs` row. The page shows it and presses its
/// button; the run checks it all again.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plan {
    /// The person who asked (`Who::key`); only they may run it.
    pub by: String,
    pub action: Action,
    pub things: Vec<Thing>,
    pub to: Option<Thing>,
    /// Hex of the new name.
    pub name: Option<String>,
    pub days: Option<i64>,
    /// Runs in the request, under the engine lock; otherwise a job on the worker.
    pub instant: bool,
    pub needs_dialog: bool,
    /// The person must type `TYPED`.
    pub typed: bool,
    pub button: String,
    pub lines: Vec<String>,
    /// Files and bytes where the Plan knows them; `counting` while folders are still to count.
    pub files: i64,
    pub bytes: i64,
    pub counting: bool,
    /// Why the button is off; empty when it is on.
    pub problem: String,
    pub left_out: Vec<String>,
    /// The Undo of this History line (the run writes an `undone` line).
    #[serde(default)]
    pub undo_of: Option<i64>,
    /// That Undo takes only some of what its line made; the rest can still be undone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undo_part: bool,
    /// A move's name for each thing where it arrives (an Undo: its old name); empty: its own.
    #[serde(default)]
    pub names: Vec<String>,
    /// Ruling S: it takes things out of a hidden folder, or into one.
    #[serde(default)]
    pub leaves_hidden: bool,
    #[serde(default)]
    pub enters_hidden: bool,
    /// A move (not an Undo): the name each thing arrives under, numbered where its own name is
    /// taken there, as the Plan found the folder (hex). The hidden-folder rules are decided on
    /// these, and the run decides again on the name it really takes (security review 3a R2-1).
    #[serde(default)]
    pub arrive_as: Vec<String>,
    /// A copy or a move: the answers chosen for taken names, the names taken at the top of the target,
    /// and the free space of the target's file system when the Plan was made.
    #[serde(default)]
    pub taken: Taken,
    #[serde(default)]
    pub clashes: Vec<Clash>,
    #[serde(default)]
    pub free: Option<i64>,
    /// The free space is a drive's, with its keep-free amount already taken off (UI review
    /// round 1 MUST 2): enough when it holds the bytes.
    #[serde(default)]
    pub free_on_drive: bool,
    /// "Copy the rest": the job it finishes, and the folders that job made.
    #[serde(default)]
    pub rest_of: Option<i64>,
    #[serde(default)]
    pub own: Vec<OwnFolder>,
    /// A move that keeps the layout (T1b-2): for each thing, hex of the folder below the target
    /// it goes into, made as needed ("" for the target itself). Empty: all into the target.
    #[serde(default)]
    pub layout: Vec<String>,
    /// An upload (group 3 T5): the work list the files arrive by, and which work item each of
    /// the browser's files is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload: Option<super::upload::UploadPlan>,
}

impl Plan {
    /// The answer to the page (04 E), with the row's id and when it expires.
    pub fn answer(&self, id: i64, expires: i64) -> Value {
        let mut out = json!({
            "id": id, "action": self.action, "instant": self.instant, "needsDialog": self.needs_dialog,
            "typed": self.typed, "button": self.button, "lines": self.lines, "files": self.files,
            "bytes": self.bytes, "counting": self.counting, "problem": self.problem,
            "leftOut": self.left_out, "expires": expires,
        });
        if self.action == Action::Move {
            out["taken"] = json!(self.taken);
            out["clashes"] = json!(self.clashes);
        }
        if self.action == Action::Copy {
            // Free space only when it was measured (UI review round 1 MUST 2: never "0 bytes").
            if let Some(free) = self.free {
                out["free"] = json!(free);
                out["enough"] = json!(if self.free_on_drive {
                    free >= self.bytes
                } else {
                    enough(free, self.bytes)
                });
            }
            out["taken"] = json!(self.taken);
            out["clashes"] = json!(self.clashes);
        }
        out
    }
}
