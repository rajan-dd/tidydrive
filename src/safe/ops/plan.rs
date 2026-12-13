//! The two calls of every action (04 E "Requests"): a Plan the engine makes from what the page
//! asks, kept as a `planned` row, and the run of that Plan, which checks everything again. The
//! page never decides whether an action is instant or a job, nor what its button says.

use super::refs::{CHANGED, Found, resolve_for};
use super::{Action, NewJob, State, load};
use crate::places::{self, Ctx, FsKind, Open, Place, Ref, names_from_hex};
use crate::safe::{Engine, Refusal, count, size_words};
use crate::shield::parent;
use anyhow::Result;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A request body may be at most this big (04 E: 256 KiB, at most `refs::MOST_THINGS` things).
pub const MOST_BODY: usize = 256 * 1024;
/// A move inside one place of at most this many things runs in the request (03 section 4).
pub const INSTANT_MOST: usize = 200;
/// A delete of at most this many files and bytes runs in the request (03 section 6).
pub const INSTANT_FILES: i64 = 200;
pub const INSTANT_BYTES: i64 = 1 << 30;
/// The word a person types when a Plan asks for it.
pub const TYPED: &str = "MOVE";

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
pub const COPY_ARCHIVE_ONLY: &str = "Copy works inside the Archive in this version. Copying from or to a drive, or out of a Safe Bin, comes later.";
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
        })
    }

    pub fn path_bytes(&self) -> Vec<u8> {
        hex::decode(&self.path).unwrap_or_default()
    }

    /// Still the very thing the Plan was made for: the same file or folder, and a file not
    /// changed since.
    fn same_as(&self, now: &Thing) -> bool {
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
    /// "Copy the rest": the job it finishes, and the folders that job made.
    #[serde(default)]
    pub rest_of: Option<i64>,
    #[serde(default)]
    pub own: Vec<OwnFolder>,
    /// A move that keeps the layout (T1b-2): for each thing, hex of the folder below the target
    /// it goes into, made as needed ("" for the target itself). Empty: all into the target.
    #[serde(default)]
    pub layout: Vec<String>,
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
            let free = self.free.unwrap_or(0);
            out["free"] = json!(free);
            out["enough"] = json!(enough(free, self.bytes));
            out["taken"] = json!(self.taken);
            out["clashes"] = json!(self.clashes);
        }
        out
    }
}

/// The name each thing of a move arrives under in the folder (its own, or numbered where the
/// folder holds it already in any capitals), with a line for each numbered one (UI review 3a
/// U3: the real name, not a pattern). None when the folder cannot be read.
fn arrival_names(
    dir: &crate::fsread::Folder,
    things: &[Thing],
    leave: bool,
) -> Option<(Vec<Vec<u8>>, Vec<String>)> {
    let Ok(Some(names)) = dir.names_up_to(places::MOST_NAMES) else {
        return None;
    };
    // One set of the folder's names, added to as names are given (planning AY 3).
    let mut keys: std::collections::HashSet<String> =
        names.iter().map(|(n, _)| crate::db::name_key(n)).collect();
    let mut arrive = Vec::new();
    let mut lines = Vec::new();
    for t in things {
        let path = t.path_bytes();
        let name = path.rsplit(|b| *b == b'/').next().unwrap_or(&[]).to_vec();
        let free = super::instant::first_free_in(&keys, &name, t.folder).ok()?;
        // A file whose name is taken stays where it is, when the person chose so.
        if free != name && leave && !t.folder {
            lines.push(format!(
                "{} is taken there: it stays where it is.",
                super::instant::quoted(&name)
            ));
            arrive.push(name);
            continue;
        }
        if free != name {
            lines.push(format!(
                "{} is taken there: it arrives as {}.",
                super::instant::quoted(&name),
                super::instant::quoted(&free)
            ));
        }
        keys.insert(crate::db::name_key(&free));
        arrive.push(free);
    }
    Some((arrive, lines))
}

/// Whether `free` bytes hold `bytes` with 1 GiB kept free (03 section 4 rule 5).
pub fn enough(free: i64, bytes: i64) -> bool {
    free >= bytes.saturating_add(crate::drives::KEEP_FREE)
}

