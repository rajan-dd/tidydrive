//! Listing a place: its folders read live, the Safe Bin by old paths, a tree, and the list of
//! places itself.

use super::*;

// ---- Order ----

/// What a list is sorted by. Folders always come first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    Name,
    Size,
    Modified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Order {
    pub by: By,
    pub desc: bool,
}

impl Order {
    /// From `sort` and `desc` of a request; None when no order was asked (each list keeps its
    /// own then).
    pub fn parse(sort: &str, desc: &str) -> Result<Option<Order>, Refusal> {
        let by = match sort {
            "" => return Ok(None),
            "name" => By::Name,
            "size" => By::Size,
            "modified" => By::Modified,
            _ => {
                return Err(Refusal::new(
                    "A list can be sorted by name, size or modified time.",
                ));
            }
        };
        Ok(Some(Order {
            by,
            desc: desc == "1" || desc == "true",
        }))
    }

    /// Compares two rows of the same kind: (name, size, modified).
    pub fn cmp(&self, a: (&[u8], i64, i64), b: (&[u8], i64, i64)) -> Ordering {
        let by_name = || name_order(a.0, b.0);
        let o = match self.by {
            By::Name => by_name(),
            By::Size => a.1.cmp(&b.1).then_with(by_name),
            By::Modified => a.2.cmp(&b.2).then_with(by_name),
        };
        if self.desc { o.reverse() } else { o }
    }
}

/// Names in the order people expect: letters of either case together, then the raw bytes.
pub fn name_order(a: &[u8], b: &[u8]) -> Ordering {
    String::from_utf8_lossy(a)
        .to_lowercase()
        .cmp(&String::from_utf8_lossy(b).to_lowercase())
        .then_with(|| a.cmp(b))
}

// ---- Lists ----

/// What a listing asks for.
#[derive(Default)]
pub struct ListAsk {
    pub offset: usize,
    pub limit: usize,
    /// Only names holding this, in small letters.
    pub name: String,
    pub order: Option<Order>,
}

/// One row of a live listing.
struct Row {
    name: Vec<u8>,
    kind: Kind,
    size: i64,
    modified: i64,
    /// The modified time in nanoseconds, where it was read (a drive's words compare it).
    mtime_ns: Option<i64>,
}

fn kind_word(kind: Kind) -> &'static str {
    match kind {
        Kind::File => "file",
        Kind::Folder => "folder",
        Kind::Symlink => "link",
        Kind::Special => "other",
    }
}

fn hex_path(names: &[Vec<u8>], name: &[u8]) -> String {
    let mut all = names.to_vec();
    all.push(name.to_vec());
    hex::encode(all.join(&b'/'))
}

/// Sorts rows: folders first, then the rest, each by the order asked (by name otherwise).
fn sort_rows(rows: &mut [Row], order: Option<Order>) {
    let cmp = row_order(order);
    rows.sort_by(|a, b| cmp(a, b));
}

/// How rows are sorted: folders first, then by the order asked (by name otherwise).
fn row_order(order: Option<Order>) -> impl Fn(&Row, &Row) -> Ordering {
    let order = order.unwrap_or(Order {
        by: By::Name,
        desc: false,
    });
    move |a: &Row, b: &Row| {
        (a.kind != Kind::Folder)
            .cmp(&(b.kind != Kind::Folder))
            .then_with(|| order.cmp((&a.name, a.size, a.modified), (&b.name, b.size, b.modified)))
    }
}

/// The names of a folder, read live, without TidyDrive's own names; refused when there are
/// more than `MOST_NAMES`.
fn live_names(dir: &fsread::Folder) -> Result<Vec<(Vec<u8>, Option<Kind>)>> {
    let names = dir
        .names_up_to(MOST_NAMES)
        .map_err(read_refusal)?
        .ok_or_else(|| refused(TOO_MANY))?;
    Ok(names.into_iter().filter(|(n, _)| !ours(n)).collect())
}

