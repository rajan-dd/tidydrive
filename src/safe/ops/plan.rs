//! The two calls of every action (04 E "Requests"): a Plan the engine makes from what the page
//! asks, kept as a `planned` row, and the run of that Plan, which checks everything again. The
//! page never decides whether an action is instant or a job, nor what its button says.

use super::refs::{CHANGED, Found, resolve_back};
use super::{Action, NewJob, State, load};
use crate::places::{self, Ctx, FsKind, Open, Place, Ref, names_from_hex};
use crate::safe::{Engine, Refusal, count, size_words};
use crate::shield::parent;
use anyhow::Result;
use rusqlite::{Connection, params};
use serde_json::Value;

/// A request body may be at most this big (04 E: 256 KiB, at most `refs::MOST_THINGS` things).
pub const MOST_BODY: usize = 256 * 1024;
/// The body of `/api/files/plan` may be this big (round 1 of T5: the names and sizes of an
/// upload of `upload::MOST_ENTRIES` files, which 256 KiB cut at about 5,000).
pub const MOST_PLAN_BODY: usize = 16 * 1024 * 1024;
/// A move inside one place of at most this many things runs in the request (03 section 4).
pub const INSTANT_MOST: usize = 200;
/// A delete of at most this many files and bytes runs in the request (03 section 6).
pub const INSTANT_FILES: i64 = 200;
pub const INSTANT_BYTES: i64 = 1 << 30;
const NO_PLAN: &str = "That is not a Plan TidyDrive made. Make a Plan first.";
/// The word a person types when a Plan asks for it.
pub const TYPED: &str = "MOVE";

pub use super::plan_wire::*;

/// The name each thing of a move arrives under in the folder (its own, or numbered where the
/// folder holds it already in any capitals), with a line for each numbered one (UI review 3a
/// U3: the real name, not a pattern). None when the folder cannot be read.
fn arrival_names(
    cx: &Ctx,
    dir: &crate::fsread::Folder,
    to: &[u8],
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
        let may = |n: &[u8]| super::guard::may_land(cx, &path, &crate::paths::join(to, n)).is_ok();
        let free = super::guard::free_name(&keys, &name, t.folder, may).ok()?;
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

/// The formats on which the kernel refuses a rename that changes only the capitals of a name
/// (OPS2-6): it finds the old name at the new one, and TidyDrive never replaces. EMPTY until the
/// test guest has shown it; then put here
/// what it says: `&[places::WinFs::Vfat, places::WinFs::Exfat]`. Until then the run answers "that
/// name is taken", with nothing changed.
const ONE_NAME: &[places::WinFs] = &[];

/// Why `old` cannot become `new` on a drive of kind `fs` when one of the formats `one` keeps both
/// as one name; None when it can. No name for a while in between (as in Rename many).
fn capitals_only(one: &[places::WinFs], fs: FsKind, old: &[u8], new: &[u8]) -> Option<String> {
    let FsKind::Windows(win) = fs else {
        return None;
    };
    (one.contains(&win) && old != new && crate::db::name_key(old) == crate::db::name_key(new))
        .then(|| {
            format!(
                "This drive's format keeps {} and {} as one name, so TidyDrive cannot change only the capitals. Give it another name first, then the one you want. Nothing was changed.",
                super::instant::quoted(old),
                super::instant::quoted(new)
            )
        })
}

/// What a run did: an instant action done in the request, or a job now waiting for the worker
/// (the caller hands `Job::Files(id)` to it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ran {
    Done { text: String, seq: Option<i64> },
    Job(i64),
}

pub(super) fn changed() -> anyhow::Error {
    Refusal::new(CHANGED).into()
}

/// Things of the Archive and of a drive, or of two drives, in one Copy or Move.
const ONE_PLACE: &str =
    "Choose things of the Archive or of one drive, not both. Nothing was changed.";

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

