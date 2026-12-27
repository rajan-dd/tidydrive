//! Zip download (group 3 T5, file 12 BL.2 h–j): what a person chose, as one zip, for anyone
//! who may browse it, and only what they are shown.
//!
//! `POST /api/zip {things: [RefWire]}` finds each thing for the person (`Need::See`), walks it
//! and answers the count, the bytes and a token: random, for this login only, used once, good
//! for 5 minutes, never written to a log. `GET /api/zip/{token}` needs the same login; it walks
//! again, asking `Seen` live for every folder and file (a folder hidden since the token was
//! made is left out), and sends the zip as it is made (`zipout`): stored, Zip64, UTF-8 names
//! relative to the things chosen, empty folders as entries. A file that changes or goes while
//! it is read does not break the zip: what was read is written, and a last entry "TidyDrive -
//! read this.txt" lists the files changed while read, the files gone, and the links and special
//! files left out. Only a disk error or a cut stream ends it broken. It takes one of the view
//! route's stream slots; a drive's zip is cut on Eject and Read-only as its views are.

use crate::access::seen;
use crate::fsread::{self, Facts, Kind};
use crate::places::{self, Ctx, Need, Open, Place, Thing};
use crate::safe::ops::plan::RefWire;
use crate::view;
use crate::web::{Answer, App, Problem, Shared, problem, with_db};
use crate::web_safe::{Access, Caller};
use crate::zipout::{MOST_NAME, Zip, free_in, zip_name};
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
use std::sync::{Arc, Mutex};
use std::time::Duration;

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

/// The tokens made and not used yet.
#[derive(Default)]
pub struct Tickets {
    open: Mutex<HashMap<String, Ticket>>,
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
        facts: Facts,
    },
    /// A link or a special file, left out (its path as shown).
    Left(String),
    /// A folder on another disk mounted inside the place, left out as every other route leaves
    /// it out ("This is on another disk"; group 3 panel, security SHOULD 1).
    OtherDisk(String),
    /// A name listed in its folder and gone by its turn (its name in the zip).
    Gone(String),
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
    fn of(cx: &Ctx, opens: &[Open]) -> Option<ShareWalk> {
        let Some(Place::Share(key)) = opens.first().map(|o| &o.place) else {
            return None;
        };
        let name = crate::shares::find(cx.conn, cx.config, key)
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
        let open = places::resolve(cx, &r, Need::See)
            .map_err(|_| problem(StatusCode::NOT_FOUND, NOT_SHOWN))?;
        out.push(open);
    }
    Ok(out)
}

/// Whether this person is shown the Archive path `p` (folders on the way to what they may see
/// are walked through, not given).
fn shown(cx: &Ctx, archive: bool, p: &[u8], folder: bool) -> (bool, bool) {
    if !archive {
        return (true, true);
    }
    if cx.seen.hidden_for_me(p) {
        return (false, false);
    }
    let inside = cx.seen.inside(p);
    if folder {
        (inside || cx.seen.may_see(p), inside)
    } else {
        (inside, inside)
    }
}