/// The rows of these names, each looked at once (on a share: in one read, within the time
/// limit of a listing); a name that cannot be looked at is left out.
fn stat_rows(dir: &fsread::Folder, names: Vec<Vec<u8>>) -> Result<Vec<Row>> {
    Ok(dir
        .stat_many(names)
        .map_err(read_refusal)?
        .into_iter()
        .filter_map(|(name, f)| {
            let f = f.ok()?;
            Some(Row {
                name,
                kind: f.kind,
                size: if f.kind == Kind::File { f.size } else { 0 },
                modified: f.mtime_ns.div_euclid(1_000_000_000),
                mtime_ns: Some(f.mtime_ns),
            })
        })
        .collect())
}

/// The kinds the folder did not tell, looked at (on a share: in one read).
fn with_kinds(
    dir: &fsread::Folder,
    names: Vec<(Vec<u8>, Option<Kind>)>,
) -> Result<Vec<(Vec<u8>, Kind)>> {
    let (known, unknown): (Vec<_>, Vec<_>) = names.into_iter().partition(|(_, k)| k.is_some());
    let mut out: Vec<(Vec<u8>, Kind)> = known
        .into_iter()
        .filter_map(|(n, k)| Some((n, k?)))
        .collect();
    if !unknown.is_empty() {
        let looked = dir
            .stat_many(unknown.into_iter().map(|(n, _)| n).collect())
            .map_err(read_refusal)?;
        out.extend(
            looked
                .into_iter()
                .filter_map(|(n, f)| Some((n, f.ok()?.kind))),
        );
    }
    Ok(out)
}

/// A folder of a drive, or inside a binned folder, read live: one slice of its rows, folders
/// first. Drive files also say what a scan of the drive found out about them: "in the Archive"
/// or "new", and where in the Archive, when the person may see that folder.
pub fn list(cx: &Ctx, r: &Ref, ask: &ListAsk) -> Result<Value> {
    if let Place::Share(key) = r.place() {
        let name = crate::shares::find(cx.conn, cx.config, key)?.name;
        return list_live(cx, r, ask).map_err(|e| share_words(&name, e));
    }
    list_live(cx, r, ask)
}