/// What a run did: an instant action done in the request, or a job now waiting for the worker
/// (the caller hands `Job::Files(id)` to it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ran {
    Done { text: String, seq: Option<i64> },
    Job(i64),
}

fn changed() -> anyhow::Error {
    Refusal::new(CHANGED).into()
}

fn refused(text: &str) -> anyhow::Error {
    Refusal::new(text).into()
}

/// "Photos > 2024"; the top of a place by the place's own name.
pub(super) fn said(t: &Thing) -> String {
    if t.path.is_empty() {
        match Place::parse(&t.place) {
            Some(Place::Archive) => "the Archive".into(),
            _ => "the top of the drive".into(),
        }
    } else {
        t.shown.replace('/', " > ")
    }
}

/// Said for Rename many of things in more than one folder.
pub const MANY_ONE_FOLDER: &str =
    "Rename many works in one folder: choose things of one folder. Nothing was changed.";

/// The last name of a path.
fn last_of(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|b| *b == b'/') {
        Some(cut) => &path[cut + 1..],
        None => path,
    }
}

/// "12 files", "2 folders", "3 things".
fn things_words(things: &[Thing]) -> String {
    let n = things.len() as i64;
    if things.iter().all(|t| !t.folder) {
        count(n, "file", "files")
    } else if things.iter().all(|t| t.folder) {
        count(n, "folder", "folders")
    } else {
        count(n, "thing", "things")
    }
}

/// The one new name of a rename, new folder or new file, checked for the place it goes to.
fn new_name(req: &Request, fs: FsKind) -> Result<Option<String>> {
    // An Undo gives a thing back the name it had: that name was its own, not one typed.
    let typed = req.undo_of.is_none();
    let wants = matches!(
        req.action,
        Action::Rename | Action::NewFolder | Action::NewFile
    );
    match (&req.name, wants) {
        (None, false) => Ok(None),
        (Some(_), false) => Err(refused("This action takes no name.")),
        (None, true) => Err(refused("Give it a name.")),
        (Some(hex), true) => {
            let names = names_from_hex(hex)?;
            let [name] = names.as_slice() else {
                return Err(refused("A name cannot hold a slash."));
            };
            if typed {
                places::check_name(name, fs)?;
            } else if places::ours(name) {
                return Err(refused("That name is kept for TidyDrive itself."));
            }
            Ok(Some(hex::encode(name)))
        }
    }
}

impl Engine {
    /// Makes a Plan for what the person in `cx` asks, keeps it, and gives its id with the Plan.
    /// Every thing is found and checked for the person with the need the action has on it
    /// (`refs::resolve_for`, `Seen::may_change`).
    pub fn plan_files(&self, conn: &Connection, cx: &Ctx, req: &Request) -> Result<(i64, Plan)> {
        let plan = self.make_plan(conn, cx, req)?;
        let id = self.store_plan_row(conn, cx, &plan)?;
        Ok((id, plan))
    }

