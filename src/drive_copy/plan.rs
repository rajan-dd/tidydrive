//! Copy to Archive, the Plan: where the copy goes and whether the Archive has room, and the
//! press of the button.

use super::landing::Landing;
use super::*;

/// The day in the owner's clock, for the folder name: "2026-12-10".
pub(super) fn day(engine: &Engine, at: i64) -> String {
    let off = engine.config.safety.day_offset().unwrap_or(0) as i64;
    chrono::DateTime::from_timestamp(at + off, 0)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

/// What the drive holds, as its helper says: the used space, or size less free.
pub(super) fn used_on(part: &Value) -> Option<i64> {
    part["used"].as_i64().or_else(|| {
        let size = part["size"].as_i64()?;
        let free = part["free"].as_i64()?;
        Some((size - free).max(0))
    })
}

/// A folder picked for Copy to Archive (04 F): an Archive folder by its index id, and new
/// folders to make below it when the copy starts (hex names, at most 8).
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct Into {
    pub dir: i64,
    #[serde(default)]
    pub new: Vec<String>,
}

/// What a person asks of a Copy to Archive besides the drive: a picked folder, a choice of what
/// to copy, and who they are for the checks.
pub struct CopyAsk<'a> {
    pub into: Option<&'a Into>,
    pub pick: Option<&'a Pick>,
    pub seen: &'a Seen,
    pub root_id: i64,
    /// "Files the Archive already has": shown as second names (true) or left out (false). None
    /// takes this person's last choice, else second names (file 15 D, backlog 17 item 2).
    pub names: Option<bool>,
}

/// New folders picked under the Archive folder: at most this many levels.
pub const MOST_NEW: usize = 8;

/// Whether this person may have a copy land in `path` (see `Landing::target`).
fn may_copy_into(
    conn: &Connection,
    engine: &Engine,
    seen: &Seen,
    path: &[u8],
    dated: bool,
) -> Result<()> {
    Landing::load(conn, engine, seen)?.target(path, dated)
}

/// The picked target: the Archive folder's path and the new names below it, each checked.
fn picked_target(
    conn: &Connection,
    engine: &Engine,
    ask: &CopyAsk,
    into: &Into,
) -> Result<(Vec<u8>, Vec<String>)> {
    if into.new.len() > MOST_NEW {
        return refuse(format!("At most {MOST_NEW} new folders at once."));
    }
    let cx = crate::places::Ctx {
        conn,
        config: &engine.config,
        root_id: ask.root_id,
        seen: ask.seen,
    };
    let r = crate::places::Ref::Id {
        place: crate::places::Place::Archive,
        file: false,
        id: into.dir,
    };
    let open = crate::places::resolve(&cx, &r, crate::places::Need::See)?;
    let mut path = open.path.clone();
    let mut new = Vec::new();
    for hex_name in &into.new {
        let name =
            hex::decode(hex_name).map_err(|_| Refusal::new("That folder name cannot be read."))?;
        crate::places::check_name(&name, crate::places::FsKind::Archive)?;
        path = crate::paths::join(&path, &name);
        new.push(name);
    }
    may_copy_into(conn, engine, ask.seen, &path, false)?;
    // The first new name is made in a folder that exists; the ones below it in folders that
    // do not exist yet, so only the first can meet a name that is there already (05 section 0:
    // "(new folder)" is said only of a folder that is not there).
    if let (Some(first), crate::places::Thing::Folder(dir)) = (new.first(), &open.thing) {
        crate::places::name_is_free(dir, first)?;
    }
    Ok((path, new.iter().map(|n| lossy(n)).collect()))
}

/// Where a copy goes when nobody picked a folder (ruling N1): for the owner, and for a family
/// member with no folder of their own, Drives/<drive>/<day>; for a family member with one
/// folder, "<their folder>/From <drive> <day>"; with several, they must pick one.
pub(super) fn default_target(seen: &Seen, dated: &str, label: &str, day: &str) -> Result<Vec<u8>> {
    if seen.access != crate::web_safe::Access::Family || seen.own.is_empty() {
        return Ok(dated.as_bytes().to_vec());
    }
    match seen.own.as_slice() {
        [own] => Ok(crate::paths::join(
            own,
            format!("From {} {day}", folder_name(label)).as_bytes(),
        )),
        _ => refuse("Pick one of your folders for the copy: Change (Alt+E)."),
    }
}

/// The folder picked for this drive last time, while it still exists and the person may use it.
fn last_target(conn: &Connection, engine: &Engine, ask: &CopyAsk, key: &str) -> Result<Value> {
    let Some(hex_path) = db::setting(conn, &format!("drive_target:{key}"))? else {
        return Ok(Value::Null);
    };
    let Ok(path) = hex::decode(hex_path) else {
        return Ok(Value::Null);
    };
    let Some(dir) = db::dir_at(conn, ask.root_id, &path)? else {
        return Ok(Value::Null);
    };
    if may_copy_into(conn, engine, ask.seen, &path, false).is_err() {
        return Ok(Value::Null);
    }
    Ok(json!({"dir": dir, "shown": shown_path(engine, &path, &[])}))
}

/// "Archive > Photos > Trip 2019 (new folder)".
fn shown_path(engine: &Engine, path: &[u8], new: &[String]) -> String {
    let mut parts = vec![engine.config.root.name.clone()];
    let names: Vec<String> = split_all(path).iter().map(|n| lossy(n)).collect();
    let first_new = names.len() - new.len();
    for (i, n) in names.into_iter().enumerate() {
        parts.push(if i >= first_new {
            format!("{n} (new folder)")
        } else {
            n
        });
    }
    parts.join(" > ")
}

/// Files, bytes, what the copy leaves out (in neither), and the words of a partial count.
type LiveCount = (i64, i64, Away, Option<String>);