fn list_live(cx: &Ctx, r: &Ref, ask: &ListAsk) -> Result<Value> {
    if matches!(r, Ref::Binned { .. }) {
        return list_binned(cx, r, ask);
    }
    if let Ref::Rel {
        place: Place::Bin,
        names,
    } = r
    {
        if !names.is_empty() {
            return Err(refused("Open an item of the Safe Bin to look inside it."));
        }
        return list_bin(cx, ask);
    }
    if matches!(r.place(), Place::Archive) {
        return Err(refused("The Archive is listed from its index."));
    }
    let open = resolve(cx, r, Need::See)?;
    let Thing::Folder(dir) = &open.thing else {
        return Err(refused("That is a file, not a folder."));
    };
    let fs = open.fs_kind;
    let mut all = live_names(dir)?;
    let fits = |n: &[u8]| {
        ask.name.is_empty()
            || String::from_utf8_lossy(n)
                .to_lowercase()
                .contains(&ask.name)
    };
    all.retain(|(n, _)| fits(n));
    let total = all.len();
    let limit = ask.limit.clamp(1, MOST_ROWS);
    // By name, only the kind is needed to sort, and the folder tells it; the other orders
    // need every name looked at.
    let by_name = ask.order.is_none_or(|o| o.by == By::Name);
    let mut rows: Vec<Row> = if by_name {
        let mut light: Vec<Row> = with_kinds(dir, all)?
            .into_iter()
            .map(|(name, kind)| Row {
                name,
                kind,
                size: 0,
                modified: 0,
                mtime_ns: None,
            })
            .collect();
        sort_rows(&mut light, ask.order);
        let page: Vec<Vec<u8>> = light
            .into_iter()
            .skip(ask.offset)
            .take(limit)
            .map(|r| r.name)
            .collect();
        // Looked at in the order of the page.
        let mut looked: std::collections::HashMap<Vec<u8>, Row> = stat_rows(dir, page.clone())?
            .into_iter()
            .map(|r| (r.name.clone(), r))
            .collect();
        page.into_iter().filter_map(|n| looked.remove(&n)).collect()
    } else {
        let mut full: Vec<Row> = stat_rows(dir, all.into_iter().map(|(n, _)| n).collect())?;
        sort_rows(&mut full, ask.order);
        full.into_iter().skip(ask.offset).take(limit).collect()
    };
    if by_name {
        // A name may have changed kind between the two looks; keep folders first all the same.
        rows.sort_by_key(|r| r.kind != Kind::Folder);
    }
    let (notes, checked) = match &open.place {
        Place::Drive(key) => drive_notes(cx, key, &open.names)?,
        _ => Default::default(),
    };
    // Files whose content is not on the drive, by their marks now, whatever a scan said.
    let away: std::collections::HashMap<Vec<u8>, crate::online::Here> = match &open.place {
        Place::Drive(_) | Place::DriveBin(_) | Place::Share(_) if dir.may_hold_online() => dir
            .here_many(
                rows.iter()
                    .filter(|r| matches!(r.kind, Kind::File | Kind::Folder))
                    .map(|r| r.name.clone())
                    .collect(),
            )
            .into_iter()
            // Not asked, as too many looks at shares were under way: nothing is said of them.
            .filter(|(_, h)| {
                use crate::online::Here;
                !matches!(h, Here::Yes | Here::Fails(rustix::io::Errno::AGAIN))
            })
            .collect(),
        _ => Default::default(),
    };
    let out_rows: Vec<Value> = rows
        .iter()
        .map(|row| {
            let mut v = json!({
                "kind": kind_word(row.kind), "name": db::lossy(&row.name),
                "rel": hex_path(&open.names, &row.name),
                "size": row.size, "modified": row.modified,
            });
            // A word only while the file has the size and modified time the scan wrote (brief
            // 18 m, rule 1): a file changed since, by TidyDrive or anything else, gets none.
            if let Some(here) = away.get(&row.name) {
                let on_share = matches!(open.place, Place::Share(_));
                v["note"] = json!(match (*here == crate::online::Here::No, on_share) {
                    _ if *here == crate::online::Here::Packed => crate::online::PACKED_MAC,
                    (true, false) => crate::online::ONLINE,
                    (true, true) => crate::online::ONLINE_SHARE,
                    (false, false) => crate::online::UNSURE,
                    (false, true) => crate::online::MARK_SHARE,
                });
            } else if let Some((note, at, size, mtime)) = notes.get(&row.name)
                && row.kind == Kind::File
                && row.size == *size
                && row
                    .mtime_ns
                    .is_some_and(|m| crate::drives::bin::same_time(fs, m, *mtime))
            {
                v["note"] = json!(note);
                // Dated: the Archive's file may have changed since (ruling CL 6, Q2).
                v["checked"] = json!(checked);
                if let Some(at) = at {
                    v["where"] = json!(db::lossy(at));
                }
            }
            v
        })
        .collect();
    let (place_name, _) = place_name(cx, &open.place)?;
    Ok(json!({
        "place": open.place.word(), "rel": hex::encode(open.names.join(&b'/')),
        "shown": open.shown, "crumbs": crumbs(&place_name, &open.names),
        "rows": out_rows, "total": total, "offset": ask.offset, "writable": open.writable,
        "readOnly": !open.writable, "fsKind": if fs.windows() { "windows" } else { "unix" },
    }))
}

fn crumbs(place_name: &str, names: &[Vec<u8>]) -> Value {
    let mut out = vec![json!({"rel": "", "name": place_name})];
    for i in 0..names.len() {
        out.push(
            json!({"rel": hex::encode(names[..=i].join(&b'/')), "name": db::lossy(&names[i])}),
        );
    }
    json!(out)
}

/// What a person sees as a place's name, and the drive's part when it is a drive.
fn place_name(cx: &Ctx, place: &Place) -> Result<(String, Option<Part>)> {
    Ok(match place {
        Place::Archive => (cx.config.root.name.clone(), None),
        Place::Bin => ("Safe Bin".into(), None),
        Place::Drive(key) | Place::DriveBin(key) => {
            let part = find_part(cx, key)?;
            (drives::shown_name(&part.info), Some(part))
        }
        Place::Share(key) => (crate::shares::find(cx.conn, cx.config, key)?.name, None),
    })
}