    /// The Plan of a request, made and checked, not kept (`plan_files` keeps it; Undo asks
    /// whether its reverse action could run, for History's greyed button).
    pub fn make_plan(&self, conn: &Connection, cx: &Ctx, req: &Request) -> Result<Plan> {
        // Rename many's names, as sent, become the engine's list (each one read as one name).
        let many;
        let req = if req.action == Action::RenameMany && !req.new_names.is_empty() {
            let mut names = Vec::new();
            for h in &req.new_names {
                names.push(hex::decode(h).map_err(|_| refused("That name cannot be read."))?);
            }
            many = Request {
                names,
                new_names: Vec::new(),
                ..req.clone()
            };
            &many
        } else if !req.new_names.is_empty() {
            return Err(refused("Only Rename many takes a list of names."));
        } else {
            req
        };
        let rest;
        let (req, own) = match req.rest_of {
            None => (req, Vec::new()),
            Some(id) => {
                let (r, own) = self.rest_request(conn, cx, req, id)?;
                rest = r;
                (&rest, own)
            }
        };
        let picked;
        let (req, layout) = match &req.pick {
            None => (req, req.layout.iter().map(hex::encode).collect()),
            Some(pick) => {
                let (things, layout) = self.things_of_pick(cx, req, pick)?;
                picked = Request {
                    things,
                    pick: None,
                    ..req.clone()
                };
                (&picked, layout)
            }
        };
        let wires: Vec<Ref> = req
            .things
            .iter()
            .map(RefWire::parse)
            .collect::<Result<_, _>>()?;
        let to_ref = req.to.as_ref().map(RefWire::parse).transpose()?;
        let found = resolve_for(cx, req.action, &wires, to_ref.as_ref())?;
        if req.taken.is_some() && !matches!(req.action, Action::Copy | Action::Move) {
            return Err(refused(
                "Only a copy or a move takes an answer for names that are taken.",
            ));
        }
        // A move puts things where they arrive by renaming them, never into a folder of the same
        // name (T1b-2).
        if req.action == Action::Move
            && req
                .taken
                .as_ref()
                .is_some_and(|t| t.folder == FolderTaken::Inside)
        {
            return Err(refused(
                "A moved folder whose name is taken there arrives as name (2) in this version. Nothing was changed.",
            ));
        }
        if req.action == Action::Copy {
            if found
                .things
                .iter()
                .chain(found.to.iter())
                .any(|o| o.place != Place::Archive)
            {
                return Err(refused(COPY_ARCHIVE_ONLY));
            }
            if let Some(to) = &found.to
                && found.things.iter().any(|t| {
                    matches!(t.thing, places::Thing::Folder(_))
                        && crate::paths::within(&to.path, &t.path)
                })
            {
                return Err(refused(COPY_INTO_ITSELF));
            }
        }
        // A move takes the things of one folder (the page's ticks are of one folder; an Undo
        // puts things back into one folder).
        if req.action == Action::Move
            && layout.is_empty()
            && let Some(first) = found.things.first()
            && found
                .things
                .iter()
                .any(|t| t.place != first.place || parent(&t.path) != parent(&first.path))
        {
            return Err(refused(PICK_SPREAD));
        }
        if !req.names.is_empty() && req.names.len() != req.things.len() {
            return Err(refused("Each thing needs one name."));
        }
        // A name typed for the Archive follows the Archive's rules (ruling N2).
        let fs = found
            .to
            .as_ref()
            .or(found.things.first())
            .map_or(FsKind::Unix, |o| match o.place {
                Place::Archive => FsKind::Archive,
                _ => o.fs_kind,
            });
        let name = new_name(req, fs)?;
        // Rename many: things of one folder, each with a new name it may have (file 17 s. 7).
        if req.action == Action::RenameMany {
            if req.names.is_empty() {
                return Err(refused("Give each thing its new name."));
            }
            if let Some(first) = found.things.first()
                && found
                    .things
                    .iter()
                    .any(|t| t.place != first.place || parent(&t.path) != parent(&first.path))
            {
                return Err(refused(MANY_ONE_FOLDER));
            }
            for n in &req.names {
                if n.contains(&b'/') {
                    return Err(refused("A name cannot hold a slash."));
                }
                if req.undo_of.is_none() {
                    places::check_name(n, fs)?;
                } else if places::ours(n) {
                    return Err(refused("That name is kept for TidyDrive itself."));
                }
            }
        }
        let days = match (req.action, req.days) {
            (_, None) => None,
            (Action::Delete, Some(d)) if (1..=3650).contains(&d) => Some(d),
            (Action::Delete, Some(_)) => return Err(refused("Pick between 1 and 3650 days.")),
            _ => return Err(refused("Only a move to the Safe Bin takes days.")),
        };
        let things: Vec<Thing> = req
            .things
            .iter()
            .zip(&found.things)
            .map(|(r, o)| Thing::of(r, o))
            .collect::<Result<_>>()?;
        let to = match (&req.to, &found.to) {
            (Some(r), Some(o)) => Some(Thing::of(r, o)?),
            _ => None,
        };
        let files = things.iter().filter(|t| !t.folder).count() as i64;
        let bytes: i64 = things.iter().filter_map(|t| t.size).sum();
        let counting = things.iter().any(|t| t.folder);
        let one_place = things
            .iter()
            .all(|t| to.as_ref().is_none_or(|to| to.place == t.place));
        if req.action == Action::Move
            && let Some(to) = &to
        {
            for t in things.iter().filter(|t| t.place == to.place) {
                super::instant::same_place_move_allowed(&t.path_bytes(), &to.path_bytes())?;
            }
        }
        let instant = match req.action {
            Action::Rename | Action::RenameMany | Action::NewFolder | Action::NewFile => true,
            // A move that leaves out files whose name is taken runs as a job, which does that.
            Action::Move => {
                one_place
                    && layout.is_empty()
                    && things.len() <= INSTANT_MOST
                    && req
                        .taken
                        .as_ref()
                        .is_none_or(|t| t.file == FileTaken::Number)
            }
            Action::Delete => !counting && files <= INSTANT_FILES && bytes <= INSTANT_BYTES,
            Action::Copy | Action::Upload => false,
        };
        let target = to.as_ref().map(said).unwrap_or_default();
        let button = match req.action {
            Action::Copy => format!("Copy {} to {target}", things_words(&things)),
            Action::Move => format!("Move {} to {target}", things_words(&things)),
            Action::Delete => format!("Move {} to the Safe Bin", things_words(&things)),
            Action::Rename => "Rename".into(),
            Action::RenameMany => {
                format!("Rename {}", count(things.len() as i64, "thing", "things"))
            }
            Action::NewFolder => "Make the folder".into(),
            Action::NewFile => "Make the file".into(),
            Action::Upload => format!("Upload to {target}"),
        };
        let mut lines = Vec::new();
        if !counting && bytes > 0 {
            lines.push(format!("{} in all.", size_words(bytes)));
        }
        let mut plan = Plan {
            by: cx.seen.who.key(),
            action: req.action,
            things,
            to,
            name,
            days,
            instant,
            needs_dialog: !matches!(
                req.action,
                Action::Rename | Action::RenameMany | Action::NewFolder | Action::NewFile
            ),
            typed: false,
            button,
            lines,
            files,
            bytes,
            counting,
            problem: String::new(),
            left_out: Vec::new(),
            undo_of: req.undo_of,
            names: req.names.iter().map(hex::encode).collect(),
            leaves_hidden: false,
            enters_hidden: false,
            arrive_as: Vec::new(),
            taken: req.taken.unwrap_or_default(),
            clashes: Vec::new(),
            free: None,
            rest_of: req.rest_of,
            own,
            layout,
        };
        if !plan.layout.is_empty() {
            plan.lines.push(format!(
                "It keeps the layout: folders are made in {} as needed, and what was not ticked stays where it is.",
                plan.to.as_ref().map(said).unwrap_or_default()
            ));
        }
        // A move: where each thing really arrives, before the rules are asked on it.
        let mut numbered = None;
        if plan.action == Action::Move
            && plan.names.is_empty()
            && plan.layout.is_empty()
            && let Some(places::Thing::Folder(dir)) = found.to.as_ref().map(|o| &o.thing)
            && let Some((arrive, lines)) =
                arrival_names(dir, &plan.things, plan.taken.file == FileTaken::Leave)
        {
            plan.arrive_as = arrive.iter().map(hex::encode).collect();
            numbered = Some(lines);
        }
        if plan.action == Action::Copy {
            if plan.layout.is_empty()
                && let Some(places::Thing::Folder(dir)) = found.to.as_ref().map(|o| &o.thing)
                && let Some((arrive, clashes, lines)) = super::copy_plan::copy_arrivals(dir, &plan)
            {
                plan.arrive_as = arrive.iter().map(hex::encode).collect();
                plan.clashes = clashes;
                plan.lines.extend(lines);
            }
            if plan.rest_of.is_some() {
                plan.lines.push(
                    "This copies the rest of the stopped copy: what it made is gone inside, and a file that is there already with the same content stays as it is."
                        .into(),
                );
            }
            self.copy_sizes(conn, cx.root_id, &mut plan)?;
        }
        self.names_free(&plan)?;
        // Rename many: checked whole, against the folder's names now (`many::check`); a ring
        // is said as the Plan's problem, so nothing can be pressed.
        if plan.action == Action::RenameMany
            && let Some(first) = found.things.first()
        {
            let tc = super::refs::open_to_change(self, first)?;
            let there = super::instant::names_in(&tc.parent)?;
            let olds: Vec<Vec<u8>> = plan
                .things
                .iter()
                .map(|t| last_of(&t.path_bytes()).to_vec())
                .collect();
            let news: Vec<Vec<u8>> = req.names.clone();
            if let super::many::Order::Ring(words) = super::many::check(&there, &olds, &news)? {
                plan.problem = words;
            }
        }
        // While the places hidden folders were taken to cannot be read, nothing is renamed or
        // moved: the hidden folders could not follow it (planning AY, code NIT 10 as a MUST).
        if matches!(
            plan.action,
            Action::Rename | Action::RenameMany | Action::Move
        ) {
            crate::db::hidden_taken(conn).map_err(|e| refused(&e.to_string()))?;
        }
        let crossing = self.path_rules(cx, &plan)?;
        plan.leaves_hidden = crossing.leaves_hidden;
        plan.enters_hidden = crossing.enters_hidden;
        if crossing.leaves_hidden {
            plan.lines.push(super::guard::LEAVES_HIDDEN.into());
        }
        if crossing.enters_hidden {
            plan.lines.push(super::guard::ENTERS_HIDDEN.into());
        }
        if crossing.leaves_hidden || crossing.enters_hidden {
            plan.needs_dialog = true;
        }
        if let Some(why) = self.overlap_of(conn, &plan, None)? {
            plan.problem = why;
        }
        // Nothing goes into a folder left alone: said at the Plan (the button off, and History's
        // Undo greyed), not only refused by the run (security R2-2, safety R2-1 of 3a round 2).
        if plan.problem.is_empty()
            && matches!(
                plan.action,
                Action::Move | Action::NewFolder | Action::NewFile | Action::Copy
            )
            && let Some(to) = found.to.as_ref()
            && to.place == Place::Archive
        {
            let shield = crate::shield::Shield::load(conn, &self.config.root)?;
            // Each folder things really arrive in: with a layout, the folders below the target
            // too (planning AS MUST 1).
            let mut folders = vec![to.path.clone()];
            if matches!(plan.action, Action::Move | Action::Copy) {
                folders.extend(
                    super::overlap::arrival_folders(&plan)
                        .into_iter()
                        .filter(|f| *f != to.path),
                );
            }
            // Planning AX 6: with "Inside", a folder of the same name there is gone inside, so
            // it is written into too (the deeper ones are asked at the count step).
            if plan.taken.folder == FolderTaken::Inside
                && let Ok(root) = self.root()
            {
                for t in plan.things.iter().filter(|t| t.folder) {
                    let own = last_of(&t.path_bytes()).to_vec();
                    let p = crate::paths::join(&to.path, &own);
                    if crate::safe::verify::find(&root, &p)
                        .is_ok_and(|f| f.stat.kind == crate::safe::disk::Kind::Folder)
                    {
                        folders.push(p);
                    }
                }
            }
            for f in &folders {
                if let Err(e) = super::instant::writes_into(&shield, f) {
                    plan.problem = match e.downcast::<Refusal>() {
                        Ok(r) => r.text,
                        Err(e) => return Err(e),
                    };
                    break;
                }
            }
        }
        if plan.problem.is_empty()
            && let Some(to) = found.to.as_ref()
            && !to.writable
        {
            plan.problem = format!(
                "{} is mounted read-only, so nothing can be changed.",
                self.config.root.name
            );
        }
        if plan.problem.is_empty()
            && plan.action == Action::Copy
            && let Some(free) = plan.free
            && !enough(free, plan.bytes)
        {
            plan.problem = format!(
                "There is not enough free space there: {} is needed, and 1 GiB is always kept free; {} is free.",
                size_words(plan.bytes),
                size_words(free)
            );
        }
        if let Some(numbered) = numbered {
            if numbered.is_empty() {
                plan.lines.push(if plan.things.len() == 1 {
                    "It keeps its name; nothing is replaced.".to_string()
                } else {
                    "Each keeps its name; nothing is replaced.".to_string()
                });
            } else {
                plan.lines.extend(numbered);
                plan.lines.push("Nothing is replaced.".to_string());
            }
        }
        Ok(plan)
    }