/// Files a copy leaves out: online only, and those of which that cannot be read.
#[derive(Default, Clone, Copy)]
struct Away {
    online: i64,
    unread: i64,
}

/// The files of a drive a choice holds, counted live from the drive's top (no scan needed), by
/// the same rules as the list a copy makes (`list_into`): the system folders at the top are
/// passed by, links and special files are not files, and a file with a name kept for TidyDrive
/// counts as the copy counts it. A folder that cannot be read whole is not guessed at: the
/// person is asked to scan first. One count per drive at a time (security review 2b #4).
/// On a share, a count that meets a whole-walk cap (20,000 folders, 200,000 names) ends there
/// and gives the Plan's words that it is partial (planning's ruling on round 1 question 1, (b)).
fn chosen_live(
    conn: &Connection,
    engine: &Engine,
    key: &str,
    who: &str,
    path: &str,
    chosen: &pick::Chosen,
) -> Result<LiveCount> {
    use crate::fsread::{Kind as K, ReadError};
    use crate::online::Here;
    let counting = Counting::start(key, who)?;
    // A share: its top through the share's own opening, every read within its limits, and the
    // caps of a walk on a share (file 12 P 6, 7). Nothing is guessed when a read fails.
    let share = match key.strip_prefix("share:") {
        Some(k) => Some(crate::shares::find(conn, &engine.config, k)?),
        None => None,
    };
    let whole = |e: Option<ReadError>| -> Result<LiveCount> {
        match (&share, e) {
            (Some(s), Some(e @ (ReadError::Stuck | ReadError::Busy | ReadError::Other(_)))) => {
                Err(crate::shares::read_refusal(&s.name, e))
            }
            (Some(_), _) => refuse(
                "A folder on the share cannot be read whole, so what is chosen cannot be counted.",
            ),
            (None, _) => refuse(
                "A folder on the drive cannot be read whole, so what is chosen cannot be counted. Scan it first.",
            ),
        }
    };
    let top = match &share {
        Some(s) => crate::shares::open_top(&engine.config, s)?,
        None => crate::drives::open_top(&engine.config, path)?.0,
    };
    // Below a folder: the names to walk into, each with its path from the top and its depth.
    type Todo = crate::below::Below<crate::fsread::Folder, (Vec<u8>, Vec<u8>, usize)>;
    let mut todo = Todo::default();
    let (mut files, mut bytes, mut seen, mut folders) = (0i64, 0i64, 0usize, 0usize);
    let mut away = Away::default();
    // A whole-walk cap met on a share: the folder it was met at and every folder still to look
    // at are not looked at; the Plan says so.
    let partial = |at: Vec<u8>, cap: crate::shares::Cap, todo: Todo| {
        let mut unlooked: Vec<Vec<u8>> = std::iter::once(at.clone())
            .chain(todo.rest().map(|(_, rel, _)| rel))
            .collect();
        unlooked.sort();
        crate::shares::plan_partial_words(&at, cap, &unlooked)
    };
    // Folders passed by as too deep: named in the Plan, as the copy names them (planning, 20 Dec
    // 12:32, ruling 2, in place of question 5's refusal).
    let mut deep: Vec<Vec<u8>> = Vec::new();
    let with_deep = |words: String, deep: &[Vec<u8>]| {
        if deep.is_empty() {
            words
        } else {
            format!("{words} {}", crate::shares::plan_deep_words(deep, false))
        }
    };
    // The device of the share: another disk mounted inside it is not part of it (MUST i).
    let dev = share.as_ref().and_then(|s| s.dev_number());
    // Whether a name read just before is not in its folder any more: taken away meanwhile, it
    // holds nothing. The copy makes a list of its own, so nothing of it is ever said to be copied.
    let gone = |up: &crate::fsread::Folder, name: &[u8], e: &ReadError| {
        let names = || crate::shares::busy_retry(|| up.names_up_to(crate::places::MOST_NAMES));
        matches!(e, ReadError::Moved)
            && matches!(names(), Ok(Some(now)) if !now.iter().any(|(n, _)| n == name))
    };
    // The folder to look at next: the top, then what waits, first by name first.
    let mut next = Some((None, Vec::<u8>::new(), 0usize));
    while let Some((up, at, depth)) = next.take().or_else(|| {
        let (up, (name, rel, depth)) = todo.pop()?;
        Some((Some((up, name)), rel, depth))
    }) {
        // Stop pressed on the page: the count ends within one read (planning, question 1).
        if counting.stop_asked() {
            return refuse("The count was stopped. Nothing was planned or copied.");
        }
        // As the copy's walk counts (scan::list_share_into; planning CD.4): a folder passed by
        // as too deep is not counted toward the folder cap, so the Plan and the copy meet the
        // cap at the same folder.
        if share.is_some() && depth > crate::shares::caps().depth {
            deep.push(at);
            continue;
        }
        folders += 1;
        counting.folders(folders);
        if share.is_some()
            && let Some(cap) = crate::shares::caps().folder(depth, folders)
        {
            return Ok((
                files,
                bytes,
                away,
                Some(with_deep(partial(at, cap, todo), &deep)),
            ));
        }
        // Opened only now, from its parent, never through a link. On a share the device is asked
        // again at the opening, as the copy's walk does: a disk may have been mounted there
        // since the name was looked at.
        let dir = match up {
            None => top.clone(),
            Some((up, name)) => {
                crate::safe::failpoint::slow("plan_count_folder");
                let opened = crate::shares::busy_retry(|| match dev {
                    Some(dev) => up.open_below(std::slice::from_ref(&name), dev),
                    None => up.open_folder(&name),
                });
                match opened {
                    Ok(dir) => dir,
                    Err(ReadError::Other(c)) if c == rustix::io::Errno::XDEV.raw_os_error() => {
                        continue;
                    }
                    Err(e) if gone(&up, &name, &e) => continue,
                    Err(e) => return whole(Some(e)),
                }
            }
        };
        let names = match crate::shares::busy_retry(|| dir.names_up_to(crate::places::MOST_NAMES)) {
            Ok(Some(names)) => names,
            Ok(None) => return whole(None),
            Err(e) => return whole(Some(e)),
        };
        // Every name of the folder looked at in one read (on a share: one thread, within the
        // limit of a listing; code round 1, SHOULD 6).
        // Every name counts toward the name cap, the ones passed by too, as in the copy's walk
        // (planning CD.4).
        seen += names.len();
        let mut names: Vec<Vec<u8>> = names
            .into_iter()
            .map(|(n, _)| n)
            .filter(|n| {
                if share.is_some() {
                    !crate::drives::share_passed_by(&at, n)
                } else {
                    !crate::drives::passed_by(&at, n)
                }
            })
            .collect();
        // On a share in name order, as the copy's walk goes.
        if share.is_some() {
            names.sort();
        }
        if share.is_some() && seen > crate::shares::caps().names {
            return Ok((
                files,
                bytes,
                away,
                Some(with_deep(
                    partial(at, crate::shares::Cap::Names, todo),
                    &deep,
                )),
            ));
        }
        let looked = match crate::shares::busy_retry(|| dir.look_many(names.clone())) {
            Ok(l) => l,
            Err(e) => return whole(Some(e)),
        };
        let mut below = Vec::new();
        for (name, f) in looked {
            if seen > 2_000_000 {
                return refuse("The drive holds too much to count what is chosen. Scan it first.");
            }
            let rel = crate::paths::join(&at, &name);
            let (f, here) = match f {
                Ok(f) => f,
                Err(e) if gone(&dir, &name, &e) => continue,
                Err(e) => return whole(Some(e)),
            };
            match f.kind {
                // Left out by the copy, so not counted as something it brings.
                K::File if chosen.holds(&rel) => match here {
                    Here::No => away.online += 1,
                    Here::Unsure | Here::Packed | Here::Fails(_) => away.unread += 1,
                    Here::Yes => {
                        files += 1;
                        bytes += f.size;
                        counting.files(files);
                    }
                },
                K::Folder if dev.is_some_and(|d| d != f.dev) => {}
                K::Folder if chosen.may_hold_below(&rel) => below.push((name, rel, depth + 1)),
                _ => {}
            }
        }
        // The first by name is looked at first.
        todo.add(dir, below);
    }
    if let Some(first) = deep.first() {
        // Nothing at all could be planned: refused, nothing starts.
        if files == 0 {
            return refuse(crate::shares::plan_cap_words(
                first,
                crate::shares::Cap::Depth,
            ));
        }
        deep.sort();
        return Ok((
            files,
            bytes,
            away,
            Some(crate::shares::plan_deep_words(&deep, true)),
        ));
    }
    Ok((files, bytes, away, None))
}

