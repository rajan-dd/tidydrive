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
    /// "Files the Archive already has": shown as second names (true) or left out (false,
    /// today's way). None, from a caller that does not ask, leaves them out (file 15 D).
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

/// The files of a drive a choice holds, counted live from the drive's top (no scan needed), by
/// the same rules as the list a copy makes (`list_into`): the system folders at the top are
/// passed by, links and special files are not files, and a file with a name kept for TidyDrive
/// counts as the copy counts it. A folder that cannot be read whole is not guessed at: the
/// person is asked to scan first. One count per drive at a time (security review 2b #4).
fn chosen_live(
    engine: &Engine,
    key: &str,
    path: &str,
    chosen: &pick::Chosen,
) -> Result<(i64, i64)> {
    use crate::fsread::Kind as K;
    let _counting = Counting::start(key)?;
    let whole = || {
        refuse(
            "A folder on the drive cannot be read whole, so what is chosen cannot be counted. Scan it first.",
        )
    };
    let (top, _) = crate::drives::open_top(&engine.config, path)?;
    let mut todo = vec![(top, Vec::<u8>::new())];
    let (mut files, mut bytes, mut seen) = (0i64, 0i64, 0usize);
    while let Some((dir, at)) = todo.pop() {
        let Ok(Some(names)) = dir.names_up_to(crate::places::MOST_NAMES) else {
            return whole();
        };
        for (name, _) in names {
            seen += 1;
            if seen > 2_000_000 {
                return refuse("The drive holds too much to count what is chosen. Scan it first.");
            }
            if crate::drives::passed_by(&at, &name) {
                continue;
            }
            let rel = crate::paths::join(&at, &name);
            let Ok(f) = dir.stat(&name) else {
                return whole();
            };
            match f.kind {
                K::File if chosen.holds(&rel) => {
                    files += 1;
                    bytes += f.size;
                }
                K::Folder if chosen.may_hold_below(&rel) => match dir.open_folder(&name) {
                    Ok(sub) => todo.push((sub, rel)),
                    Err(_) => return whole(),
                },
                _ => {}
            }
        }
    }
    Ok((files, bytes))
}

/// The drives whose choice is being counted now: one count per drive at a time, so many Plans
/// at once cannot tie up the server or read one drive many times over.
static COUNTING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

struct Counting(String);

impl Counting {
    fn start(key: &str) -> Result<Counting> {
        let mut now = COUNTING.lock().unwrap_or_else(|e| e.into_inner());
        if now.iter().any(|k| k == key) {
            return refuse(
                "TidyDrive is counting what is chosen on this drive already. Try again in a moment.",
            );
        }
        now.push(key.to_string());
        Ok(Counting(key.to_string()))
    }
}

