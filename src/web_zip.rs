//! Zip download (group 3 T5, file 12 BL.2 h–j): what a person chose, as one zip, for anyone
//! who may browse it, and only what they are shown.
//!
//! `POST /api/zip {things: [RefWire]}` finds each thing for the person (`Need::See`), walks it
//! and answers the count, the bytes and a token: random, for this login only, used once, good
//! for 5 minutes, never written to a log. `GET /api/zip/{token}` needs the same login; it walks
//! again, asking `Seen` for every folder and file as the person is known now (`Watch`: read again
//! every second, so what is hidden or taken from them since the token was made, or while the zip
//! is sent, is left out, and a login that ended gets no more; what was moved away meanwhile is left
//! out too, `Watch::in_place`), and sends the zip as it is made (`zipout`): stored, Zip64, UTF-8 names
//! relative to the things chosen, empty folders as entries. A file that changes or goes while
//! it is read does not break the zip: what was read is written, and a last entry "TidyDrive -
//! read this.txt" lists the files changed while read, the files gone, and the links and special
//! files left out. Only a disk error or a cut stream ends it broken. It takes one of the view
//! route's stream slots; a drive's zip is cut on Eject and Read-only as its views are.

use crate::access as seen;
use crate::fsread::{self, Facts, Kind};
use crate::places::{self, Ctx, Need, Open, Place, Thing};
use crate::safe::ops::plan::RefWire;
use crate::view;
use crate::web::{Answer, App, Problem, Shared, problem, with_db};
use crate::web_safe::{Access, Caller};
use crate::zipout::{MOST_NAME, Zip, free_in, name_key, zip_name};
use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Extension, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant};

/// A zip holds at most this many entries.
pub const MOST_ENTRIES: u64 = 200_000;
/// A zip holds at most this many bytes of files (2 TiB).
pub const MOST_BYTES: u64 = 2 << 40;
/// The limits, which test builds may make small (the walk counts before the first byte).
fn most_entries() -> u64 {
    #[cfg(feature = "testing")]
    if let Some(n) = std::env::var("TIDYDRIVE_ZIP_MOST_ENTRIES")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return n;
    }
    MOST_ENTRIES
}

fn most_bytes() -> u64 {
    #[cfg(feature = "testing")]
    if let Some(n) = std::env::var("TIDYDRIVE_ZIP_MOST_BYTES")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return n;
    }
    MOST_BYTES
}

/// A person's side that takes nothing for this long ends the zip (`view::STALL`).
fn stall() -> Duration {
    #[cfg(feature = "testing")]
    if let Some(ms) = std::env::var("TIDYDRIVE_ZIP_MOST_STALL_MS")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return Duration::from_millis(ms);
    }
    view::STALL
}

/// At most this many tokens wait to be used, per login (round 1, SHOULD 10).
pub const MOST_TOKENS: usize = 20;

/// A token is good for this long, once.
pub const TOKEN_SECS: i64 = 300;
/// At most this many things chosen for one zip.
pub const MOST_THINGS: usize = crate::safe::ops::refs::MOST_THINGS;
/// The one answer for a thing that is hidden, gone, or not this person's to see (BL.2 h).
pub const NOT_SHOWN: &str = "Something chosen is not there, or is not yours to see. Choose again.";
/// The one answer for a token that is not this login's, was used, or is old.
pub const NO_TOKEN: &str = "That download is not ready any more. Press Download again.";
/// Said while the last choice of this login is still being counted.
pub const STILL_COUNTING: &str = "TidyDrive is still counting your last download. Wait until it is ready, then press Download again.";
/// The name of the last entry when something was left out or changed.
pub const READ_THIS: &str = "TidyDrive - read this.txt";
const BLOCK: usize = 1024 * 1024;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route(
            "/api/zip",
            post(make).layer(DefaultBodyLimit::max(crate::safe::ops::plan::MOST_BODY)),
        )
        .route("/api/zip/{token}", get(send))
}

/// The tokens made and not used yet, and the logins whose choice is being counted now.
#[derive(Default)]
pub struct Tickets {
    open: Mutex<HashMap<String, Ticket>>,
    counting: Mutex<HashSet<(i64, String)>>,
}

/// One login's turn at the counting walk, one at a time (group 3 panel, security NIT 4); given
/// back when dropped.
struct Counting<'a> {
    of: &'a Tickets,
    login: (i64, String),
}

impl Tickets {
    fn count_one(&self, caller: i64, session: &str) -> Option<Counting<'_>> {
        let login = (caller, session.to_string());
        let mut now = self.counting.lock().unwrap_or_else(|e| e.into_inner());
        now.insert(login.clone())
            .then(|| Counting { of: self, login })
    }
}

impl Drop for Counting<'_> {
    fn drop(&mut self) {
        let mut now = self.of.counting.lock().unwrap_or_else(|e| e.into_inner());
        now.remove(&self.login);
    }
}

struct Ticket {
    caller: i64,
    session: String,
    things: Vec<RefWire>,
    made: i64,
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ZipForm {
    things: Vec<RefWire>,
}

fn session_of(headers: &HeaderMap) -> String {
    let s = crate::web::cookie(headers).unwrap_or_default();
    blake3::hash(s.as_bytes()).to_hex().to_string()
}

/// What the walk finds, one at a time.
enum Found<'a> {
    Folder {
        name: String,
        mtime: i64,
    },
    File {
        name: String,
        dir: &'a fsread::Folder,
        file: &'a [u8],
        /// Its path in its place.
        path: &'a [u8],
        facts: Facts,
    },
    /// A link or a special file, left out (its path as shown).
    Left(String),
    /// A folder on another disk mounted inside the place, left out as every other route leaves
    /// it out ("This is on another disk"; group 3 panel, security SHOULD 1).
    OtherDisk(String),
    /// A name listed in its folder and gone by its turn (its name in the zip).
    Gone(String),
    /// A folder or file TidyDrive has no right to read (its name in the zip).
    Unread(String),
    /// A folder that is not at its path any more: moved away since it was opened (its name in
    /// the zip). Nothing more of it is given, since where it is now may be out of sight.
    Moved(String),
}