/// What a drive's last scan says of one file: its word, the Archive path of a copy, and the
/// size and modified time the scan saw.
type DriveNote = (&'static str, Option<Vec<u8>>, i64, i64);

/// For the drive files in one folder: what the drive's last finished scan says ("in the
/// Archive" or "new") and the Archive path of a copy, when this person may see that folder.
fn drive_notes(
    cx: &Ctx,
    key: &str,
    names: &[Vec<u8>],
) -> Result<(std::collections::HashMap<Vec<u8>, DriveNote>, i64)> {
    let mut out = std::collections::HashMap::new();
    // A scan by an earlier version did not read the Archive's files to be sure: no words from it
    // (ruling CL 6; the Drives page says to scan again).
    // Only a scan that fits the drive as it is now (`drives/mark.rs`).
    let listed = drives::fresh_list_to_look(cx.conn, cx.config)?;
    let Some((_, part)) = drives::the_part(&listed, key)? else {
        return Ok((out, 0));
    };
    let Some(fit) = drives::mark::fitting_scan(cx.conn, part)? else {
        return Ok((out, 0));
    };
    let scan: Option<(i64, i64, bool, i64, Option<String>)> = cx
        .conn
        .query_row(
            "SELECT id,created,proved AND mark IS NOT NULL,coalesce(finished,created),incomplete FROM drive_scans WHERE id=?1",
            [fit],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let Some((scan, started, true, checked, miss)) = scan else {
        return Ok((out, 0));
    };
    // A drive that was not closed properly can show an old version of a file: "in the Archive" is
    // not said of any file on it.
    let whole = drives::may_miss(part).is_empty() && drives::missed(miss, part).is_empty();
    // Brief 18 m, rule 2: a folder TidyDrive changed (or one above it) since that scan began
    // gets no words at all until a scan that starts after the change has finished.
    let mut at: Vec<u8> = Vec::new();
    let mut ways: Vec<Vec<u8>> = vec![Vec::new()];
    for (i, n) in names.iter().enumerate() {
        if i > 0 {
            at.push(b'/');
        }
        at.extend_from_slice(n);
        ways.push(at.clone());
    }
    for dir in &ways {
        let changed: bool = cx.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM drive_changed WHERE drive=?1 AND dir=?2 AND at>=?3)",
            params![key, dir, started],
            |r| r.get(0),
        )?;
        if changed {
            return Ok((out, checked));
        }
    }
    let shows = ArchivePaths::of(cx.conn, &cx.seen.who)?;
    let prefix: Vec<u8> = if names.is_empty() {
        Vec::new()
    } else {
        let mut p = names.join(&b'/');
        p.push(b'/');
        p
    };
    let mut stmt = cx.conn.prepare(
        "SELECT rel,state,archive,size,mtime_ns FROM drive_files WHERE scan=?1 AND substr(rel,1,?2)=?3",
    )?;
    let mut rows = stmt.query(params![scan, prefix.len() as i64, prefix])?;
    while let Some(r) = rows.next()? {
        let rel: Vec<u8> = r.get(0)?;
        let rest = &rel[prefix.len()..];
        if rest.contains(&b'/') {
            continue;
        }
        let state: String = r.get(1)?;
        let note = match state.as_str() {
            "have" | "copied" if whole => "in the Archive",
            "new" | "reserved" => "new",
            _ => continue,
        };
        let archive: Option<Vec<u8>> = r.get(2)?;
        let at = archive.filter(|a| note == "in the Archive" && shows.shows(a));
        out.insert(rest.to_vec(), (note, at, r.get(3)?, r.get(4)?));
    }
    Ok((out, checked))
}

/// Days left before an item may be removed for good, or None when it waits until the owner
/// deletes it.
fn days_left(purge_after: Option<i64>) -> Option<i64> {
    purge_after.map(|t| ((t - db::now()).max(0) + 86_399) / 86_400)
}