/// Walks one folder: each name once, our own names never, links and special files left out.
/// `go` says whether to go on.
#[allow(clippy::too_many_arguments)]
fn walk_dir<'a>(
    cx: &Ctx,
    archive: bool,
    dev: i64,
    path: &[u8],
    zip_at: &str,
    dir: &'a fsread::Folder,
    share: Option<(&ShareWalk, usize)>,
    visit: &mut dyn FnMut(Found<'_>) -> Result<bool, Halt>,
) -> Result<bool, Halt> {
    let mut names = match dir.names() {
        Ok(names) => names,
        // On a share a read that does not work ends the zip in its words; elsewhere the folder
        // is passed by, as before.
        Err(e) => match share {
            Some((sw, _)) if !matches!(e, fsread::ReadError::Denied | fsread::ReadError::Moved) => {
                return Err(sw.read(e));
            }
            _ => return Ok(true),
        },
    };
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
        let st = match looked.remove(&name) {
            Some(st) => st,
            None => dir.stat(&name),
        };
        let Ok(st) = st else {
            // Listed a moment ago and gone now: said in the read-this, never a broken zip.
            if shown(cx, archive, &p, false).1 {
                let gone = format!(
                    "{}{}",
                    if zip_at.is_empty() { "" } else { "/" },
                    zip_name(std::slice::from_ref(&name))
                );
                if !visit(Found::Gone(format!("{zip_at}{gone}")))? {
                    return Ok(false);
                }
            }
            continue;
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
                let (walk, give) = shown(cx, archive, &p, true);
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
                    Err(e) => match share {
                        Some((sw, _))
                            if !matches!(
                                e,
                                fsread::ReadError::Moved | fsread::ReadError::Denied
                            ) =>
                        {
                            return Err(sw.read(e));
                        }
                        _ => continue,
                    },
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
                    cx,
                    archive,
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
                if !shown(cx, archive, &p, false).1 {
                    continue;
                }
                let zname = shown_name(&mut taken, false);
                if !visit(Found::File {
                    name: zname,
                    dir,
                    file: &name,
                    facts: st,
                })? {
                    return Ok(false);
                }
            }
            Kind::Symlink | Kind::Special => {
                if shown(cx, archive, &p, false).1 && !visit(Found::Left(crate::db::lossy(&p)))? {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

/// Walks every thing chosen, each at the top of the zip under its own name.
fn walk_all(
    cx: &Ctx,
    opens: &[Open],
    visit: &mut dyn FnMut(Found<'_>) -> Result<bool, Halt>,
) -> Result<(), Halt> {
    let mut taken: HashSet<String> = HashSet::new();
    let share = ShareWalk::of(cx, opens);
    for open in opens {
        let archive = open.place == Place::Archive;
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
                    cx,
                    archive,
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
                let Some(dir) = parent_of(cx, open) else {
                    continue;
                };
                let facts = match dir.stat(&own) {
                    Ok(f) => f,
                    Err(e) => match &share {
                        Some(sw)
                            if !matches!(
                                e,
                                fsread::ReadError::Moved | fsread::ReadError::Denied
                            ) =>
                        {
                            return Err(sw.read(e));
                        }
                        _ => continue,
                    },
                };
                if !visit(Found::File {
                    name,
                    dir: &dir,
                    file: &own,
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
        let seen = seen(conn, caller, access)?;
        let cx = Ctx {
            conn,
            config: &app.config,
            root_id: app.root_id,
            seen: &seen,
        };
        let opens = open_all(&cx, &form.things)?;
        let (mut files, mut folders, mut bytes, mut left) = (0u64, 0u64, 0u64, 0u64);
        // Only a walk on a share halts here: a cap, or the share stopped answering. The
        // token is refused in its words (file 12 P 7).
        let counted = walk_all(&cx, &opens, &mut |f| {
            match f {
                Found::Folder { .. } => folders += 1,
                Found::File { facts, .. } => {
                    files += 1;
                    bytes += facts.size.max(0) as u64;
                }
                Found::Left(_) | Found::OtherDisk(_) => left += 1,
                Found::Gone(_) => {}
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
            open.retain(|_, t| now - t.made < TOKEN_SECS);
            // At most `MOST_TOKENS` waiting to start, per login (round 1, SHOULD 10).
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
        Ok(Json(json!({
            "token": token, "files": files, "folders": folders, "bytes": bytes,
            "left": left, "words": words, "name": format!("{name}.zip"),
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
        let seen = seen(conn, caller, access)?;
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
    let name = ticket.name.clone();
    let things = ticket.things;
    let zip_job = move || {
        let slot = slot;
        let out = (|| -> anyhow::Result<()> {
            let conn = crate::db::open(&app.config.db_path())?;
            let seen = seen(&conn, caller, access).map_err(|_| anyhow::anyhow!("not known"))?;
            let cx = Ctx {
                conn: &conn,
                config: &app.config,
                root_id: app.root_id,
                seen: &seen,
            };
            stream_zip(&cx, &things, &slot, &send)
        })();
        if let Err(e) = out {
            let _ = send.try_send(Err(std::io::Error::other(e.to_string())));
        }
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
    let mut response = Response::new(Body::from_stream(Chunks(receive)));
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
    view::hand_over(send, Ok(bytes), &slot.cut, view::STALL)
}

fn stream_zip(
    cx: &Ctx,
    things: &[RefWire],
    slot: &view::Slot,
    send: &tokio::sync::mpsc::Sender<Result<Vec<u8>, std::io::Error>>,
) -> anyhow::Result<()> {
    let opens = open_all(cx, things).map_err(|_| anyhow::anyhow!("{NOT_SHOWN}"))?;
    let mut zip = Zip::default();
    let mut changed: Vec<String> = Vec::new();
    let mut gone: Vec<String> = Vec::new();
    let mut left: Vec<String> = Vec::new();
    let mut online: Vec<String> = Vec::new();
    let mut entries = 0u64;
    let mut bytes = 0u64;
    let mut full = false;
    let mut tops: HashSet<String> = HashSet::new();
    let mut long: Vec<String> = Vec::new();
    let mut other_disk: Vec<String> = Vec::new();
    let mut buf = vec![0u8; BLOCK];
    let walked = walk_all(cx, &opens, &mut |f| {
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
                    tops.insert(name.clone());
                }
                entries += 1;
                zip.folder(name.as_bytes(), mtime);
            }
            Found::File {
                name,
                dir,
                file,
                facts,
            } => {
                if !name.contains('/') {
                    tops.insert(name.clone());
                }
                let view = match dir.open_for_view(file) {
                    Ok(view) => view,
                    // A share that stopped answering ends the zip at once; its slot goes back.
                    Err(e @ (fsread::ReadError::Stuck | fsread::ReadError::Busy)) => {
                        return Err(Halt(format!("a file could not be read: {e}")));
                    }
                    // Online only, or it cannot be told: never its zeros.
                    Err(fsread::ReadError::Other(c)) if crate::online::words_of(c).is_some() => {
                        online.push(name);
                        return Ok(true);
                    }
                    Err(_) => {
                        gone.push(name);
                        return Ok(true);
                    }
                };
                entries += 1;
                // Never more than the size it had when opened (round 1, MUST 6): a file that
                // grows is listed as changed, and one that never stops growing still ends.
                let most = view.facts.size.max(0) as u64;
                zip.begin_file(name.as_bytes(), view.facts.mtime_ns, most);
                let mut at = 0u64;
                while at < most {
                    let want = ((most - at) as usize).min(buf.len());
                    let got = view
                        .read_at(at, &mut buf[..want])
                        .map_err(|e| Halt(format!("a file could not be read: {e}")))?;
                    if got == 0 {
                        break;
                    }
                    zip.data(&buf[..got]);
                    at += got as u64;
                    bytes += got as u64;
                    if !flush(&mut zip, slot, send) {
                        return Err(Halt("the person left, or the stream was cut".into()));
                    }
                }
                zip.end_file();
                let now = dir.stat(file).ok();
                let same = now.is_some_and(|n| n.same_file(&view.facts))
                    && at == view.facts.size.max(0) as u64
                    && view.facts.same_file(&facts);
                if !same {
                    changed.push(name);
                }
            }
            Found::Left(p) => left.push(p),
            Found::OtherDisk(p) => other_disk.push(p),
            Found::Gone(p) => gone.push(p),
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
        && left.is_empty()
        && long.is_empty()
        && other_disk.is_empty()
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
                "Files that were gone when their turn came (not in the zip):",
                &gone,
            ),
            (
                "Files that are online only, or of which TidyDrive cannot tell whether they are on this drive (not in the zip):",
                &online,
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

/// The blocks of the zip as they are made, for the answer's body.
struct Chunks(tokio::sync::mpsc::Receiver<Result<Vec<u8>, std::io::Error>>);

impl futures_core::Stream for Chunks {
    type Item = Result<Vec<u8>, std::io::Error>;
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

/// How long a token lives, for the page's words.
pub fn token_life() -> Duration {
    Duration::from_secs(TOKEN_SECS as u64)
}