    /// The rules of paths settings name (rulings S and T, `guard`), for every thing of a Plan
    /// where it would arrive. Asked when the Plan is made and again under the lock.
    pub(super) fn path_rules(&self, cx: &Ctx, plan: &Plan) -> Result<super::guard::Crossing> {
        let mut c = super::guard::Crossing::default();
        if !super::guard::applies(plan.action) {
            return Ok(c);
        }
        let rules = super::guard::Rules::load(cx.conn)?;
        for (from, to, place) in super::overlap::arrivals(plan) {
            if place != "archive" {
                continue;
            }
            let x = match &from {
                // A copy takes nothing away: only where its copies arrive is ruled.
                Some(f) if plan.action == Action::Copy => rules.arrive(cx, Some(f), &to)?,
                Some(f) => rules.take(cx, f, &to)?,
                None => rules.arrive(cx, None, &to)?,
            };
            c.leaves_hidden |= x.leaves_hidden;
            c.enters_hidden |= x.enters_hidden;
        }
        Ok(c)
    }

    /// A name a person gives (rename, new folder or file) or an Undo gives back must be free
    /// where it goes, in any capitals (`places::taken_name`); asked at the Plan, so the words
    /// come before anything is pressed, and again at the disk step.
    fn names_free(&self, plan: &Plan) -> Result<()> {
        // Rename many checks its names whole, chains and all (`many::check`).
        if plan.action == Action::RenameMany {
            return Ok(());
        }
        let given = matches!(
            plan.action,
            Action::Rename | Action::NewFolder | Action::NewFile
        ) || !plan.names.is_empty();
        if !given {
            return Ok(());
        }
        let root = self.root()?;
        for (from, to, place) in super::overlap::arrivals(plan) {
            if place != "archive" {
                continue;
            }
            let (above, name) = crate::safe::verify::split(&to);
            let Ok(dir) = root.open_names(&above) else {
                continue;
            };
            let Ok(names) = dir.names() else { continue };
            let own = from
                .as_deref()
                .filter(|f| parent(f) == parent(&to))
                .map(|f| f.rsplit(|b| *b == b'/').next().unwrap_or(&[]).to_vec());
            places::taken_name(&names, &name, own.as_deref())?;
        }
        Ok(())
    }