/// The Archive's Safe Bin as a place: what is in it now, each item by the path it came from,
/// filtered for the person exactly as the Safe Bin page filters it.
fn list_bin(cx: &Ctx, ask: &ListAsk) -> Result<Value> {
    let mut items: Vec<(Row, Value)> = bin_items_seen(cx)?
        .into_iter()
        .filter(|(row, _)| {
            ask.name.is_empty() || db::lossy(&row.name).to_lowercase().contains(&ask.name)
        })
        .collect();
    let cmp = row_order(ask.order);
    items.sort_by(|(a, _), (b, _)| cmp(a, b));
    let total = items.len();
    let limit = ask.limit.clamp(1, MOST_ROWS);
    let rows: Vec<Value> = items
        .into_iter()
        .skip(ask.offset)
        .take(limit)
        .map(|(row, binned)| {
            json!({
                "kind": kind_word(row.kind), "name": db::lossy(&row.name), "rel": "",
                "size": row.size, "modified": row.modified, "binned": binned,
            })
        })
        .collect();
    Ok(json!({
        "place": "bin", "rel": "", "shown": "", "crumbs": [{"rel": "", "name": "Safe Bin"}],
        "rows": rows, "total": total, "offset": ask.offset, "writable": false, "readOnly": true,
        "fsKind": "unix",
    }))
}

/// The items in the Safe Bin now that this person may look at (`Seen::sees_binned`), each as a
/// row named by its old path. The Safe Bin place and the count in the place picker both come
/// from here, so they can never differ.
fn bin_items_seen(cx: &Ctx) -> Result<Vec<(Row, Value)>> {
    let mut stmt = cx.conn.prepare(
        "SELECT batch,n,kind,path,size,mtime_ns,files,bytes,purge_after,only_copy FROM bin_items
          WHERE state='in_bin'",
    )?;
    let wait = crate::safe::purge::waits_until(cx.conn, db::now()).unwrap_or(0);
    let mut rows = stmt.query([])?;
    let mut items = Vec::new();
    while let Some(r) = rows.next()? {
        let path: Vec<u8> = r.get(3)?;
        if !cx.seen.sees_binned(&path) {
            continue;
        }
        let kind: String = r.get(2)?;
        let folder = kind == "folder";
        // Acting goes by `may_touch`, as on the Safe Bin page (ruling 2a-I, J).
        let can_act =
            cx.seen.who.may_touch(&path) && !matches!(cx.seen.access, Access::Viewer { .. });
        let size: i64 = if folder { r.get(7)? } else { r.get(4)? };
        let modified = r.get::<_, i64>(5)?.div_euclid(1_000_000_000);
        items.push((
            Row {
                name: path,
                kind: if folder { Kind::Folder } else { Kind::File },
                size,
                modified,
                mtime_ns: None,
            },
            json!({
                "batch": r.get::<_, String>(0)?, "n": r.get::<_, i64>(1)?,
                "daysLeft": days_left(r.get::<_, Option<i64>>(8)?.map(|p| p.max(wait))), "onlyCopy": r.get::<_, bool>(9)?,
                "files": r.get::<_, i64>(6)?, "bytes": r.get::<_, i64>(7)?,
                "canAct": can_act,
            }),
        ));
    }
    Ok(items)
}