/// What a folder or file that could not be read becomes: gone, not to be read, or, when the disk
/// or the share fails, the end of the zip, broken (rulings BL.2 j and file 12 P).
fn not_read<'f>(
    e: fsread::ReadError,
    name: String,
    share: Option<&ShareWalk>,
) -> Result<Found<'f>, Halt> {
    match (e, share) {
        (fsread::ReadError::Moved, _) => Ok(Found::Gone(name)),
        (fsread::ReadError::Denied, _) => Ok(Found::Unread(name)),
        (e, Some(sw)) => Err(sw.read(e)),
        (e, None) => Err(Halt(format!("{name} could not be read: {e}"))),
    }
}

/// What the walk was told to stop at: the person left, the stream was cut, a disk error, a
/// share that stopped answering or a walk on a share at one of its caps.
struct Halt(String);

/// A walk on a Windows share: its caps (file 12 P 6 and 7, the plan's numbers) and the words
/// for a read that did not work.
struct ShareWalk {
    name: String,
    folders: std::cell::Cell<usize>,
    names: std::cell::Cell<usize>,
}

impl ShareWalk {
    fn of(watch: &Watch, opens: &[Open]) -> Option<ShareWalk> {
        let Some(Place::Share(key)) = opens.first().map(|o| &o.place) else {
            return None;
        };
        let name = crate::shares::find(watch.conn, watch.config, key)
            .map(|s| s.name)
            .unwrap_or_else(|_| "The share".into());
        Some(ShareWalk {
            name,
            folders: 0.into(),
            names: 0.into(),
        })
    }

    fn read(&self, e: fsread::ReadError) -> Halt {
        Halt(crate::places::refusal_text(&crate::shares::read_refusal(
            &self.name, e,
        )))
    }

    /// A folder entered at `depth` below the share's top, shown as `at`.
    fn enter(&self, at: &[u8], depth: usize) -> Result<(), Halt> {
        self.folders.set(self.folders.get() + 1);
        match crate::shares::caps().folder(depth, self.folders.get()) {
            Some(cap) => Err(Halt(crate::shares::cap_words(at, cap))),
            None => Ok(()),
        }
    }

    fn count(&self, n: usize, at: &[u8]) -> Result<(), Halt> {
        self.names.set(self.names.get() + n);
        if self.names.get() > crate::shares::caps().names {
            return Err(Halt(crate::shares::cap_words(
                at,
                crate::shares::Cap::Names,
            )));
        }
        Ok(())
    }
}

/// The things chosen, found for the person; any that is hidden, gone, or not theirs gives the
/// one same answer.
fn open_all(cx: &Ctx, things: &[RefWire]) -> Result<Vec<Open>, Problem> {
    if things.is_empty() {
        return Err(problem(StatusCode::BAD_REQUEST, "Choose what to download."));
    }
    if things.len() > MOST_THINGS {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "Too many things are chosen for one download.",
        ));
    }
    let mut out = Vec::new();
    let mut place: Option<Place> = None;
    for w in things {
        let r = w
            .parse()
            .map_err(|_| problem(StatusCode::NOT_FOUND, NOT_SHOWN))?;
        if place.get_or_insert_with(|| r.place().clone()) != r.place() {
            return Err(problem(
                StatusCode::BAD_REQUEST,
                "Choose things from one place for one download.",
            ));
        }
        if matches!(r.place(), Place::Bin | Place::DriveBin(_)) {
            return Err(problem(StatusCode::NOT_FOUND, NOT_SHOWN));
        }
        let mut open = places::resolve(cx, &r, Need::See).map_err(|e| {
            match e.downcast_ref::<crate::safe::Refusal>() {
                // Says nothing of what is there, so it may be told.
                Some(r) if r.text == places::TOO_MANY_OPEN => {
                    problem(StatusCode::CONFLICT, places::TOO_MANY_OPEN)
                }
                _ => problem(StatusCode::NOT_FOUND, NOT_SHOWN),
            }
        })?;
        // The walk opens a chosen file again, in its folder.
        if let Thing::File(file) = &mut open.thing {
            file.close();
        }
        out.push(open);
    }
    Ok(out)
}

/// A walk asks who the person is again after this long.
const ASK_AGAIN: Duration = Duration::from_secs(1);
/// Why a zip ends when its login does, or the person is not known any more.
const LOGIN_ENDED: &str = "the login ended, or this is not theirs to see any more";
/// Why a zip ends when the file it is sending was moved.
const MOVED_AWAY: &str = "a file is not where it was any more";

/// The person a walk is for, as they are known now. The count takes them as they are at its
/// start; a zip that is sent can go on for hours, so its walk reads the login, the person and
/// what they may see again every `ASK_AGAIN` (group 3 panel, security SHOULD 3).
struct Watch<'a> {
    conn: &'a rusqlite::Connection,
    config: &'a crate::config::Config,
    root_id: i64,
    seen: std::cell::RefCell<Rc<seen::Seen>>,
    /// Who to ask for again, with the login's cookie; none for the count.
    again: Option<(Caller, String)>,
    asked: std::cell::Cell<Instant>,
    /// When the login was last seen and when it was made, as last read.
    login: std::cell::Cell<(i64, i64)>,
}