    /// Keeps a Plan as a `planned` row of `file_jobs`.
    pub(super) fn store_plan_row(&self, conn: &Connection, cx: &Ctx, plan: &Plan) -> Result<i64> {
        let drive = |p: &str| match Place::parse(p) {
            Some(Place::Drive(k)) | Some(Place::DriveBin(k)) => k,
            _ => String::new(),
        };
        let from = plan
            .things
            .first()
            .map(|t| t.place.clone())
            .unwrap_or_default();
        // A delete or a rename changes the place its things are in.
        let to_place = plan
            .to
            .as_ref()
            .map(|t| t.place.clone())
            .unwrap_or_else(|| from.clone());
        let body = serde_json::to_value(plan)?;
        let id = self.store_files_plan(
            conn,
            &cx.seen.who,
            &NewJob {
                action: plan.action,
                body: &body,
                place_from: &from,
                place_to: &to_place,
                drive_from: &drive(&from),
                drive_to: &drive(&to_place),
                files: plan.files,
                bytes: plan.bytes,
            },
        )?;
        Ok(id)
    }

    /// The answer to the page for a Plan kept as `id`, with when it expires.
    pub fn files_plan_answer(&self, conn: &Connection, id: i64, plan: &Plan) -> Result<Value> {
        let expires: i64 =
            conn.query_row("SELECT expires FROM file_jobs WHERE id=?1", [id], |r| {
                r.get(0)
            })?;
        Ok(plan.answer(id, expires))
    }