/// Inside a binned folder: the same listing, with crumbs that start at the Safe Bin.
fn list_binned(cx: &Ctx, r: &Ref, ask: &ListAsk) -> Result<Value> {
    let Ref::Binned {
        batch, n, names, ..
    } = r
    else {
        return Err(refused(NOT_HERE));
    };
    let open = resolve(cx, r, Need::See)?;
    let Thing::Folder(dir) = &open.thing else {
        return Err(refused("That is a file, not a folder."));
    };
    let item = bin_item(cx, batch, *n)?;
    let mut all = live_names(dir)?;
    // Inside a binned folder, a name below a hidden prefix stays the owner's.
    let here = names
        .iter()
        .fold(item.path.clone(), |p, n| crate::paths::join(&p, n));
    all.retain(|(n, _)| cx.seen.sees_binned(&crate::paths::join(&here, n)));
    if !ask.name.is_empty() {
        all.retain(|(n, _)| {
            String::from_utf8_lossy(n)
                .to_lowercase()
                .contains(&ask.name)
        });
    }
    let total = all.len();
    let mut rows: Vec<Row> = stat_rows(dir, all.into_iter().map(|(n, _)| n).collect())?;
    sort_rows(&mut rows, ask.order);
    let limit = ask.limit.clamp(1, MOST_ROWS);
    let out_rows: Vec<Value> = rows
        .into_iter()
        .skip(ask.offset)
        .take(limit)
        .map(|row| {
            json!({
                "kind": kind_word(row.kind), "name": db::lossy(&row.name),
                "rel": hex_path(names, &row.name), "size": row.size, "modified": row.modified,
                "binned": {"batch": batch, "n": n},
            })
        })
        .collect();
    let mut crumbs = vec![
        json!({"rel": "", "name": "Safe Bin"}),
        json!({"rel": "", "name": db::lossy(&item.path), "batch": batch, "n": n}),
    ];
    for i in 0..names.len() {
        crumbs.push(json!({"rel": hex::encode(names[..=i].join(&b'/')), "name": db::lossy(&names[i]), "batch": batch, "n": n}));
    }
    Ok(json!({
        "place": "bin", "rel": hex::encode(names.join(&b'/')), "batch": batch, "n": n,
        "shown": open.shown, "crumbs": crumbs, "rows": out_rows, "total": total,
        "offset": ask.offset, "writable": false, "readOnly": true, "fsKind": "unix",
    }))
}

/// The folders in one folder of a drive or a binned folder, for a tree: each with whether it
/// holds folders itself.
pub fn tree(cx: &Ctx, r: &Ref) -> Result<Value> {
    if let Place::Share(key) = r.place() {
        let name = crate::shares::find(cx.conn, cx.config, key)?.name;
        return tree_live(cx, r).map_err(|e| share_words(&name, e));
    }
    tree_live(cx, r)
}

fn tree_live(cx: &Ctx, r: &Ref) -> Result<Value> {
    if matches!(r.place(), Place::Archive | Place::Bin) && !matches!(r, Ref::Binned { .. }) {
        return Err(refused("The Archive's tree comes from its index."));
    }
    let open = resolve(cx, r, Need::See)?;
    let Thing::Folder(dir) = &open.thing else {
        return Err(refused("That is a file, not a folder."));
    };
    let mut folders: Vec<Vec<u8>> = with_kinds(dir, live_names(dir)?)?
        .into_iter()
        .filter_map(|(name, kind)| (kind == Kind::Folder).then_some(name))
        .collect();
    folders.sort_by(|a, b| name_order(a, b));
    if open.place == Place::Bin {
        // Inside a binned folder: what is below a hidden prefix stays the owner's.
        folders.retain(|name| cx.seen.sees_binned(&crate::paths::join(&open.path, name)));
    }
    // Each look is an open and a read; on a share over the network, so fewer.
    let probed = if matches!(open.place, Place::Share(_)) {
        crate::shares::TREE_PROBES
    } else {
        MOST_PROBED
    };
    let children: Vec<Value> = folders
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let more = i >= probed
                || dir
                    .open_folder(name)
                    .and_then(|f| f.holds_folder(PROBE_NAMES, ours))
                    .unwrap_or(true);
            json!({"name": db::lossy(name), "rel": hex_path(&open.names, name), "more": more})
        })
        .collect();
    Ok(
        json!({"place": open.place.word(), "rel": hex::encode(open.names.join(&b'/')), "children": children}),
    )
}