/// The drives whose choice is being counted now: one count per drive at a time, so many Plans
/// at once cannot tie up the server or read one drive many times over. Each says how far it
/// got, and a count on a share can be stopped from the page (planning, round 1 question 1).
static COUNTING: std::sync::Mutex<Vec<std::sync::Arc<CountNow>>> =
    std::sync::Mutex::new(Vec::new());

struct CountNow {
    key: String,
    /// Who counts (`Who::key`): the owner sees and stops every count, others their own.
    who: String,
    folders: std::sync::atomic::AtomicI64,
    files: std::sync::atomic::AtomicI64,
    stop: std::sync::atomic::AtomicBool,
}

struct Counting(std::sync::Arc<CountNow>);

impl Counting {
    fn start(key: &str, who: &str) -> Result<Counting> {
        let mut now = COUNTING.lock().unwrap_or_else(|e| e.into_inner());
        if now.iter().any(|c| c.key == key) {
            return refuse(
                "TidyDrive is counting what is chosen on this drive already. Try again in a moment.",
            );
        }
        let c = std::sync::Arc::new(CountNow {
            key: key.to_string(),
            who: who.to_string(),
            folders: 0.into(),
            files: 0.into(),
            stop: false.into(),
        });
        now.push(c.clone());
        Ok(Counting(c))
    }

    fn folders(&self, n: usize) {
        self.0
            .folders
            .store(n as i64, std::sync::atomic::Ordering::Relaxed);
    }

    fn files(&self, n: i64) {
        self.0.files.store(n, std::sync::atomic::Ordering::Relaxed);
    }