    /// Runs a Plan the person pressed (04 E "Run re-checks everything"): the same person, not
    /// expired, not used, the button and the typed word, every thing and the target found again
    /// for the person as they are now and still the very things of the Plan, and no busy job
    /// over any of them. An instant action then runs here under the engine lock, taken once
    /// (ruling M1); a job is handed back to wait for the worker.
    pub fn run_files(
        &self,
        conn: &Connection,
        cx: &Ctx,
        id: i64,
        confirm: &str,
        typed: Option<&str>,
    ) -> Result<Ran> {
        let Some(job) = load(conn, id)? else {
            return Err(refused(
                "That is not a Plan TidyDrive made. Make a Plan first.",
            ));
        };
        let plan: Plan = serde_json::from_value(job.body.clone())?;
        if plan.by != cx.seen.who.key() || job.who.key != plan.by {
            return Err(Refusal::not_allowed("That Plan was made by someone else.").into());
        }
        if job.state != State::Planned {
            return Err(refused("That Plan was used already. Make a new one."));
        }
        if job.expires < self.now() {
            return Err(refused(
                "That Plan is more than an hour old. Make a new one, as things may have changed.",
            ));
        }
        if plan.needs_dialog && confirm != plan.button {
            return Err(refused(&format!(
                "This must be confirmed in the Plan, with \"{}\".",
                plan.button
            )));
        }
        if plan.typed && typed != Some(TYPED) {
            return Err(refused(&format!("Type {TYPED} to go on.")));
        }
        if !plan.problem.is_empty() {
            return Err(refused(&plan.problem));
        }
        let found = self.found_again(cx, &plan)?;
        if let Some(why) = self.overlap_of(conn, &plan, Some(id))? {
            return Err(refused(&why));
        }
        if plan.instant {
            // Never waiting behind a long Safe Bin run (design review of the handover #15).
            let Some(_lock) = self.try_lock()? else {
                return Err(refused(&self.busy_words()));
            };
            let _holding = self.holding(if plan.undo_of.is_some() {
                "the Undo"
            } else {
                "the change"
            });
            // The Plan is claimed under the lock, once (safety and security review 3a NIT).
            let claimed = conn.execute(
                "UPDATE file_jobs SET state='running', step='', started=?2
                  WHERE id=?1 AND state='planned'",
                params![id, self.now()],
            )?;
            if claimed == 0 {
                return Err(refused("That Plan was used already. Make a new one."));
            }
            let out = self
                .checked_again(conn, cx, id, &plan)
                .and_then(|()| self.run_instant(conn, cx, id, &plan, found));
            if let Err(e) = &out {
                // Nothing was done (what was done is ended by `run_instant` itself).
                let words = match e.downcast_ref::<Refusal>() {
                    Some(r) => r.text.clone(),
                    None => format!("{e:#}"),
                };
                conn.execute(
                    "UPDATE file_jobs SET state='failed', finished=?2, message=?3
                      WHERE id=?1 AND state='running' AND seq IS NULL",
                    params![id, self.now(), words],
                )?;
            }
            return out;
        }
        let started = conn.execute(
            "UPDATE file_jobs SET state='waiting', step='' WHERE id=?1 AND state='planned'",
            [id],
        )?;
        if started == 0 {
            return Err(refused("That Plan was used already. Make a new one."));
        }
        Ok(Ran::Job(id))
    }