impl Drop for Counting {
    fn drop(&mut self) {
        let mut now = COUNTING.lock().unwrap_or_else(|e| e.into_inner());
        now.retain(|k| *k != self.0);
    }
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
    if busy_on(conn, std::slice::from_ref(&key))?.is_some() {
        return refuse("TidyDrive is busy with this drive already.");
    }
    let path = part["path"].as_str().unwrap_or("").to_string();
    if path.is_empty() {
        return refuse("This drive is not open, so nothing can be copied from it.");
    }
    // The newest scan that finished counts; a copy of the whole drive that finished is as good
    // as one. The list a copy of a choice made is not one (design review 2b #2).
    let scan: Option<(i64, i64, i64, i64, i64, i64, i64)> = conn
        .query_row(
            "SELECT id,new_files,new_bytes,have_files,have_bytes,empty_files,unread
               FROM drive_scans WHERE drive=?1 AND state='done' ORDER BY id DESC LIMIT 1",
            [&key],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?;
    let scanned = scan.is_some();
    let (scan_id, mut new_files, mut new_bytes, mut have_files, mut have_bytes, mut empty, unread) =
        scan.unwrap_or((0, 0, 0, 0, 0, 0, 0));
    let chosen = ask.pick.map(|p| p.read()).transpose()?;
    let mut chosen_files = None;
    if let Some(c) = &chosen {
        if scanned {
            // The scan's figures for the chosen part only.
            (new_files, new_bytes, have_files, have_bytes, empty) = (0, 0, 0, 0, 0);
            let mut stmt = conn.prepare("SELECT rel,size,state FROM drive_files WHERE scan=?1")?;
            let mut rows = stmt.query([scan_id])?;
            let (mut n, mut b) = (0, 0);
            while let Some(r) = rows.next()? {
                let rel: Vec<u8> = r.get(0)?;
                if !c.holds(&rel) {
                    continue;
                }
                let size: i64 = r.get(1)?;
                let state: String = r.get(2)?;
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
            chosen_files = Some((n, b));
        } else {
            chosen_files = Some(chosen_live(engine, &key, &path, c)?);
        }
        if chosen_files.is_some_and(|(n, _)| n == 0) {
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
            let mut target = base.clone();
            let mut k = 2;
            while on_disk(&root, &target) {
                target = [&base[..], format!(" ({k})").as_bytes()].concat();
                k += 1;
            }
            may_copy_into(conn, engine, ask.seen, &target, true)?;
            (target, Vec::new(), false)
        }
    };
    let free = free_space(&root).unwrap_or(i64::MAX);
    // File 15 D: second names by default when the copy goes into a folder it makes; left out
    // when it goes into a folder that is there. Family only into their own folders (E6).
    let names_default = !picked || ask.into.is_some_and(|i| !i.new.is_empty());
    let names_allowed = ask.seen.is_owner()
        || (ask.seen.access == crate::web_safe::Access::Family
            && ask
                .seen
                .own
                .iter()
                .any(|o| crate::paths::within(&target, o))
            && !ask.seen.hidden_for_me(&target));
    let names = names_allowed && ask.names.unwrap_or(false);
    let names_last = db::setting(conn, &format!("drive_names:{}", who.key()))?.map(|v| v == "1");
    conn.execute(
        "DELETE FROM drive_copies WHERE drive=?1 AND state='planned'",
        [&key],
    )?;
    conn.execute(
        "INSERT INTO drive_copies(scan,drive,part,label,path,who,who_key,state,target,created,files,bytes,picked,pick,
                                  target_dir,target_new,names)
         VALUES(?1,?2,?3,?4,?5,?6,?7,'planned',?8,?9,?10,?11,?12,?13,?14,?15,?16)",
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
            names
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
            if names {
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
    } else if scanned && new_files == 0 {
        Some("Every file on this drive is in the Archive already. Nothing to copy.".to_string())
    } else {
        None
    };
    Ok(json!({
        "id": id, "target": lossy(&target), "targetShown": shown_path(engine, &target, &target_new),
        "targetNew": target_new, "picked": picked, "lastTarget": last_target(conn, engine, ask, &key)?,
        "chosen": chosen_files.map(|(n, b)| json!({"files": n, "bytes": b})),
        "scanned": scanned, "files": new_files, "bytes": new_bytes,
        "have": have_files, "haveBytes": have_bytes, "empty": empty, "unread": unread,
        "used": used, "need": need, "free": free, "enough": enough, "lines": lines,
        "problem": problem,
        "names": names, "namesDefault": names_default && names_allowed, "namesAllowed": names_allowed,
        "namesLast": names_last,
    }))
}

pub(super) fn on_disk(root: &Folder, path: &[u8]) -> bool {
    let (above, name) = split(path);
    root.open_names(&above)
        .ok()
        .and_then(|f| f.stat_maybe(&name).ok().flatten())
        .is_some()
}

/// The press of Copy to Archive on a Plan, by the person who made the Plan and no one else
/// (ruling M11), so History names who really pressed it. The folder it goes into is checked
/// again here, as the person's rules are now: a folder protected, left alone, hidden or taken
/// away since the Plan is refused (08).
pub fn start_copy(conn: &Connection, engine: &Engine, seen: &Seen, id: i64) -> Result<()> {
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
        .ok_or_else(|| Refusal::new("That Plan is gone. Make a new one."))?;
    if by != who.key() {
        return Err(Refusal::not_allowed("That Plan was made by someone else.").into());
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
    let target = if picked {
        refind_target(conn, engine, id)?
    } else {
        target
    };
    may_copy_into(conn, engine, seen, &target, !picked)?;
    // A delete running into, at or above the folder holds it (3b panel, safety 6).
    if let Some(why) = crate::safe::ops::overlap::delete_holds(conn, std::slice::from_ref(&target))?
    {
        return refuse(why);
    }
    if picked {
        set_target(conn, id, &target)?;
    }
    conn.execute("UPDATE drive_copies SET state='waiting' WHERE id=?1", [id])?;
    // The choice about files the Archive has is offered again to this person (file 15 D).
    let names: bool = conn.query_row("SELECT names FROM drive_copies WHERE id=?1", [id], |r| {
        r.get(0)
    })?;
    db::set_setting(
        conn,
        &format!("drive_names:{}", who.key()),
        if names { "1" } else { "0" },
    )?;
    // A picked folder is offered again for this drive: "Same folder as last time".
    if picked {
        db::set_setting(conn, &format!("drive_target:{drive}"), &hex::encode(target))?;
    }
    Ok(())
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
    if crate::safe::mirror::in_bin_paths(conn)?.contains(&open.path) {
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