    fn stop_asked(&self) -> bool {
        self.0.stop.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for Counting {
    fn drop(&mut self) {
        let mut now = COUNTING.lock().unwrap_or_else(|e| e.into_inner());
        now.retain(|c| !std::sync::Arc::ptr_eq(c, &self.0));
    }
}

/// The counts of Plans on shares running now, as this person may see them: the owner every
/// one, others their own. `[{"part", "folders", "files"}]`.
pub fn counting_now(who: &Who) -> Value {
    let now = COUNTING.lock().unwrap_or_else(|e| e.into_inner());
    Value::Array(
        now.iter()
            .filter(|c| c.key.starts_with("share:") && (who.is_owner() || c.who == who.key()))
            .map(|c| {
                json!({
                    "part": c.key,
                    "folders": c.folders.load(std::sync::atomic::Ordering::Relaxed),
                    "files": c.files.load(std::sync::atomic::Ordering::Relaxed),
                })
            })
            .collect(),
    )
}

/// Stop pressed while a Plan counts what is chosen on a share: the count ends at its next
/// folder. True when one was asked to stop.
pub fn stop_counting(key: &str, who: &Who) -> bool {
    if !key.starts_with("share:") {
        return false;
    }
    let now = COUNTING.lock().unwrap_or_else(|e| e.into_inner());
    let mut any = false;
    for c in now
        .iter()
        .filter(|c| c.key == key && (who.is_owner() || c.who == who.key()))
    {
        c.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        any = true;
    }
    any
}

/// A Plan for Copy to Archive. Nothing is copied yet. With a finished scan it says how much is
/// new; without one, the Archive must have room for everything the drive holds (or what is
/// chosen of it). A picked folder (`into`) replaces the dated one; new folders in it are made
/// only when the copy starts. A choice (`pick`) copies only what it holds.
pub fn plan_copy(
    conn: &Connection,
    engine: &Engine,
    who: &Who,
    part: &Value,
    ask: &CopyAsk,
) -> Result<Value> {
    let key = part_key(part);
    let config = &engine.config;
    // A Windows share: never "scanned" (nothing of a share is trusted from before, file 12
    // P 9), counted live, and the device of its mount kept with the Plan (MUST i).
    let share = key.starts_with("share:");
    if busy_on(conn, std::slice::from_ref(&key))?.is_some() {
        return refuse(if share {
            "TidyDrive is busy with this share already."
        } else {
            "TidyDrive is busy with this drive already."
        });
    }
    let path = part["path"].as_str().unwrap_or("").to_string();
    if path.is_empty() {
        return refuse("This drive is not open, so nothing can be copied from it.");
    }
    // The newest scan that finished counts; a copy of the whole drive that finished is as good
    // as one. The list a copy of a choice made is not one (design review 2b #2).
    type Figures = (i64, i64, i64, i64, i64, i64, i64);
    let fit = if share {
        None
    } else {
        crate::drives::mark::fitting_scan(conn, part)?
    };
    let scan: Option<(Figures, Checked)> = if share {
        None
    } else {
        conn.query_row(
            "SELECT id,new_files,new_bytes,have_files,have_bytes,empty_files,unread,
                    proved AND mark IS NOT NULL,coalesce(finished,created),left_n,left_names,created
               FROM drive_scans WHERE id=?1",
            [fit],
            |r| {
                let figures = (
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                );
                let checked = Checked {
                    // TidyDrive's own change on the drive since then: the files are matched
                    // again, as after a scan by an earlier version.
                    proved: r.get(7)? && !crate::drives::changed_since(conn, &key, r.get(11)?)?,
                    at: r.get(8)?,
                    left: r.get(9)?,
                    names: serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default(),
                };
                Ok((figures, checked))
            },
        )
        .optional()?
    };
    let scanned = scan.is_some();
    // Files of the drive may not show: now, or when it was scanned. Never said of a share, which
    // the computer that shares it reads.
    let miss: String = if share {
        String::new()
    } else {
        let kept: Option<Option<String>> = conn
            .query_row(
                "SELECT incomplete FROM drive_scans WHERE id=?1",
                [fit],
                |r| r.get(0),
            )
            .optional()?;
        match (crate::drives::may_miss(part), kept) {
            ("", Some(kept)) => crate::drives::missed(kept, part),
            (now, _) => now.to_string(),
        }
    };
    let mut online = match &scan {
        Some((f, _)) => {
            conn.query_row("SELECT online FROM drive_scans WHERE id=?1", [f.0], |r| {
                r.get::<_, i64>(0)
            })?
        }
        None => 0,
    };
    let (scan, checked) = scan.unzip();
    let checked = checked.unwrap_or_default();
    let (
        scan_id,
        mut new_files,
        mut new_bytes,
        mut have_files,
        mut have_bytes,
        mut empty,
        mut unread,
    ) = scan.unwrap_or((0, 0, 0, 0, 0, 0, 0));
    let chosen = ask.pick.map(|p| p.read()).transpose()?;
    let mut chosen_files = None;
    // Ticked things of which the last scan has nothing: they may be newer than it.
    let mut not_seen: Vec<Vec<u8>> = Vec::new();
    // A count on a share that met a whole-walk cap: the Plan says it is partial, and why.
    let mut partial: Option<String> = None;
    if let Some(c) = &chosen {
        if scanned {
            // The scan's figures for the chosen part only.
            (new_files, new_bytes, have_files, have_bytes, empty) = (0, 0, 0, 0, 0);
            online = 0;
            // What could not be read of the chosen part: a folder on the way to a tick too.
            unread = 0;
            let mut found: Vec<Vec<u8>> = Vec::new();
            let mut stmt = conn.prepare("SELECT rel,size,state FROM drive_files WHERE scan=?1")?;
            let mut rows = stmt.query([scan_id])?;
            let (mut n, mut b) = (0, 0);
            while let Some(r) = rows.next()? {
                let rel: Vec<u8> = r.get(0)?;
                let size: i64 = r.get(1)?;
                let state: String = r.get(2)?;
                if state == crate::drives::scan::UNREAD && c.may_hold_below(&rel) {
                    unread += 1;
                    found.push(rel);
                    continue;
                }
                if !c.holds(&rel) {
                    continue;
                }
                found.push(rel);
                if state == crate::drives::scan::ONLINE {
                    online += 1;
                    continue;
                }
                n += 1;
                b += size;
                match state.as_str() {
                    "have" | "copied" => {
                        have_files += 1;
                        have_bytes += size;
                    }
                    "empty" => empty += 1,
                    _ => {
                        new_files += 1;
                        new_bytes += size;
                    }
                }
            }
            not_seen = c.ticks_without(found.iter().map(Vec::as_slice));
            chosen_files = Some((n, b));
        } else {
            let (n, b, away, words) = chosen_live(conn, engine, &key, &who.key(), &path, c)?;
            chosen_files = Some((n, b));
            online = away.online;
            unread = away.unread;
            partial = words;
        }
        if chosen_files.is_some_and(|(n, _)| n == 0) && online > 0 {
            // A count that met a cap did not see all of it: its words stay.
            return refuse(format!(
                "What you chose is online only, not on this {}: only the names are here (OneDrive does this). Nothing can be copied.{}{}",
                if share { "share" } else { "drive" },
                if partial.is_some() { " " } else { "" },
                partial.unwrap_or_default()
            ));
        }
        if chosen_files.is_some_and(|(n, _)| n == 0) && unread > 0 && !scanned {
            return refuse(format!(
                "What you chose cannot be read on this {}, so nothing can be copied.",
                if share { "share" } else { "drive" }
            ));
        }
        // What the last scan could not read may be readable now: the copy looks at it again.
        if chosen_files.is_some_and(|(n, _)| n == 0) && !(scanned && unread > 0) {
            return refuse(
                "Nothing is chosen that can be copied. Tick at least one file or folder.",
            );
        }
    }
    let used = used_on(part);
    // The most the Archive may have to take: what is new, or without a scan the whole drive
    // (or all of what is chosen).
    let need = if scanned {
        new_bytes
    } else if let Some((_, b)) = chosen_files {
        b
    } else {
        used.unwrap_or(0)
    };
    let label = shown_name(part);
    let now = engine.now();
    let base = format!(
        "{}/{}/{}",
        config.drives.folder,
        folder_name(&label),
        day(engine, now)
    );
    let root = engine.root()?;
    let (target, target_new, picked): (Vec<u8>, Vec<String>, bool) = match ask.into {
        Some(into) => {
            let (path, new) = picked_target(conn, engine, ask, into)?;
            (path, new, true)
        }
        None => {
            let base = default_target(ask.seen, &base, &label, &day(engine, now))?;
            // The " (2)" rule is the default folder's only.
            let target = own_folder(conn, &root, &base, 0)?;
            may_copy_into(conn, engine, ask.seen, &target, true)?;
            (target, Vec::new(), false)
        }
    };
    let free = free_space(&root).unwrap_or(i64::MAX);
    // File 15 D as changed by backlog 17 item 2: second names by default for every copy from
    // outside, into a folder it makes and into a folder that is there alike: left out, the files
    // both folders hold would no longer link the new one to the older one. The person's own last
    // choice wins, and this one place decides it: a Plan asked without a choice comes with it.
    // Family only into their own folders (E6).
    let names_allowed = ask.seen.is_owner()
        || (ask.seen.access == crate::web_safe::Access::Family
            && ask
                .seen
                .own
                .iter()
                .any(|o| crate::paths::within(&target, o))
            && !ask.seen.hidden_for_me(&target));
    let names_last = db::setting(conn, &names_key(&who.key()))?.map(|v| v == "1");
    let names = names_allowed && ask.names.or(names_last).unwrap_or(true);
    conn.execute(
        "DELETE FROM drive_copies WHERE drive=?1 AND state='planned'",
        [&key],
    )?;
    conn.execute(
        "INSERT INTO drive_copies(scan,drive,part,label,path,who,who_key,state,target,created,files,bytes,picked,pick,
                                  target_dir,target_new,names,source_dev,source_mnt,mark)
         VALUES(?1,?2,?3,?4,?5,?6,?7,'planned',?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
        params![
            scan_id,
            key,
            part["id"].as_str().unwrap_or(""),
            label,
            path,
            who.name(&config.safety.owner_name),
            who.key(),
            target,
            now,
            new_files,
            need,
            picked,
            ask.pick.map(serde_json::to_string).transpose()?,
            // The picked folder by its index id, so the copy finds it again when it starts,
            // also after a rename (3a must-fix b); the new folders below it by their names.
            ask.into.map(|i| i.dir),
            ask.into.map(|i| serde_json::to_string(&i.new)).transpose()?,
            names,
            part["devNumber"].as_i64().filter(|_| share),
            part["mountId"].as_i64().filter(|_| share),
            crate::drives::mark::of(part).filter(|_| !share)
        ],
    )?;
    let id = conn.last_insert_rowid();
    let enough = free >= need.saturating_add(KEEP_FREE);
    let mut lines = if scanned {
        let mut lines = vec![
            format!(
                "{} new · {} · will be copied",
                count(new_files, "file", "files"),
                size_words(new_bytes)
            ),
            if !checked.proved {
                format!(
                    "{} matched the Archive at the last check · each is read again before it is left out",
                    count(have_files, "file", "files")
                )
            } else if names {
                format!(
                    "{} already in the Archive · shown here as second names (no extra space)",
                    count(have_files, "file", "files")
                )
            } else {
                format!(
                    "{} already in the Archive · skipped",
                    count(have_files, "file", "files")
                )
            },
        ];
        if empty > 0 {
            lines.push(format!(
                "{} empty · skipped, as they hold nothing",
                count(empty, "file", "files")
            ));
        }
        if unread > 0 {
            lines.push(format!(
                "{} could not be read on the drive · left out",
                count(unread, "file or folder", "files or folders")
            ));
        }
        lines
    } else if share && chosen_files.is_none() {
        vec![
            "Each file is read once: new ones are copied, ones the Archive has are skipped".into(),
            format!(
                "The share is listed when the copy starts, and the room it needs is checked then; the Archive has {} free",
                size_words(free)
            ),
            "Nothing on the share is changed".into(),
        ]
    } else {
        vec![
            "Each file is read once: new ones are copied, ones the Archive has are skipped".into(),
            format!(
                "{} {}; the Archive has {} free",
                if chosen_files.is_some() {
                    "What you chose holds"
                } else {
                    "The drive holds"
                },
                size_words(need),
                size_words(free)
            ),
        ]
    };
    if let Some((n, b)) = chosen_files {
        lines.insert(
            0,
            format!("Chosen: {} · {}", count(n, "file", "files"), size_words(b)),
        );
    }
    if online > 0 {
        lines.push(format!(
            "{} online only, not on this {} · left out",
            count(online, "file is", "files are"),
            if share { "share" } else { "drive" }
        ));
    }
    if unread > 0 && !scanned {
        lines.push(format!(
            "{} cannot be read here · left out",
            count(unread, "file", "files")
        ));
    }
    if !not_seen.is_empty() {
        lines.push(format!(
            "{} you ticked {} not in the last check: {} · looked for when the copy starts",
            count(not_seen.len() as i64, "thing", "things"),
            if not_seen.len() == 1 { "was" } else { "were" },
            crate::shares::first_names(&not_seen)
        ));
    }
    if share {
        lines.push(crate::online::PLAN_SHARE.into());
    }
    if !miss.is_empty() {
        lines.push(crate::drives::plan_words(&miss, part).to_string());
    }
    let problem = if !enough && scanned {
        Some(format!(
            "The Archive has {} free; this needs {} and 1 GB to spare.",
            size_words(free),
            size_words(new_bytes)
        ))
    } else if !enough {
        Some(format!(
            "The Archive has {} free, and {} holds {}. Scan it first to see how much of it is new.",
            size_words(free),
            if chosen_files.is_some() {
                "what you chose"
            } else {
                "this drive"
            },
            size_words(need)
        ))
    } else if scanned
        && checked.proved
        && chosen.is_none()
        && new_files + have_files + empty == 0
        && unread == 0
        && online == 0
    {
        // Never "everything is in the Archive": there was nothing to look at.
        Some(format!(
            "The check of {} found no files on this drive, so there is nothing to copy. That does not show that the drive is empty: do not wipe it because of this check.",
            crate::safe::when_words(checked.at)
        ))
    } else if scanned && checked.proved && new_files == 0 && unread == 0 && not_seen.is_empty()
        // Files may be missing from the scan, or not be on the drive: no word that all is there.
        && miss.is_empty() && online == 0
    {
        let others = crate::drives::other_parts(part);
        // A part without a label is not named by the whole drive's words.
        let named = part["label"].as_str().is_some_and(|l| !l.trim().is_empty());
        let on = if named {
            label.as_str()
        } else {
            "this part of the drive"
        };
        Some(checked.nothing_words(chosen.is_some(), have_files, empty, on, others))
    } else {
        None
    };
    Ok(json!({
        "id": id, "target": lossy(&target), "targetShown": shown_path(engine, &target, &target_new),
        "targetNew": target_new, "picked": picked, "lastTarget": last_target(conn, engine, ask, &key)?,
        "chosen": chosen_files.map(|(n, b)| json!({"files": n, "bytes": b})),
        "scanned": scanned, "proved": checked.proved, "checked": scanned.then_some(checked.at),
        "files": new_files, "bytes": new_bytes,
        "have": have_files, "haveBytes": have_bytes, "empty": empty, "unread": unread,
        "used": used, "need": need, "free": free, "enough": enough, "lines": lines,
        "problem": problem, "partial": partial, "online": online,
        "mayMiss": if share { "" } else { crate::drives::plan_words(&miss, part) },
        "names": names, "namesDefault": names_allowed, "namesAllowed": names_allowed,
        "namesLast": names_last,
    }))
}

/// What the figures of a Plan rest on: the last scan of the drive, whether it read the Archive's
/// files to be sure (`proved.rs`), and what it did not list.
#[derive(Default)]
struct Checked {
    proved: bool,
    at: i64,
    /// How many things it did not list; -1 when that is not known.
    left: i64,
    names: Vec<String>,
}

impl Checked {
    /// Said when there is nothing to copy: dated, and "every file" only of what was read and
    /// matched (ruling CL 3): empty files match nothing, and what the scan left out is named.
    /// A choice may hold something left out too, so it is said there as well.
    /// Of a drive with other parts that hold files (`others`), it names the part (`on`), and says
    /// that the others were not looked at.
    fn nothing_words(&self, chosen: bool, have: i64, empty: i64, on: &str, others: i64) -> String {
        let when = crate::safe::when_words(self.at);
        let place = if others > 0 { on } else { "this drive" };
        let of = match (chosen, self.left == 0) {
            (true, true) => "you chose".to_string(),
            (true, false) => "TidyDrive read of what you chose".to_string(),
            (false, true) => format!("on {place}"),
            (false, false) => format!("TidyDrive read on {place}"),
        };
        let mut said = if have == 0 {
            format!("At the check of {when}, no file {of} held anything. Nothing to copy.")
        } else {
            format!(
                "At the check of {when}, every file {of}{} was in the Archive. Nothing to copy.",
                if empty > 0 {
                    " that holds anything"
                } else {
                    ""
                }
            )
        };
        if self.left > 0 {
            let names: Vec<&str> = self.names.iter().take(3).map(String::as_str).collect();
            said.push_str(&format!(
                " {} on this drive not looked at: {}{}.",
                count(self.left, "thing was", "things were"),
                names.join(", "),
                if self.left > 3 { " and more" } else { "" }
            ));
        }
        if others > 0 {
            said.push(' ');
            said.push_str(&crate::drives::others_words(others, "check"));
        }
        said
    }
}

pub(super) fn on_disk(root: &Folder, path: &[u8]) -> bool {
    let (above, name) = split(path);
    root.open_names(&above)
        .ok()
        .and_then(|f| f.stat_maybe(&name).ok().flatten())
        .is_some()
}

/// The folder of a copy that goes into a new one of its own: `target`, or with the next free
/// " (2)". Free: nothing has that name on the disk, and no other copy that was pressed goes
/// there; its folder is made only when its first file arrives (two drives of one name, planned
/// one after the other, have the same folder in both Plans).
fn own_folder(conn: &Connection, root: &Folder, target: &[u8], id: i64) -> Result<Vec<u8>> {
    let free = |path: &[u8]| -> Result<bool> {
        let other: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM drive_copies WHERE target=?1 AND id<>?2
                AND state IN ('waiting','running','stopping'))",
            params![path, id],
            |r| r.get(0),
        )?;
        Ok(!other && !on_disk(root, path))
    };
    let base = without_number(target);
    let (mut at, mut k) = (target.to_vec(), 2);
    while !free(&at)? {
        at = [base, format!(" ({k})").as_bytes()].concat();
        k += 1;
    }
    Ok(at)
}