/// Every place this person may know of: the Archive, each drive the helper lists (greyed when it
/// is not open, or for a viewer), and the Safe Bin with what of it the person may see.
pub fn all(cx: &Ctx) -> Result<Value> {
    let seen = cx.seen;
    let archive_open = fsread::Folder::open_path(&cx.config.root.path).ok();
    let archive_writable = archive_open
        .as_ref()
        .and_then(|f| f.is_read_only().ok())
        .is_some_and(|ro| !ro);
    let mut places = vec![json!({
        "id": "archive", "name": cx.config.root.name, "kind": "archive", "state": "open",
        "open": true, "writable": archive_writable && !matches!(seen.access, Access::Viewer { .. }),
    })];
    let list = drives::fresh_list_to_look(cx.conn, cx.config)?;
    let away = list["away"] == Value::Bool(true);
    for drive in list["drives"].as_array().into_iter().flatten() {
        for part in drive["parts"].as_array().into_iter().flatten() {
            let key = drives::part_key(part);
            if !key_ok(&key) {
                continue;
            }
            let state = part["state"].as_str().unwrap_or("");
            // What holds no files itself is no place to look at.
            let unknown = state == "unsupported"
                && ["fstype", "format"]
                    .iter()
                    .all(|k| part[k].as_str().unwrap_or("").is_empty());
            if unknown || matches!(state, "volumes" | "no-files" | "no-disc") {
                continue;
            }
            let path = part["path"].as_str().unwrap_or("");
            let mounted = (state == "mounted-ro" || state == "mounted-rw")
                && drives::under(&cx.config.drives.root, path);
            let may = role_allows(seen.access, &Place::Drive(key.clone()), Act::Look);
            let twin = part["twin"].as_str().unwrap_or("");
            let mounted = mounted && twin.is_empty();
            let message = if !may {
                VIEWERS.to_string()
            } else if !twin.is_empty() {
                twin.to_string()
            } else if seen.is_owner() && !state.starts_with("mounted-") {
                part["message"].as_str().unwrap_or("").to_string()
            } else {
                // Why it is not open is said here, and nothing else (a note of an open drive is on
                // the Drives page). The helper's words are for the owner; the page has plain ones
                // for each state.
                String::new()
            };
            // Files that do not show, as the Drives page says it to this person.
            let hidden = match part["hiddenFiles"].as_str() {
                Some(words) if !words.is_empty() && !seen.is_owner() => json!(drives::HIDDEN_FILES),
                _ => part["hiddenFiles"].clone(),
            };
            // What a closed drive is locked or made with is the owner's to know.
            let said = if mounted || seen.is_owner() {
                part
            } else {
                &Value::Null
            };
            places.push(json!({
                // Two that cannot be told apart have one key: each still has a line of its own,
                // with an id that opens nothing.
                "id": if twin.is_empty() {
                    format!("drive:{key}")
                } else {
                    format!("drive:{key}/{}", part["id"].as_str().unwrap_or(""))
                },
                "name": drives::shown_name(part), "kind": "drive",
                "state": state, "message": message, "open": mounted && may,
                "writable": state == "mounted-rw" && seen.is_owner(),
                "free": part["free"], "size": part["size"], "fstype": said["fstype"],
                "format": said["format"],
                "canAllowChanges": part["can_allow_changes"], "mayMiss": if part["mayMiss"].as_str().is_none_or(str::is_empty) {
                    hidden.clone()
                } else {
                    part["mayMiss"].clone()
                },
            }));
        }
    }
    // Windows shares, from the same list: their names and states only, no read on a share.
    for share in crate::shares::listed(&list).unwrap_or_default() {
        let may = role_allows(seen.access, &Place::Share(share.key.clone()), Act::Look);
        let (state, words) = share.shown_state();
        places.push(json!({
            "id": format!("share:{}", share.key), "name": share.name, "kind": "share",
            "state": state, "message": if may { words } else { crate::shares::VIEWERS },
            "open": share.open() && may, "writable": false,
        }));
    }
    let (items, bytes) = bin_totals(cx)?;
    places.push(json!({
        "id": "bin", "name": "Safe Bin · Archive", "kind": "bin", "state": "open", "open": true,
        "writable": false, "items": items, "binBytes": bytes,
    }));
    Ok(json!({"places": places, "away": away}))
}

/// How many items of the Safe Bin this person sees, and their bytes.
fn bin_totals(cx: &Ctx) -> Result<(i64, i64)> {
    let items = bin_items_seen(cx)?;
    let bytes = items
        .iter()
        .map(|(_, b)| b["bytes"].as_i64().unwrap_or(0))
        .sum();
    Ok((items.len() as i64, bytes))
}