/// Whether a FAT32 drive's size limit, and a Windows drive's name rules, can touch what is
/// chosen (T8 17). A folder's insides are not looked through here, so with one both can.
fn limits_touched(plan: &Plan, fs: FsKind) -> (bool, bool) {
    if plan.things.iter().any(|t| t.folder) {
        return (true, true);
    }
    let size = plan.bytes >= 4 << 30;
    let name = plan.things.iter().any(|t| {
        let path = t.path_bytes();
        let last = path.rsplit(|b| *b == b'/').next().unwrap_or_default();
        places::check_name(last, fs).is_err()
    });
    (size, name)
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

/// S addition 1 for every name this would put into the Archive, asked before any word about names
/// that are taken there: those words tell of what is there.
fn names_allowed(
    seen: &crate::access::Seen,
    req: &Request,
    found: &super::refs::Found,
    name: Option<&str>,
    layout: &[Vec<u8>],
) -> Result<()> {
    if seen.is_owner() {
        return Ok(());
    }
    let archive = |o: &&Open| o.place == Place::Archive;
    let allowed = |folder: &[u8], name: &[u8]| {
        super::guard::name_allowed(seen, &crate::paths::join(folder, name))
    };
    let typed = name.and_then(|h| hex::decode(h).ok());
    match req.action {
        Action::Rename | Action::RenameMany => {
            let names = typed.iter().chain(&req.names);
            for (o, n) in found.things.iter().filter(archive).zip(names) {
                allowed(parent(&o.path), n)?;
            }
        }
        Action::NewFolder | Action::NewFile => {
            if let (Some(to), Some(n)) = (found.to.as_ref().filter(archive), &typed) {
                allowed(&to.path, n)?;
            }
        }
        Action::Move | Action::Copy => {
            let Some(to) = found.to.as_ref().filter(archive) else {
                return Ok(());
            };
            for (i, o) in found.things.iter().enumerate() {
                let below = layout.get(i).map(Vec::as_slice).unwrap_or_default();
                let own = req.names.get(i).map(Vec::as_slice);
                let own = own.unwrap_or_else(|| crate::paths::last_name(&o.path));
                allowed(&crate::paths::join(&to.path, below), own)?;
            }
        }
        Action::Upload | Action::Delete => {}
    }
    Ok(())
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
        // A Windows share named anywhere in the request, ticks too: refused before anything is
        // resolved or read there (safety round 1, SHOULD 3).
        let on_share = |w: &RefWire| w.place.starts_with("share:");
        if req.things.iter().any(on_share)
            || req.to.as_ref().is_some_and(on_share)
            || req.pick.as_ref().is_some_and(|p| {
                on_share(&p.base)
                    || p.include.iter().any(on_share)
                    || p.exclude.iter().any(on_share)
            })
        {
            let from_share = !req.to.as_ref().is_some_and(on_share);
            return Err(refused(if req.action == Action::Copy && from_share {
                "A copy from a Windows share goes through Copy to Archive. Nothing was changed."
            } else {
                crate::shares::NO_CHANGE
            }));
        }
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
        // A Windows share is never changed and is never a file job's place (MUST a; ruling
        // BT.2.1: a copy from a share is Copy to Archive): refused before anything is read
        // there, and before any Plan row is made.
        if to_ref
            .iter()
            .chain(wires.iter())
            .any(|r| matches!(r.place(), Place::Share(_)))
        {
            return Err(refused(
                if req.action == Action::Copy
                    && !to_ref
                        .as_ref()
                        .is_some_and(|t| matches!(t.place(), Place::Share(_)))
                {
                    "A copy from a Windows share goes through Copy to Archive. Nothing was changed."
                } else {
                    crate::shares::NO_CHANGE
                },
            ));
        }
        let below: Vec<Vec<u8>> = (layout.iter())
            .map(|h: &String| hex::decode(h).unwrap_or_default())
            .collect();
        let found = resolve_back(
            cx,
            req.action,
            &wires,
            to_ref.as_ref(),
            req.undo_of.is_some(),
            &below,
        )?;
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
            // The Archive, and drives (T8): from the Archive to a drive and inside one drive
            // by this job; from a drive into the Archive by Copy to Archive (BT.1 4); never
            // between two drives, and never out of or into a Safe Bin.
            let all: Vec<&Place> = found
                .things
                .iter()
                .chain(found.to.iter())
                .map(|o| &o.place)
                .collect();
            if all
                .iter()
                .any(|p| !matches!(p, Place::Archive | Place::Drive(_)))
            {
                return Err(refused(COPY_ARCHIVE_ONLY));
            }
            let first_drive = all.iter().find(|p| matches!(p, Place::Drive(_)));
            if let Some(d) = first_drive
                && all.iter().any(|p| matches!(p, Place::Drive(_)) && p != d)
            {
                return Err(refused(super::copy_sides::TWO_DRIVES));
            }
            if found.to.as_ref().is_some_and(|t| t.place == Place::Archive)
                && found.things.iter().any(|t| t.place != Place::Archive)
            {
                return Err(refused(super::copy_sides::USE_COPY_TO_ARCHIVE));
            }
            if let Some(to) = &found.to
                && found.things.iter().any(|t| {
                    matches!(t.thing, places::Thing::Folder(_))
                        && t.place == to.place
                        && crate::paths::within(&to.path, &t.path)
                })
            {
                return Err(refused(COPY_INTO_ITSELF));
            }
        }
        // The job reads all its things from one place: one of another would be looked for there.
        if matches!(req.action, Action::Copy | Action::Move)
            && let Some(first) = found.things.first()
            && found.things.iter().any(|t| t.place != first.place)
        {
            return Err(refused(ONE_PLACE));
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
        if let Some(first) = found.things.first() {
            let news: Vec<Vec<u8>> = match req.action {
                Action::Rename => name.iter().filter_map(|h| hex::decode(h).ok()).collect(),
                Action::RenameMany => req.names.clone(),
                _ => Vec::new(),
            };
            for (thing, new) in found.things.iter().zip(&news) {
                let old = crate::paths::last_name(&thing.path);
                if let Some(why) = capitals_only(ONE_NAME, first.fs_kind, old, new) {
                    return Err(refused(&why));
                }
            }
        }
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
        names_allowed(cx.seen, req, &found, name.as_deref(), &below)?;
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
            for (i, t) in things.iter().enumerate() {
                if t.place == to.place {
                    let to = to.path_bytes();
                    super::instant::same_place_move_allowed(&t.path_bytes(), &to)?;
                    // With a layout, not into the folder below the target it is in already.
                    if let Some(rel) = layout.get(i).and_then(|h| hex::decode(h).ok())
                        && !rel.is_empty()
                    {
                        let into = crate::paths::join(&to, &rel);
                        super::instant::same_place_move_allowed(&t.path_bytes(), &into)?;
                    }
                }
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
            undo_part: false,
            names: req.names.iter().map(hex::encode).collect(),
            leaves_hidden: false,
            enters_hidden: false,
            arrive_as: Vec::new(),
            taken: req.taken.unwrap_or_default(),
            clashes: Vec::new(),
            free: None,
            free_on_drive: false,
            rest_of: req.rest_of,
            own,
            layout,
            upload: None,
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
            && let Some(to) = found.to.as_ref()
            && let places::Thing::Folder(dir) = &to.thing
            && let Some((arrive, lines)) = arrival_names(
                cx,
                dir,
                &to.path,
                &plan.things,
                plan.taken.file == FileTaken::Leave,
            )
        {
            plan.arrive_as = arrive.iter().map(hex::encode).collect();
            numbered = Some(lines);
        }
        if plan.action == Action::Copy {
            if plan.layout.is_empty()
                && let Some(places::Thing::Folder(dir)) = found.to.as_ref().map(|o| &o.thing)
                && let Some((arrive, clashes, lines)) =
                    super::copy_plan::copy_arrivals(cx, dir, &plan)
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
            if let Some(to) = found.to.as_ref()
                && to.place != Place::Archive
            {
                let (size, name) = limits_touched(&plan, to.fs_kind);
                if size && to.fs_kind == FsKind::Windows(places::WinFs::Vfat) {
                    plan.lines.push(super::copy_sides::FAT_LINE.into());
                }
                if name && to.fs_kind.windows() {
                    plan.lines.push(
                        "A name this drive's format cannot hold is left out and listed.".into(),
                    );
                }
            }
        }
        // A move between a drive and the Archive (brief 18 j; BT.1 11): a copy, then the
        // originals to their own place's Safe Bin; the Plan says where the space goes.
        if plan.action == Action::Move
            && let Some(to) = found.to.as_ref()
            && let Some(first) = found.things.first()
            && first.place != to.place
        {
            if matches!(first.place, Place::Drive(_)) && matches!(to.place, Place::Drive(_)) {
                return Err(refused(super::move_across::TWO_DRIVES));
            }
            let mut sized = plan.bytes;
            for open in &found.things {
                if let places::Thing::Folder(dir) = &open.thing {
                    if open.place == Place::Archive {
                        continue;
                    }
                    let mut seen = 0usize;
                    let (_, b, _) = super::drive_delete::count_below(dir, open.dev, &mut seen);
                    sized += b;
                }
            }
            let before = plan.bytes;
            let lines_before = plan.lines.len();
            self.copy_sizes(conn, cx.root_id, &mut plan)?;
            sized += plan.bytes - before;
            plan.bytes = sized;
            // A drive's folders are not in the scan: the size is the one just counted, said in
            // the line below, not "as the last scan found".
            if first.place != Place::Archive {
                plan.lines.truncate(lines_before);
            }
            let drive = match (&first.place, &to.place) {
                (Place::Drive(k), _) | (_, Place::Drive(k)) => self.drive_name(k),
                _ => String::new(),
            };
            plan.lines.push(super::move_across::bin_line(
                &first.place,
                Some(sized),
                &drive,
            ));
            if to.place != Place::Archive {
                let (size, name) = limits_touched(&plan, to.fs_kind);
                if size && to.fs_kind == FsKind::Windows(places::WinFs::Vfat) {
                    plan.lines.push(super::copy_sides::FAT_LINE.into());
                }
                if name && to.fs_kind.windows() {
                    plan.lines.push(
                        "A name this drive's format cannot hold is left out and listed, and its original stays.".into(),
                    );
                }
            }
        }
        // An upload (group 3 T5): the browser's files into one folder of the Archive.
        if plan.action == Action::Upload {
            if !plan.things.is_empty() || req.pick.is_some() {
                return Err(refused(
                    "An upload takes files from the browser, not things of the Archive.",
                ));
            }
            // Into a folder of the Archive, or of a drive (T8, brief 18 n; the owner's, as every
            // change on a drive); never into a Safe Bin.
            if found
                .to
                .as_ref()
                .is_none_or(|o| !matches!(o.place, Place::Archive | Place::Drive(_)))
            {
                return Err(refused(
                    "Files are uploaded into a folder of the Archive or of a drive. Nothing was changed.",
                ));
            }
            self.upload_plan(cx, &mut plan, &req.files, found.to.as_ref(), fs)?;
        } else if !req.files.is_empty() {
            return Err(refused("Only an upload takes files from the browser."));
        }
        self.names_free(&plan)?;
        // On a drive, a new name is asked of the folder as the drive holds it now, in any
        // capitals (brief 18 k); the run asks again under the drive's lock.
        if matches!(plan.action, Action::NewFolder | Action::NewFile)
            && let Some(to) = found.to.as_ref()
            && to.place != Place::Archive
            && let places::Thing::Folder(dir) = &to.thing
            && let Some(name) = plan.name.as_deref().and_then(|h| hex::decode(h).ok())
            && let Ok(Some(names)) = dir.names_up_to(places::MOST_NAMES)
        {
            let names: Vec<Vec<u8>> = names.into_iter().map(|(n, _)| n).collect();
            places::taken_name(&names, &name, None)?;
        }
        // Rename many: checked whole, against the folder's names now (`many::check`); a ring
        // is said as the Plan's problem, so nothing can be pressed.
        if plan.action == Action::RenameMany
            && let Some(first) = found.things.first()
        {
            // On a drive the folder is read under the drive's lock, as every change does.
            let _drive = match &first.place {
                Place::Drive(key) => Some(crate::drives::change::begin(
                    &self.config,
                    key,
                    crate::drives::change::FRESH,
                    Some(first.dev),
                )?),
                _ => None,
            };
            let tc = super::refs::open_to_change(self, first)?;
            let there = super::instant::names_in(&tc.parent)?;
            let olds: Vec<Vec<u8>> = plan
                .things
                .iter()
                .map(|t| crate::paths::last_name(&t.path_bytes()).to_vec())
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
                    let own = crate::paths::last_name(&t.path_bytes()).to_vec();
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
            plan.problem = match to.place {
                Place::Drive(_) => crate::drives::change::ALLOW_FIRST.to_string(),
                _ => format!(
                    "{} is mounted read-only, so nothing can be changed.",
                    self.config.root.name
                ),
            };
        }
        if plan.problem.is_empty()
            && plan.action == Action::Copy
            && plan.free_on_drive
            && let Some(free) = plan.free
            && free < plan.bytes
        {
            // A drive's free space less what is always kept free on it (BT.1 6).
            plan.problem = format!(
                "There is not enough free space on the drive: {} is needed, and {} is free. Nothing was changed.",
                size_words(plan.bytes),
                size_words(free)
            );
        }
        if plan.problem.is_empty()
            && plan.action == Action::Copy
            && !plan.free_on_drive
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
        let across = matches!(plan.action, Action::Move | Action::Copy);
        for (i, (from, to, place)) in super::overlap::arrivals(plan).into_iter().enumerate() {
            // Where each thing comes from: a Move or Copy may take things from a drive into
            // the Archive, or from the Archive to a drive (T8).
            let from_place = match plan.things.get(i) {
                Some(t) if across => t.place.as_str(),
                _ => place.as_str(),
            };
            if place != "archive" {
                // An Archive thing that arrives on a drive: everything on a drive is in sight
                // of family (ruling 12 G), so a hidden folder's things leave hiding there, said
                // and through the dialog (ruling S(ii), AE MUST 2); a Move of a folder that is
                // or holds a hidden one is refused before anything is copied (security review
                // round 1 MUST 1).
                if from_place == "archive"
                    && place.starts_with("drive:")
                    && let Some(f) = &from
                {
                    let x = rules.onto_drive(cx, f, plan.action == Action::Move)?;
                    c.leaves_hidden |= x.leaves_hidden;
                }
                continue;
            }
            // A drive's path is never asked against the Archive's hidden folders or people's
            // folders: only where it arrives in the Archive is ruled.
            let from = from.filter(|_| from_place == "archive");
            if from.is_none() && from_place != "archive" {
                let x = rules.arrive(cx, None, &to)?;
                c.enters_hidden |= x.enters_hidden || rules.hidden(&to);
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
        // Each arrival folder is read once, its names grouped by their key in any capitals, in
        // the folder's own order; `taken_name` asks only the names of one key, which gives the
        // same answer as the whole list (code review of round 2, NIT 9; group 3 T7). Before, a
        // big move's Undo into one folder read and searched that folder once per thing.
        use std::collections::HashMap;
        type ByKey = HashMap<String, Vec<Vec<u8>>>;
        let mut read: HashMap<Vec<Vec<u8>>, Option<ByKey>> = HashMap::new();
        for (from, to, place) in super::overlap::arrivals(plan) {
            if place != "archive" {
                continue;
            }
            let (above, name) = crate::safe::verify::split(&to);
            let by_key = read.entry(above.clone()).or_insert_with(|| {
                let names = root.open_names(&above).ok()?.names().ok()?;
                let mut by: ByKey = HashMap::new();
                for n in names {
                    by.entry(crate::db::name_key(&n)).or_default().push(n);
                }
                Some(by)
            });
            let Some(by_key) = by_key else { continue };
            let own = from
                .as_deref()
                .filter(|f| parent(f) == parent(&to))
                .map(|f| f.rsplit(|b| *b == b'/').next().unwrap_or(&[]).to_vec());
            if let Some(same) = by_key.get(&crate::db::name_key(&name)) {
                places::taken_name(same, &name, own.as_deref())?;
            }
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
            return Err(refused(NO_PLAN));
        };
        let plan: Plan = serde_json::from_value(job.body.clone())?;
        // Another person's Plan answers as a missing one (T10).
        if plan.by != cx.seen.who.key() || job.who.key != plan.by {
            return Err(refused(NO_PLAN));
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
        self.right_drives(conn, &job)?;
        let found = self.found_again(cx, &plan)?;
        if let Some(why) = self.overlap_of(conn, &plan, Some(id))? {
            return Err(refused(&why));
        }
        if plan.instant {
            // A drive's helper answer first, with no lock held (brief 18 b, g).
            let drives = plan_drives(&plan);
            let mut asked = Vec::new();
            for (key, _) in &drives {
                asked.push(crate::drives::change::part_now(
                    &self.config,
                    key,
                    crate::drives::change::FRESH,
                )?);
            }
            // Never waiting behind a long Safe Bin run (design review of the handover #15).
            let Some(_lock) = self.try_lock()? else {
                return Err(refused(&super::overlap::hold_words(
                    &cx.seen.who,
                    self.busy_words(),
                )));
            };
            // Then each drive's own lock, and its top checked again: the same drive, on the
            // device of the Plan, on a mount whose write probe passed (brief 18 a, b, g).
            let mut _drive_locks = Vec::new();
            for ((key, dev), asked) in drives.iter().zip(asked) {
                let lock =
                    crate::drives::change::lock(key, crate::drives::change::LOCK_WAIT, true)?;
                crate::drives::change::open_checked(&self.config, key, asked, Some(*dev), &lock)?;
                _drive_locks.push(lock);
            }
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
            if let Err(e) = &out
                && !self.ends_waiting().contains(&id)
            {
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
        // An upload takes the browser's files from now on; it does not wait for the worker.
        if plan.action == Action::Upload {
            self.upload_start(conn, id, &plan)?;
            return Ok(Ran::Job(id));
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
        let layout: Vec<Vec<u8>> = (plan.layout.iter())
            .map(|h| hex::decode(h).unwrap_or_default())
            .collect();
        let back = plan.undo_of.is_some();
        let found = resolve_back(cx, plan.action, &things, to.as_ref(), back, &layout)?;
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

/// The drives an instant Plan changes, each with the device it was on when the Plan was made.
pub(super) fn plan_drives(plan: &Plan) -> Vec<(String, i64)> {
    let mut out: Vec<(String, i64)> = Vec::new();
    for t in plan.things.iter().chain(plan.to.iter()) {
        if let Some(Place::Drive(key)) = Place::parse(&t.place)
            && !out.iter().any(|(k, _)| *k == key)
        {
            out.push((key, t.dev));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::places::WinFs;

    #[test]
    fn capitals_only_is_refused_where_the_format_keeps_one_name() {
        let both = [WinFs::Vfat, WinFs::Exfat];
        let ask = |fs: &str, old: &str, new: &str| {
            capitals_only(&both, FsKind::of_fstype(fs), old.as_bytes(), new.as_bytes())
        };
        for fs in ["vfat", "exfat"] {
            let why = ask(fs, "a.JPG", "a.jpg").expect("one name there");
            assert!(why.contains("'a.JPG' and 'a.jpg' as one name"), "{why}");
            assert!(ask(fs, "a.JPG", "b.jpg").is_none());
        }
        assert!(ask("ntfs", "a.JPG", "a.jpg").is_none());
        assert!(ask("ext4", "a.JPG", "a.jpg").is_none());
        assert!(capitals_only(&[], FsKind::of_fstype("vfat"), b"a.JPG", b"a.jpg").is_none());
    }
}