impl<'a> Watch<'a> {
    fn new(
        conn: &'a rusqlite::Connection,
        app: &'a App,
        seen: seen::Seen,
        again: Option<(Caller, String)>,
    ) -> Watch<'a> {
        let now = crate::db::now();
        let login = again
            .as_ref()
            .and_then(|(_, token)| crate::auth::session_times(conn, token).ok()?)
            .unwrap_or((now, now));
        Watch {
            conn,
            config: &app.config,
            root_id: app.root_id,
            seen: std::cell::RefCell::new(Rc::new(seen)),
            again,
            asked: std::cell::Cell::new(Instant::now()),
            login: std::cell::Cell::new(login),
        }
    }

    fn cx<'b>(&'b self, seen: &'b seen::Seen) -> Ctx<'b> {
        Ctx {
            conn: self.conn,
            config: self.config,
            root_id: self.root_id,
            seen,
        }
    }

    /// The person's view now. Ends the walk when the login was ended or the person is gone; a
    /// login that only ran out of its time while the zip was sent does not cut it.
    fn seen(&self, place: &Place) -> Result<Rc<seen::Seen>, Halt> {
        if let Some((caller, token)) = &self.again
            && self.asked.get().elapsed() >= ASK_AGAIN
        {
            let ended = || Halt(LOGIN_ENDED.into());
            let unread = |e: anyhow::Error| Halt(format!("who this is for cannot be read: {e:#}"));
            match crate::auth::session_times(self.conn, token).map_err(unread)? {
                Some(times) => self.login.set(times),
                None => {
                    let (last_seen, made) = self.login.get();
                    let (now, rules) = (crate::db::now(), &self.config.login);
                    let ran_out = now - last_seen >= rules.idle_minutes * 60
                        || now - made >= rules.max_hours * 3600;
                    if !ran_out {
                        return Err(ended());
                    }
                }
            }
            let access = crate::web_safe::access_now(self.conn, *caller)
                .map_err(unread)?
                .filter(|a| places::role_allows(*a, place, places::Act::Look))
                .ok_or_else(ended)?;
            let new = seen::seen(self.conn, *caller, access).map_err(|_| ended())?;
            *self.seen.borrow_mut() = Rc::new(new);
            self.asked.set(Instant::now());
        }
        Ok(self.seen.borrow().clone())
    }

    /// Whether a thing that is moved while the zip is sent may go out of the person's sight. Not
    /// for the owner, who is shown everything; only the Archive hides things.
    fn may_lose_sight(&self, place: &Place) -> bool {
        *place == Place::Archive && self.again.is_some() && !self.seen.borrow().is_owner()
    }

    /// Whether what was opened (`was`) still is what the path `p` leads to, opened again from
    /// the Archive's top. An open folder goes on reading a thing that was moved, also into a
    /// hidden folder, while the rights are asked by the path it had.
    fn in_place(&self, p: &[u8], was: &Facts) -> Result<bool, Halt> {
        let mut names = crate::drives::split_all(p);
        let last = names.pop();
        let now = fsread::Tree::open(&self.config.root.path)
            .and_then(|top| top.folder(&names))
            .and_then(|dir| match &last {
                Some(name) => dir.stat(name),
                None => dir.facts(),
            });
        match now {
            Ok(now) => Ok((now.kind, now.dev, now.ino) == (was.kind, was.dev, was.ino)),
            Err(fsread::ReadError::Moved | fsread::ReadError::Denied) => Ok(false),
            Err(e) => Err(Halt(format!("a folder could not be read: {e}"))),
        }
    }

    /// As `in_place`, for an open folder.
    fn folder_in_place(&self, place: &Place, p: &[u8], dir: &fsread::Folder) -> Result<bool, Halt> {
        if !self.may_lose_sight(place) {
            return Ok(true);
        }
        let was = dir
            .facts()
            .map_err(|e| Halt(format!("a folder could not be read: {e}")))?;
        self.in_place(p, &was)
    }

    /// Ends the zip when the file being sent was moved away: a part of it must not look like a
    /// whole zip. A file that was removed or replaced has a name less than when it was opened:
    /// what is read of it is what was at its path, and it is listed as changed.
    fn file_in_place(&self, place: &Place, p: &[u8], view: &fsread::View) -> Result<(), Halt> {
        if !self.may_lose_sight(place)
            || self.in_place(p, &view.facts)?
            || view
                .facts_now()
                .is_ok_and(|now| now.nlink < view.facts.nlink)
        {
            return Ok(());
        }
        Err(Halt(MOVED_AWAY.into()))
    }

    /// Whether this person is shown the path `p` of `place` now: walked into, and given (folders
    /// on the way to what they may see are walked through, not given).
    fn shown(&self, place: &Place, p: &[u8], folder: bool) -> Result<(bool, bool), Halt> {
        let seen = self.seen(place)?;
        if *place != Place::Archive {
            return Ok((true, true));
        }
        if seen.hidden_for_me(p) {
            return Ok((false, false));
        }
        let inside = seen.inside(p);
        Ok(if folder {
            (inside || seen.may_see(p), inside)
        } else {
            (inside, inside)
        })
    }
}