/// A dated folder's path without its " (2)".
fn without_number(path: &[u8]) -> &[u8] {
    let Some(inner) = path.strip_suffix(b")") else {
        return path;
    };
    match inner.iter().rposition(|b| !b.is_ascii_digit()) {
        Some(at) if at + 1 < inner.len() && inner[..=at].ends_with(b" (") => &inner[..at - 1],
        _ => path,
    }
}

fn other_key(id: i64) -> String {
    format!("drive_copy_other_folder:{id}")
}

/// The copy goes into this folder, not the one its Plan named; kept to be said at its end.
fn go_elsewhere(conn: &Connection, id: i64, target: &[u8]) -> Result<()> {
    set_target(conn, id, target)?;
    db::set_setting(conn, &other_key(id), "1")
}

/// Whether a copy has begun to fill its folder: a file was copied, or the folder there is the very
/// one it made (its device and inode are written down).
pub(super) fn has_begun(conn: &Connection, root: &Folder, id: i64, target: &[u8]) -> Result<bool> {
    let copied: bool = conn.query_row(
        "SELECT copied>0 OR EXISTS(SELECT 1 FROM drive_copy_made WHERE copy=?1)
           FROM drive_copies WHERE id=?1",
        [id],
        |r| r.get(0),
    )?;
    if copied {
        return Ok(true);
    }
    let made: Option<(Option<i64>, Option<i64>)> = conn
        .query_row(
            "SELECT dev,ino FROM drive_copy_folders WHERE copy=?1 AND path=?2",
            params![id, target],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((Some(dev), Some(ino))) = made else {
        return Ok(false);
    };
    Ok(root
        .open_names(&split_all(target))
        .and_then(|f| f.stat_self())
        .is_ok_and(|st| (st.dev, st.ino) == (dev, ino)))
}

/// For a copy into a new folder of its own that has not begun to fill it: the press found it
/// free, but it may be taken since. Never two copies in one folder that each would call its own.
pub(super) fn settle_target(
    conn: &Connection,
    root: &Folder,
    id: i64,
    target: Vec<u8>,
) -> Result<Vec<u8>> {
    let now = own_folder(conn, root, &target, id)?;
    if now != target {
        go_elsewhere(conn, id, &now)?;
    }
    Ok(now)
}

/// Said at the end of a copy whose folder is not the one its Plan named.
pub(super) const OTHER_FOLDER: &str =
    " The folder named in the Plan was taken by then, so this copy has a new folder of its own.";

/// Whether the copy goes into another folder than its Plan named.
pub(super) fn other_folder(conn: &Connection, id: i64) -> Result<bool> {
    Ok(db::setting(conn, &other_key(id))?.is_some())
}

pub(super) fn forget_other_folder(conn: &Connection, id: i64) -> Result<()> {
    conn.execute("DELETE FROM settings WHERE key=?1", [other_key(id)])?;
    Ok(())
}

/// Where a copy that was pressed goes, for the page.
pub struct Started {
    pub target: String,
    /// The folder named in the Plan was taken by then: it is another one.
    pub other_folder: bool,
}

const PLAN_GONE: &str = "That Plan is gone. Make a new one.";

/// The press of Copy to Archive on a Plan, by the person who made the Plan and no one else
/// (ruling M11), so History names who really pressed it. The folder it goes into is checked
/// again here, as the person's rules are now: a folder protected, left alone, hidden or taken
/// away since the Plan is refused (08).
pub fn start_copy(conn: &Connection, engine: &Engine, seen: &Seen, id: i64) -> Result<Started> {
    let who = &seen.who;
    let (state, drive, expires, by, picked, target): (String, String, i64, String, bool, Vec<u8>) =
        conn.query_row(
            "SELECT state,drive,created,who_key,picked,target FROM drive_copies WHERE id=?1",
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| Refusal::new(PLAN_GONE))?;
    if by != who.key() {
        // Another person's answers as a missing one.
        return refuse(PLAN_GONE);
    }
    if state != "planned" {
        return refuse("That Plan was used already.");
    }
    if db::now() - expires > 3600 {
        return refuse("That Plan is more than an hour old. Make a new one.");
    }
    if busy_on(conn, std::slice::from_ref(&drive))?.is_some() {
        return refuse("TidyDrive is busy with this drive already.");
    }
    let planned = target.clone();
    let target = if picked {
        refind_target(conn, engine, id)?
    } else {
        own_folder(conn, &engine.root()?, &target, id)?
    };
    may_copy_into(conn, engine, seen, &target, !picked)?;
    // A delete running into, at or above the folder holds it (3b panel, safety 6).
    if let Some(why) = crate::safe::ops::overlap::delete_holds(conn, std::slice::from_ref(&target))?
    {
        return refuse(why);
    }
    if picked {
        set_target(conn, id, &target)?;
    } else if target != planned {
        go_elsewhere(conn, id, &target)?;
    }
    conn.execute("UPDATE drive_copies SET state='waiting' WHERE id=?1", [id])?;
    // The choice about files the Archive has is offered again to this person (file 15 D).
    let names: bool = conn.query_row("SELECT names FROM drive_copies WHERE id=?1", [id], |r| {
        r.get(0)
    })?;
    for key in [names_key(&who.key()), format!("drive_names:{}", who.key())] {
        db::set_setting(conn, &key, if names { "1" } else { "0" })?;
    }
    // A picked folder is offered again for this drive: "Same folder as last time".
    if picked {
        db::set_setting(
            conn,
            &format!("drive_target:{drive}"),
            &hex::encode(&target),
        )?;
    }
    Ok(Started {
        target: lossy(&target),
        other_folder: other_folder(conn, id)?,
    })
}

/// Where a person's last choice about second names is kept. A key of its own: under the older
/// `drive_names:` a "0" can be the older default of a copy into a folder that was there, which
/// nobody chose, so it is not read any more. It is still written, for the older program.
fn names_key(who: &str) -> String {
    format!("drive_names_chosen:{who}")
}

/// Said when the folder picked for a copy is not there any more when the copy starts.
pub const PICKED_GONE: &str = "The folder picked for this copy is not there any more: it was moved, removed, or renamed outside TidyDrive. Nothing was copied; make a new Plan and pick the folder again.";

/// The folder picked for a copy, found again by its index id (3a must-fix b): where it is now,
/// with the new folders of the Plan below it. A folder renamed or moved by TidyDrive is found
/// at its new place and the copy goes there; one that is gone, or is not where the index has
/// it (removed, or renamed outside TidyDrive before a scan), refuses the copy, so nothing is
/// ever made again at the old path. The caller checks the person on it, then writes it down
/// (`set_target`) before anything is made.
pub(super) fn refind_target(conn: &Connection, engine: &Engine, id: i64) -> Result<Vec<u8>> {
    let (dir, new, root_id): (Option<i64>, Option<String>, i64) = conn.query_row(
        "SELECT target_dir,target_new,(SELECT id FROM roots LIMIT 1) FROM drive_copies WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    // A copy planned before this version wrote no id: it keeps its path.
    let Some(dir) = dir else {
        return Ok(
            conn.query_row("SELECT target FROM drive_copies WHERE id=?1", [id], |r| {
                r.get(0)
            })?,
        );
    };
    // Only where the folder is now is asked here, as the owner sees it; whether this person
    // may copy there is the one rule of `Landing::target`, asked right after.
    let everyone = Seen::of(conn, Who::Owner, crate::web_safe::Access::Owner)?;
    let cx = crate::places::Ctx {
        conn,
        config: &engine.config,
        root_id,
        seen: &everyone,
    };
    let r = crate::places::Ref::Id {
        place: crate::places::Place::Archive,
        file: false,
        id: dir,
    };
    let open = match crate::places::resolve(&cx, &r, crate::places::Need::See) {
        Ok(open) => open,
        Err(e) => match e.downcast::<Refusal>() {
            Ok(_) => return refuse(PICKED_GONE),
            Err(e) => return Err(e),
        },
    };
    if crate::safe::mirror::in_bin_paths(conn, &engine.config.root.path)?.contains(&open.path) {
        return refuse(PICKED_GONE);
    }
    let mut path = open.path;
    let names: Vec<String> = new
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or_default();
    for hex_name in names {
        let name =
            hex::decode(hex_name).map_err(|_| Refusal::new("That folder name cannot be read."))?;
        path = crate::paths::join(&path, &name);
    }
    Ok(path)
}

/// Writes down where a copy goes now, once the person's rule allowed it (security review 3a
/// MUST 2: nothing is written before that check, so a refused place is never kept).
pub(super) fn set_target(conn: &Connection, id: i64, path: &[u8]) -> Result<()> {
    conn.execute(
        "UPDATE drive_copies SET target=?2 WHERE id=?1",
        params![id, path],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web_safe::Access;

    fn family(own: &[&str]) -> Seen {
        let own: Vec<Vec<u8>> = own.iter().map(|o| o.as_bytes().to_vec()).collect();
        Seen {
            scope: crate::rollup::scope_from(&own, &[]),
            who: Who::Family {
                id: 7,
                name: "Asha".into(),
                folders: own.clone(),
            },
            access: Access::Family,
            own,
            shared: Vec::new(),
            hidden: Vec::new(),
        }
    }

    #[test]
    fn a_number_at_the_end_of_a_dated_folder_is_taken_off() {
        for (path, base) in [
            ("Drives/Cam/2026-12-25 (2)", "Drives/Cam/2026-12-25"),
            ("Drives/Cam/2026-12-25 (13)", "Drives/Cam/2026-12-25"),
            ("Drives/Cam (2)/2026-12-25", "Drives/Cam (2)/2026-12-25"),
            ("Drives/Cam/2026-12-25", "Drives/Cam/2026-12-25"),
            ("a ()", "a ()"),
            ("a(2)", "a(2)"),
            (")", ")"),
            ("2)", "2)"),
        ] {
            assert_eq!(without_number(path.as_bytes()), base.as_bytes(), "{path}");
        }
    }

    /// Ruling N1: where a copy goes when nobody picked a folder.
    #[test]
    fn the_default_folder_follows_the_person() {
        let dated = "Drives/Test Drive/2026-12-11";
        let at = |seen: &Seen| default_target(seen, dated, "Test Drive", "2026-12-11");
        assert_eq!(at(&family(&[])).unwrap(), dated.as_bytes());
        assert_eq!(
            at(&family(&["Kids/Asha"])).unwrap(),
            b"Kids/Asha/From Test Drive 2026-12-11"
        );
        assert!(at(&family(&["Kids/Asha", "Kids/Ravi"])).is_err());
        let mut owner = family(&[]);
        owner.access = Access::Owner;
        owner.who = Who::Owner;
        assert_eq!(at(&owner).unwrap(), dated.as_bytes());
    }
}