    /// Under the lock, before the first disk step: no busy job over any of it, and the rules
    /// of paths settings name still say what the Plan said.
    pub(super) fn checked_again(
        &self,
        conn: &Connection,
        cx: &Ctx,
        id: i64,
        plan: &Plan,
    ) -> Result<()> {
        if let Some(why) = self.overlap_of(conn, plan, Some(id))? {
            return Err(refused(&why));
        }
        let now = self.path_rules(cx, plan)?;
        if now.leaves_hidden != plan.leaves_hidden || now.enters_hidden != plan.enters_hidden {
            return Err(refused(super::guard::CHANGED_SINCE));
        }
        Ok(())
    }

    /// Every thing and the target of a Plan, found again for the person as they are now, each
    /// the very thing the Plan was made for.
    pub(super) fn found_again(&self, cx: &Ctx, plan: &Plan) -> Result<Found> {
        let things: Vec<Ref> = plan
            .things
            .iter()
            .map(|t| t.r.parse())
            .collect::<Result<_, _>>()?;
        let to = plan.to.as_ref().map(|t| t.r.parse()).transpose()?;
        let found = resolve_for(cx, plan.action, &things, to.as_ref())?;
        for (was, open) in plan.things.iter().zip(&found.things) {
            if !was.same_as(&Thing::of(&was.r, open)?) {
                return Err(refused(
                    "Something in this Plan changed since it was made. Make a new Plan.",
                ));
            }
        }
        if let (Some(was), Some(open)) = (&plan.to, &found.to)
            && !was.same_as(&Thing::of(&was.r, open)?)
        {
            return Err(refused(
                "The folder of this Plan changed since it was made. Make a new Plan.",
            ));
        }
        Ok(found)
    }
}