/// Whether the folder walked is not at its path any more: then it is said, and the answer is
/// whether to go on after it. A function of its own, as `walk_dir` calls itself for each folder
/// inside and must take little of the stack.
fn moved_away(
    watch: &Watch,
    place: &Place,
    path: &[u8],
    zip_at: &str,
    dir: &fsread::Folder,
    visit: &mut dyn FnMut(Found<'_>) -> Result<bool, Halt>,
) -> Result<Option<bool>, Halt> {
    if watch.folder_in_place(place, path, dir)? {
        return Ok(None);
    }
    visit(Found::Moved(zip_at.to_string())).map(Some)
}

/// Walks one folder: each name once, our own names never, links and special files left out.
/// `go` says whether to go on.
#[allow(clippy::too_many_arguments)]
fn walk_dir<'a>(
    watch: &Watch,
    place: &Place,
    dev: i64,
    path: &[u8],
    zip_at: &str,
    dir: &'a fsread::Folder,
    share: Option<(&ShareWalk, usize)>,
    visit: &mut dyn FnMut(Found<'_>) -> Result<bool, Halt>,
) -> Result<bool, Halt> {
    let mut names = match dir.names() {
        Ok(names) => names,
        Err(e) => {
            let found = not_read(e, zip_at.to_string(), share.map(|(sw, _)| sw))?;
            return Ok(!watch.shown(place, path, true)?.1 || visit(found)?);
        }
    };
    // Looked at after its names were read, so no name of the place it was moved to is given.
    if let Some(on) = moved_away(watch, place, path, zip_at, dir, visit)? {
        return Ok(on);
    }
    names.sort();
    names.retain(|name| !(places::ours(name) || name.starts_with(crate::scan::walk::PART_FILE)));
    // On a share every name of the folder is looked at in one read, within its limit.
    let mut looked: HashMap<Vec<u8>, Result<Facts, fsread::ReadError>> = HashMap::new();
    if let Some((sw, _)) = share {
        sw.count(names.len(), path)?;
        looked = dir
            .stat_many(names.clone())
            .map_err(|e| sw.read(e))?
            .into_iter()
            .collect();
    }
    let mut taken: HashSet<String> = HashSet::new();
    for name in names {
        let p = crate::paths::join(path, &name);
        // A test build can hold the walk here.
        crate::safe::failpoint::slow("zip_next");
        if let Some(on) = moved_away(watch, place, path, zip_at, dir, visit)? {
            return Ok(on);
        }
        let st = match looked.remove(&name) {
            Some(st) => st,
            None => dir.stat(&name),
        };
        // The name it would have in the zip, for one that is not put in.
        let not_in = || {
            let up = if zip_at.is_empty() { "" } else { "/" };
            format!("{zip_at}{up}{}", zip_name(std::slice::from_ref(&name)))
        };
        let st = match st {
            Ok(st) => st,
            // Listed a moment ago and gone now: said in the read-this, never a broken zip.
            // Of one that is not shown nothing is said, also not that its disk fails.
            Err(e) => {
                if watch.shown(place, &p, false)?.1
                    && !visit(not_read(e, not_in(), share.map(|(sw, _)| sw))?)?
                {
                    return Ok(false);
                }
                continue;
            }
        };
        let shown_name = |taken: &mut HashSet<String>, folder: bool| {
            let n = free_in(taken, &zip_name(std::slice::from_ref(&name)), folder);
            if zip_at.is_empty() {
                n
            } else {
                format!("{zip_at}/{n}")
            }
        };
        match st.kind {
            Kind::Folder => {
                let (walk, give) = watch.shown(place, &p, true)?;
                if !walk {
                    continue;
                }
                // Another disk mounted here: never walked into, as on every other route.
                let other = |f: &Facts| f.dev != dev;
                if other(&st) {
                    if give && !visit(Found::OtherDisk(crate::db::lossy(&p)))? {
                        return Ok(false);
                    }
                    continue;
                }
                if let Some((sw, depth)) = share {
                    sw.enter(&p, depth + 1)?;
                }
                let inner = match dir.open_folder(&name) {
                    Ok(inner) => inner,
                    Err(e) => {
                        let found = not_read(e, not_in(), share.map(|(sw, _)| sw))?;
                        if give && !visit(found)? {
                            return Ok(false);
                        }
                        continue;
                    }
                };
                if inner.facts().map(|f| other(&f)).unwrap_or(true) {
                    if give && !visit(Found::OtherDisk(crate::db::lossy(&p)))? {
                        return Ok(false);
                    }
                    continue;
                }
                let zname = shown_name(&mut taken, true);
                if give
                    && !visit(Found::Folder {
                        name: zname.clone(),
                        mtime: st.mtime_ns,
                    })?
                {
                    return Ok(false);
                }
                if !walk_dir(
                    watch,
                    place,
                    dev,
                    &p,
                    &zname,
                    &inner,
                    share.map(|(sw, d)| (sw, d + 1)),
                    visit,
                )? {
                    return Ok(false);
                }
            }
            Kind::File => {
                if !watch.shown(place, &p, false)?.1 {
                    continue;
                }
                let zname = shown_name(&mut taken, false);
                if !visit(Found::File {
                    name: zname,
                    dir,
                    file: &name,
                    path: &p,
                    facts: st,
                })? {
                    return Ok(false);
                }
            }
            Kind::Symlink | Kind::Special => {
                if watch.shown(place, &p, false)?.1 && !visit(Found::Left(crate::db::lossy(&p)))? {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

/// Walks every thing chosen, each at the top of the zip under its own name.
fn walk_all(
    watch: &Watch,
    opens: &[Open],
    visit: &mut dyn FnMut(Found<'_>) -> Result<bool, Halt>,
) -> Result<(), Halt> {
    let mut taken: HashSet<String> = HashSet::new();
    let share = ShareWalk::of(watch, opens);
    for open in opens {
        // Hidden or taken away since it was found: passed by, as inside a folder.
        let folder = matches!(open.thing, Thing::Folder(_));
        if !watch.shown(&open.place, &open.path, folder)?.0 {
            continue;
        }
        let own = open
            .names
            .last()
            .cloned()
            .unwrap_or_else(|| open.shown.clone().into_bytes());
        match &open.thing {
            Thing::Folder(dir) => {
                let name = free_in(&mut taken, &zip_name(&[own]), true);
                let name = if name.is_empty() {
                    "Archive".to_string()
                } else {
                    name
                };
                if !watch.folder_in_place(&open.place, &open.path, dir)? {
                    if !visit(Found::Moved(name))? {
                        return Ok(());
                    }
                    continue;
                }
                let mtime = dir.facts().map(|f| f.mtime_ns).unwrap_or(0);
                if !visit(Found::Folder {
                    name: name.clone(),
                    mtime,
                })? {
                    return Ok(());
                }
                let depth = open.names.len();
                if let Some(sw) = &share {
                    sw.enter(&open.path, depth)?;
                }
                if !walk_dir(
                    watch,
                    &open.place,
                    open.dev,
                    &open.path,
                    &name,
                    dir,
                    share.as_ref().map(|sw| (sw, depth)),
                    visit,
                )? {
                    return Ok(());
                }
            }
            Thing::File(_) => {
                let name = free_in(&mut taken, &zip_name(std::slice::from_ref(&own)), false);
                let seen = watch.seen(&open.place)?;
                let Some(dir) = parent_of(&watch.cx(&seen), open) else {
                    if !visit(Found::Gone(name))? {
                        return Ok(());
                    }
                    continue;
                };
                let facts = match dir.stat(&own) {
                    Ok(f) => f,
                    Err(e) => {
                        if !visit(not_read(e, name, share.as_ref())?)? {
                            return Ok(());
                        }
                        continue;
                    }
                };
                if !visit(Found::File {
                    name,
                    dir: &dir,
                    file: &own,
                    path: &open.path,
                    facts,
                })? {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

/// The folder a chosen file is in, found again for the person in its place.
fn parent_of(cx: &Ctx, open: &Open) -> Option<fsread::Folder> {
    let names = open.names[..open.names.len().saturating_sub(1)].to_vec();
    let r = places::Ref::Rel {
        place: open.place.clone(),
        names,
    };
    match places::resolve(cx, &r, Need::See).ok()?.thing {
        Thing::Folder(d) => Some(d),
        Thing::File(_) => None,
    }
}

/// The name of the zip file: the one thing's name, or "TidyDrive selection".
fn zip_file_name(opens: &[Open]) -> String {
    match opens {
        [one] => {
            let n = one
                .names
                .last()
                .map(|n| String::from_utf8_lossy(n).into_owned())
                .unwrap_or_else(|| one.shown.clone());
            if n.is_empty() { "Archive".into() } else { n }
        }
        _ => "TidyDrive selection".into(),
    }
}

async fn make(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    headers: HeaderMap,
    got: Result<Json<ZipForm>, JsonRejection>,
) -> Answer {
    let form = got
        .map(|Json(f)| f)
        .map_err(|e| problem(StatusCode::BAD_REQUEST, &e.body_text()))?;
    let session = session_of(&headers);
    with_db(&app, move |conn, app| {
        // The tokens that wait, and a count of this login still going, are asked before
        // anything is walked (group 3 panel, security NIT 4).
        {
            let now = app.engine.now();
            let mut open = app.zips.open.lock().unwrap_or_else(|e| e.into_inner());
            open.retain(|_, t| now - t.made < TOKEN_SECS);
            // At most `MOST_TOKENS` waiting to start, per login (round 1, SHOULD 10). One count
            // at a time per login, so none can be added between here and the new token.
            let mine = open
                .values()
                .filter(|t| t.caller == caller.0 && t.session == session)
                .count();
            if mine >= MOST_TOKENS {
                return Err(problem(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Too many downloads are waiting to start. Start one of them, or wait 5 minutes.",
                ));
            }
        }
        let Some(_turn) = app.zips.count_one(caller.0, &session) else {
            return Err(problem(StatusCode::TOO_MANY_REQUESTS, STILL_COUNTING));
        };
        let watch = Watch::new(conn, app, seen::seen(conn, caller, access)?, None);
        let opens = open_all(&watch.cx(&watch.seen.borrow().clone()), &form.things)?;
        let (mut files, mut folders, mut bytes, mut left) = (0u64, 0u64, 0u64, 0u64);
        let mut unread = 0u64;
        // A test build can hold the count here.
        crate::safe::failpoint::slow("zip_count");
        // The walk halts at a cap of a share, a share that stopped answering or a disk that
        // fails: the token is refused in its words (file 12 P 7).
        let counted = walk_all(&watch, &opens, &mut |f| {
            match f {
                Found::Folder { .. } => folders += 1,
                Found::File { facts, .. } => {
                    files += 1;
                    bytes += facts.size.max(0) as u64;
                }
                Found::Left(_) | Found::OtherDisk(_) => left += 1,
                Found::Unread(_) => unread += 1,
                Found::Gone(_) | Found::Moved(_) => {}
            }
            // The count goes a little past the limits, enough to say so.
            Ok(files + folders <= most_entries() && bytes <= most_bytes())
        });
        if let Err(Halt(why)) = counted {
            return Err(problem(StatusCode::CONFLICT, &why));
        }
        let entries = files + folders;
        if entries > most_entries() {
            return Err(problem(
                StatusCode::CONFLICT,
                &format!(
                    "That is more than {} for one download. Choose less.",
                    crate::safe::count(
                        most_entries() as i64,
                        "file or folder",
                        "files and folders"
                    )
                ),
            ));
        }
        if bytes > most_bytes() {
            return Err(problem(
                StatusCode::CONFLICT,
                &format!(
                    "That is more than {} for one download. Choose less.",
                    crate::safe::size_words(most_bytes() as i64)
                ),
            ));
        }
        let mut token_bytes = [0u8; 24];
        rand::fill(&mut token_bytes);
        let token = hex::encode(token_bytes);
        let now = app.engine.now();
        let name = zip_file_name(&opens);
        {
            let mut open = app.zips.open.lock().unwrap_or_else(|e| e.into_inner());
            open.insert(
                token.clone(),
                Ticket {
                    caller: caller.0,
                    session,
                    things: form.things.clone(),
                    made: now,
                    name: name.clone(),
                },
            );
        }
        let mut words = format!(
            "{} and {} ({}) in one zip.",
            crate::safe::count(files as i64, "file", "files"),
            crate::safe::count(folders as i64, "folder", "folders"),
            crate::safe::size_words(bytes as i64)
        );
        if left > 0 {
            words.push_str(&format!(
                " {} left out: links and special files are not put in.",
                crate::safe::count(left as i64, "thing is", "things are")
            ));
        }
        if unread > 0 {
            words.push_str(&format!(
                " {} not in it: TidyDrive has no right to read {}. The zip names {} in \"{READ_THIS}\".",
                crate::safe::count(unread as i64, "folder or file is", "folders or files are"),
                if unread == 1 { "it" } else { "them" },
                if unread == 1 { "it" } else { "them" },
            ));
        }
        Ok(Json(json!({
            "token": token, "files": files, "folders": folders, "bytes": bytes,
            "left": left, "unread": unread, "words": words, "name": format!("{name}.zip"),
            "expires": now + TOKEN_SECS,
        })))
    })
    .await
}

/// The strict headers of a file answer, on every answer of the zip route.
fn strict(mut r: Response) -> Response {
    let h = r.headers_mut();
    for (name, value) in [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CONTENT_SECURITY_POLICY, "default-src 'none'"),
        (header::X_FRAME_OPTIONS, "SAMEORIGIN"),
        (
            header::HeaderName::from_static("cross-origin-resource-policy"),
            "same-origin",
        ),
        (header::CACHE_CONTROL, "private, no-store"),
    ] {
        h.insert(name, HeaderValue::from_static(value));
    }
    r
}

async fn send(
    State(app): Shared,
    Extension(caller): Extension<Caller>,
    Extension(access): Extension<Access>,
    headers: HeaderMap,
    Path(token): Path<String>,
) -> Response {
    match send_answer(app, caller, access, headers, token).await {
        Ok(r) => strict(r),
        Err(p) => strict(p.into_response()),
    }
}

async fn send_answer(
    app: Arc<App>,
    caller: Caller,
    access: Access,
    headers: HeaderMap,
    token: String,
) -> Result<Response, Problem> {
    let session = session_of(&headers);
    let now = app.engine.now();
    let ticket = {
        let mut open = app.zips.open.lock().unwrap_or_else(|e| e.into_inner());
        match open.get(&token) {
            Some(t)
                if t.caller == caller.0 && t.session == session && now - t.made < TOKEN_SECS =>
            {
                open.remove(&token)
            }
            Some(t) if now - t.made >= TOKEN_SECS => {
                open.remove(&token);
                None
            }
            _ => None,
        }
    }
    .ok_or_else(|| problem(StatusCode::NOT_FOUND, NO_TOKEN))?;
    // What was chosen is found again before the answer starts: a thing hidden or gone since
    // the token was made gets the one same answer, not a broken zip.
    let things = ticket.things.clone();
    with_db(&app, move |conn, app| {
        let seen = seen::seen(conn, caller, access)?;
        let cx = Ctx {
            conn,
            config: &app.config,
            root_id: app.root_id,
            seen: &seen,
        };
        open_all(&cx, &things).map(|_| ())
    })
    .await?;
    let drive = ticket.things.iter().find_map(|t| match t.parse() {
        Ok(r) => r.place().stream_key(),
        Err(_) => None,
    });
    let on_share = drive.as_deref().is_some_and(|k| k.starts_with("share:"));
    if let Some(key) = drive.as_deref()
        && app.streams.closing(key)
    {
        return Err(problem(
            StatusCode::CONFLICT,
            if on_share {
                "This share is being disconnected. Try again when it is connected."
            } else {
                "This drive is being ejected or made read-only. Try again when it is back."
            },
        ));
    }
    let Some(slot) = app
        .streams
        .take(access == Access::Owner, &session, drive.as_deref())
    else {
        return Err(problem(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many files are being shown or downloaded at once. Try again in a moment.",
        ));
    };
    let (send, receive) = tokio::sync::mpsc::channel(2);
    // Said beside the channel, which can be full when the zip is cut (UPLOAD-1).
    let whole = Arc::new(AtomicBool::new(false));
    let body = Chunks(receive, whole.clone());
    let name = ticket.name.clone();
    let things = ticket.things;
    let cookie = crate::web::cookie(&headers).unwrap_or_default();
    let zip_job = move || {
        let slot = slot;
        let out = (|| -> anyhow::Result<()> {
            let conn = crate::db::open(&app.config.db_path())?;
            let seen =
                seen::seen(&conn, caller, access).map_err(|_| anyhow::anyhow!("not known"))?;
            let watch = Watch::new(&conn, &app, seen, Some((caller, cookie)));
            stream_zip(&watch, &things, &slot, &send)
        })();
        whole.store(out.is_ok(), Ordering::SeqCst);
        drop(send);
        drop(slot);
    };
    if on_share {
        // A share's reads run on threads of their own within their limits; the zip that waits
        // for them is a plain thread too, never tokio's blocking pool (ruling BT.2.9).
        let _ = std::thread::Builder::new()
            .name("share-zip".into())
            .spawn(zip_job);
    } else {
        tokio::task::spawn_blocking(zip_job);
    }
    let mut response = Response::new(Body::from_stream(body));
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    if let Ok(v) =
        HeaderValue::from_str(&view::disposition(false, format!("{name}.zip").as_bytes()))
    {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(response)
}

/// Sends what is ready of the zip; false when the person left or the stream was cut.
fn flush(
    zip: &mut Zip,
    slot: &view::Slot,
    send: &tokio::sync::mpsc::Sender<Result<Vec<u8>, std::io::Error>>,
) -> bool {
    let bytes = zip.bytes();
    if bytes.is_empty() {
        return true;
    }
    view::hand_over(send, Ok(bytes), &slot.cut, stall())
}

fn stream_zip(
    watch: &Watch,
    things: &[RefWire],
    slot: &view::Slot,
    send: &tokio::sync::mpsc::Sender<Result<Vec<u8>, std::io::Error>>,
) -> anyhow::Result<()> {
    let opens = open_all(&watch.cx(&watch.seen.borrow().clone()), things)
        .map_err(|_| anyhow::anyhow!("{NOT_SHOWN}"))?;
    let mut zip = Zip::default();
    let mut changed: Vec<String> = Vec::new();
    let mut gone: Vec<String> = Vec::new();
    let mut unread: Vec<String> = Vec::new();
    let mut refused: Vec<String> = Vec::new();
    let mut left: Vec<String> = Vec::new();
    let mut online: Vec<String> = Vec::new();
    let mut part: Vec<String> = Vec::new();
    let mut packed: Vec<String> = Vec::new();
    let mut gaps: Vec<String> = Vec::new();
    let mut entries = 0u64;
    let mut bytes = 0u64;
    let mut full = false;
    let mut tops: HashSet<String> = HashSet::new();
    let mut long: Vec<String> = Vec::new();
    let mut other_disk: Vec<String> = Vec::new();
    let mut taken_away: Vec<String> = Vec::new();
    let mut moved: Vec<String> = Vec::new();
    let mut buf = vec![0u8; BLOCK];
    let place = opens.first().map_or(Place::Archive, |o| o.place.clone());
    let walked = walk_all(watch, &opens, &mut |f| {
        if entries >= most_entries() || bytes > most_bytes() {
            full = true;
            return Ok(false);
        }
        match f {
            // A name too long for a zip entry is left out and listed, never cut (SHOULD 9).
            Found::Folder { name, .. } if name.len() + 1 > MOST_NAME => long.push(name),
            Found::File { name, .. } if name.len() > MOST_NAME => long.push(name),
            Found::Folder { name, mtime } => {
                if !name.contains('/') {
                    tops.insert(name_key(&name));
                }
                entries += 1;
                zip.folder(name.as_bytes(), mtime);
            }
            Found::File {
                name,
                dir,
                file,
                path,
                facts,
            } => {
                if !name.contains('/') {
                    tops.insert(name_key(&name));
                }
                let view = match dir.open_for_zip(file) {
                    Ok(view) => view,
                    // A share that stopped answering ends the zip at once; its slot goes back.
                    Err(e @ (fsread::ReadError::Stuck | fsread::ReadError::Busy)) => {
                        return Err(Halt(format!("a file could not be read: {e}")));
                    }
                    Err(fsread::ReadError::Other(c))
                        if c == crate::online::E_PACKED.raw_os_error() =>
                    {
                        packed.push(name);
                        return Ok(true);
                    }
                    // Online only, or it cannot be told: never its zeros.
                    Err(fsread::ReadError::Other(c))
                        if crate::online::share_words_of(c).is_some() =>
                    {
                        online.push(name);
                        return Ok(true);
                    }
                    // No disk error: its content is kept in a way that cannot be read from here
                    // (one a Windows server deduplicated, say). It alone is left out.
                    Err(fsread::ReadError::Other(c))
                        if c == rustix::io::Errno::OPNOTSUPP.raw_os_error() =>
                    {
                        refused.push(name);
                        return Ok(true);
                    }
                    Err(e) => {
                        match not_read(e, name, None)? {
                            Found::Unread(name) => unread.push(name),
                            Found::Gone(name) => gone.push(name),
                            _ => {}
                        }
                        return Ok(true);
                    }
                };
                entries += 1;
                // Never more than the size it had when opened (round 1, MUST 6): a file that
                // grows is listed as changed, and one that never stops growing still ends.
                let most = view.facts.size.max(0) as u64;
                zip.begin_file(name.as_bytes(), view.facts.mtime_ns, most);
                let mut zeros = view.on_share().then(|| view.zeros());
                let mut at = 0u64;
                let mut theirs = true;
                let mut looked = Instant::now();
                while at < most {
                    // Test builds only: a disk error, or a fault of the program, in the middle.
                    if crate::safe::failpoint::fails("zip_read") {
                        return Err(Halt("a file could not be read".into()));
                    }
                    if crate::safe::failpoint::fails("zip_panic") {
                        panic!("zip_panic");
                    }
                    let want = ((most - at) as usize).min(buf.len());
                    let got = view
                        .read_at(at, &mut buf[..want])
                        .map_err(|e| Halt(format!("a file could not be read: {e}")))?;
                    if got == 0 {
                        break;
                    }
                    zip.data(&buf[..got]);
                    if let Some(z) = &mut zeros {
                        z.saw(&buf[..got]);
                    }
                    at += got as u64;
                    bytes += got as u64;
                    if !flush(&mut zip, slot, send) {
                        return Err(Halt("the person left, or the stream was cut".into()));
                    }
                    // Hidden or taken away while it is sent: no more of it.
                    if at < most && !watch.shown(&place, path, false)?.1 {
                        theirs = false;
                        break;
                    }
                    if at < most && looked.elapsed() >= ASK_AGAIN {
                        watch.file_in_place(&place, path, &view)?;
                        looked = Instant::now();
                    }
                }
                zip.end_file();
                let now = dir.stat(file).ok();
                let same = now.is_some_and(|n| n.same_file(&view.facts))
                    && at == view.facts.size.max(0) as u64
                    && view.facts.same_file(&facts);
                if !theirs {
                    taken_away.push(name);
                } else if !same {
                    changed.push(name);
                } else {
                    match zeros.map(|z| z.end()) {
                        Some(Err(_)) => part.push(name),
                        Some(Ok(true)) => gaps.push(name),
                        _ => {}
                    }
                }
            }
            Found::Left(p) => left.push(p),
            Found::OtherDisk(p) => other_disk.push(p),
            Found::Gone(p) => gone.push(p),
            Found::Unread(p) => unread.push(p),
            Found::Moved(p) => moved.push(p),
        }
        if !flush(&mut zip, slot, send) {
            return Err(Halt("the person left, or the stream was cut".into()));
        }
        Ok(true)
    });
    if let Err(Halt(why)) = walked {
        anyhow::bail!("{why}");
    }
    if !(changed.is_empty()
        && gone.is_empty()
        && online.is_empty()
        && part.is_empty()
        && packed.is_empty()
        && gaps.is_empty()
        && unread.is_empty()
        && refused.is_empty()
        && left.is_empty()
        && long.is_empty()
        && other_disk.is_empty()
        && taken_away.is_empty()
        && moved.is_empty()
        && !full)
    {
        let mut text =
            String::from("TidyDrive made this zip as the files were when it read them.\r\n");
        for (title, list) in [
            (
                "Files that changed while they were read (what was read is in the zip):",
                &changed,
            ),
            (
                "Not yours to see any more while they were read (only the first part is in the zip):",
                &taken_away,
            ),
            (
                "Files that were gone when their turn came (not in the zip):",
                &gone,
            ),
            (
                "Files that are online only, or of which TidyDrive cannot tell whether their content is there (not in the zip):",
                &online,
            ),
            (
                "Files of which long parts came as nothing but zeros, as if only a part of them is on the share (what was read is in the zip; do not trust it):",
                &part,
            ),
            (
                "Files compressed by macOS: TidyDrive can't read them; copy them on a Mac (not in the zip):",
                &packed,
            ),
            (
                "Files with long parts of nothing but zeros (a disk image can be so; else a part of it may be missing on the share):",
                &gaps,
            ),
            (
                "Folders that were not at their place any more (nothing after that is in the zip):",
                &moved,
            ),
            (
                "TidyDrive has no right to read these (not in the zip, nor anything inside them):",
                &unread,
            ),
            (
                "Files kept on their disk in a way that TidyDrive can't read: copy them on the computer they belong to (not in the zip):",
                &refused,
            ),
            ("Links and special files, left out:", &left),
            (
                "Folders on another disk, left out (TidyDrive does not show them):",
                &other_disk,
            ),
            (
                "Names too long for a zip (more than 65,535 bytes), left out:",
                &long,
            ),
        ] {
            if !list.is_empty() {
                text.push_str(&format!("\r\n{title}\r\n"));
                for p in list.iter() {
                    text.push_str(&format!("  {p}\r\n"));
                }
            }
        }
        if full {
            text.push_str(&format!(
                "\r\nMore came while the zip was made, and it was full at {} or {}: choose less to get the rest.\r\n",
                crate::safe::count(most_entries() as i64, "file or folder", "files and folders"),
                crate::safe::size_words(most_bytes() as i64)
            ));
        }
        let name = free_in(&mut tops, READ_THIS, false);
        zip.begin_file(
            name.as_bytes(),
            crate::db::now().saturating_mul(1_000_000_000),
            text.len() as u64,
        );
        zip.data(text.as_bytes());
        zip.end_file();
    }
    zip.finish();
    if !flush(&mut zip, slot, send) {
        anyhow::bail!("the person left, or the stream was cut");
    }
    Ok(())
}

/// The blocks of the zip as they are made, for the answer's body, and whether the zip is whole.
/// A zip has no length told before, so blocks that end without that word (a stall, a disk error,
/// an Eject, a thread that died) end the answer as broken, or the browser would call it complete.
struct Chunks(
    tokio::sync::mpsc::Receiver<Result<Vec<u8>, std::io::Error>>,
    Arc<AtomicBool>,
);

impl futures_core::Stream for Chunks {
    type Item = Result<Vec<u8>, std::io::Error>;
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        let next = std::task::ready!(self.0.poll_recv(cx));
        // The error is given once: the swap makes the next end a plain one.
        if next.is_none() && !self.1.swap(true, Ordering::SeqCst) {
            return Poll::Ready(Some(Err(std::io::Error::other("the zip was cut"))));
        }
        Poll::Ready(next)
    }
}

/// How long a token lives, for the page's words.
pub fn token_life() -> Duration {
    Duration::from_secs(TOKEN_SECS as u64)
}
