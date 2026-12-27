//! T15, the Immich "To delete" list (ROUTE-PLAN-IMMICH sections 4 and 5, section 7 tests 22 to
//! 30, 32 and 33; planning rulings 1 and 6): each item of the album is found in the Archive and
//! checked, one reason each, and the ready ones go to the normal Delete, unchanged, with its Put
//! back. Reading the album changes nothing. Made-up names only (file 13).

mod common;
#[path = "common/immich.rs"]
mod immich;
#[path = "common/server.rs"]
mod running;

use common::*;
use immich::*;
use running::*;
use serde_json::{Value, json};
use std::os::unix::fs::MetadataExt;
use std::time::Duration;

fn fake_with(items: Vec<Asset>) -> FakeImmich {
    fake_immich(Says {
        items,
        ..Says::default()
    })
}

fn ready_has(list: &Value, path: &str) -> bool {
    ready_paths(list).iter().any(|p| p == path)
}

fn why(list: &Value, path: &str) -> String {
    refused_why(list, path).unwrap_or_else(|| panic!("{path} is not refused: {list}"))
}

#[test]
fn trashed_and_no_path_refused() {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", &noise(1, 500));
    place.put("Photos/Trip 2019/1.jpg", &noise(2, 500));
    let (server, owner) = owner_server(&place, "");
    let mut trashed = asset_of(&place.root(), "Photos/Trip 2019/a.jpg", 1);
    trashed.trashed = true;
    let mut no_path = asset_of(&place.root(), "Photos/Trip 2019/1.jpg", 2);
    no_path.path = None;
    let fake = fake_with(vec![trashed, no_path]);
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    assert_eq!(
        why(&listed, "/mnt/archive/Photos/Trip 2019/a.jpg"),
        "It is in Immich's trash."
    );
    // Without a path, the item is shown by its file name.
    assert_eq!(
        why(&listed, "1.jpg"),
        "Immich did not give this item's path."
    );
    assert!(listed["ready"].as_array().unwrap().is_empty());
}

#[test]
fn outside_the_folder_and_odd_paths_refused() {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", &noise(1, 500));
    let (server, owner) = owner_server(&place, "");
    let items = vec![
        asset_at("/mnt/archivex/a.jpg", 1),
        asset_at("/photos/upload/library/a.jpg", 2),
        asset_at("/mnt/archive", 3),
        asset_at("/mnt/archive/", 4),
        asset_at("/mnt/archive/Photos/../Owner/a.jpg", 5),
        asset_at("/mnt/archive/Photos//a.jpg", 6),
        asset_at("/mnt/archive/.tidydrive-safebin/x/items/0", 7),
        asset_at("/mnt/archive/Photos/.ZFS/a.jpg", 8),
        asset_at(&format!("/mnt/archive/Photos/{}.jpg", "n".repeat(260)), 9),
        asset_at("/MNT/ARCHIVE/Photos/Trip 2019/a.jpg", 10),
    ];
    let fake = fake_with(items);
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    let outside = "This file is not in the Archive (Immich keeps it elsewhere).";
    assert_eq!(why(&listed, "/mnt/archivex/a.jpg"), outside);
    assert_eq!(why(&listed, "/photos/upload/library/a.jpg"), outside);
    assert_eq!(why(&listed, "/MNT/ARCHIVE/Photos/Trip 2019/a.jpg"), outside);
    assert_eq!(
        why(&listed, "/mnt/archive"),
        "This is the top of the Archive."
    );
    assert_eq!(
        why(&listed, "/mnt/archive/"),
        "This is the top of the Archive."
    );
    assert_eq!(
        why(&listed, "/mnt/archive/Photos/../Owner/a.jpg"),
        "This path leads outside the Archive."
    );
    assert_eq!(
        why(&listed, "/mnt/archive/Photos//a.jpg"),
        "This path leads outside the Archive."
    );
    assert_eq!(
        why(&listed, "/mnt/archive/.tidydrive-safebin/x/items/0"),
        "That is TidyDrive's own; it is never offered for Delete."
    );
    assert_eq!(
        why(&listed, "/mnt/archive/Photos/.ZFS/a.jpg"),
        "That is TidyDrive's own; it is never offered for Delete."
    );
    assert_eq!(
        why(
            &listed,
            &format!("/mnt/archive/Photos/{}.jpg", "n".repeat(260))
        ),
        "A name in this path is too long."
    );
}

#[test]
fn hidden_folder_refused_for_owner() {
    let place = Place::new();
    place.put("Owner/Private/notes.txt", &noise(1, 500));
    place.put("Owner/Album/a.jpg", &noise(2, 500));
    let (server, owner) = owner_server(&place, "hidden_prefixes=['Owner/Private']");
    let fake = fake_with(vec![
        asset_of(&place.root(), "Owner/Private/notes.txt", 1),
        asset_of(&place.root(), "Owner/Album/a.jpg", 2),
    ]);
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    // Planning ruling 1: refused for the owner too, with words to delete it in TidyDrive itself.
    assert_eq!(
        why(&listed, "/mnt/archive/Owner/Private/notes.txt"),
        "This is in a folder hidden from family. Delete it from the Folders screen if you mean to."
    );
    assert_eq!(ready_paths(&listed), vec!["Owner/Album/a.jpg"]);
}

#[test]
fn not_in_index_refused() {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", &noise(1, 500));
    let (server, owner) = owner_server(&place, "");
    // Put after the last scan; and a folder at an item's path.
    place.put("Photos/Trip 2019/new.jpg", &noise(2, 500));
    let fake = fake_with(vec![
        asset_of(&place.root(), "Photos/Trip 2019/new.jpg", 1),
        asset_at("/mnt/archive/Photos/Trip 2019", 2),
    ]);
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    let words = "TidyDrive's index does not know this file. Scan, then read the album again.";
    assert_eq!(why(&listed, "/mnt/archive/Photos/Trip 2019/new.jpg"), words);
    assert_eq!(why(&listed, "/mnt/archive/Photos/Trip 2019"), words);
    // After a scan it is known.
    server.scan(&owner);
    assert!(ready_has(
        &list(&server, &owner),
        "Photos/Trip 2019/new.jpg"
    ));
}

#[test]
fn link_refused() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 500));
    place.put("Photos/link.jpg", &noise(2, 500));
    place.put("Photos/Old/x.jpg", &noise(3, 500));
    place.put("Owner/x.jpg", &noise(4, 500));
    let (server, owner) = owner_server(&place, "");
    let items = vec![
        asset_of(&place.root(), "Photos/link.jpg", 1),
        asset_of(&place.root(), "Photos/Old/x.jpg", 2),
    ];
    // Since the scan: the file became a link to a.jpg, and the folder a link to Owner.
    let root = place.root();
    std::fs::remove_file(root.join("Photos/link.jpg")).unwrap();
    std::os::unix::fs::symlink("a.jpg", root.join("Photos/link.jpg")).unwrap();
    std::fs::remove_dir_all(root.join("Photos/Old")).unwrap();
    std::os::unix::fs::symlink("../Owner", root.join("Photos/Old")).unwrap();
    let fake = fake_with(items);
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    let link = "This is a shortcut (link). TidyDrive does not follow links.";
    assert_eq!(why(&listed, "/mnt/archive/Photos/link.jpg"), link);
    assert_eq!(why(&listed, "/mnt/archive/Photos/Old/x.jpg"), link);
    assert!(listed["ready"].as_array().unwrap().is_empty());
}

#[test]
fn changed_since_scan_refused() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 500));
    place.put("Photos/b.jpg", &noise(2, 500));
    let (server, owner) = owner_server(&place, "");
    let root = place.root();
    // Another size; and the same size with another time.
    std::fs::write(root.join("Photos/a.jpg"), noise(3, 700)).unwrap();
    std::fs::File::options()
        .write(true)
        .open(root.join("Photos/b.jpg"))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_400_000_000))
        .unwrap();
    let fake = fake_with(vec![
        asset_of(&root, "Photos/a.jpg", 1),
        asset_of(&root, "Photos/b.jpg", 2),
    ]);
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    let words = "This file changed since the last scan. Scan, then read the album again.";
    assert_eq!(why(&listed, "/mnt/archive/Photos/a.jpg"), words);
    assert_eq!(why(&listed, "/mnt/archive/Photos/b.jpg"), words);
}

#[test]
fn not_what_immich_saw_refused() {
    let place = Place::new();
    for n in ["a", "b", "c", "d"] {
        place.put(
            &format!("Photos/{n}.jpg"),
            &noise(n.as_bytes()[0] as u64, 500),
        );
    }
    let (server, owner) = owner_server(&place, "");
    let root = place.root();
    let mut a = asset_of(&root, "Photos/a.jpg", 1);
    a.size = Some(499);
    let at = |rel: &str, off: i64| {
        let m = std::fs::metadata(root.join(rel)).unwrap();
        utc_ms(m.mtime() + off, m.mtime_nsec())
    };
    // Ruling 6: more than 2 s from the file's time is "changed since Immich saw it".
    let mut b = asset_of(&root, "Photos/b.jpg", 2);
    b.modified = at("Photos/b.jpg", 3);
    let mut c = asset_of(&root, "Photos/c.jpg", 3);
    c.modified = at("Photos/c.jpg", -2);
    // No size from Immich (null) is no reason.
    let mut d = asset_of(&root, "Photos/d.jpg", 4);
    d.size = None;
    let fake = fake_with(vec![a, b, c, d]);
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    let words = "This file changed since Immich saw it (its size or time differs). Look at it in Immich again.";
    assert_eq!(why(&listed, "/mnt/archive/Photos/a.jpg"), words);
    assert_eq!(why(&listed, "/mnt/archive/Photos/b.jpg"), words);
    assert_eq!(ready_paths(&listed), vec!["Photos/c.jpg", "Photos/d.jpg"]);
}

#[test]
fn already_binned_refused() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 500));
    place.put("Photos/b.jpg", &noise(2, 500));
    let (server, owner) = owner_server(&place, "");
    let root = place.root();
    let fake = fake_with(vec![
        asset_of(&root, "Photos/a.jpg", 1),
        asset_of(&root, "Photos/b.jpg", 2),
    ]);
    // a.jpg goes to the Safe Bin by the normal Delete; no scan since.
    let plan = server.post(
        "/api/cleanup/plan",
        &owner,
        &json!({"ask": {"kind": "things", "things": [{"place": "archive", "rel": hex_of(b"Photos/a.jpg")}]}, "days": 30}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    assert!(!root.join("Photos/a.jpg").exists());
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    assert_eq!(
        why(&listed, "/mnt/archive/Photos/a.jpg"),
        "It is already in the Safe Bin."
    );
    assert_eq!(ready_paths(&listed), vec!["Photos/b.jpg"]);
}

#[test]
fn twice_in_album_refused() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 500));
    let (server, owner) = owner_server(&place, "");
    let root = place.root();
    let fake = fake_with(vec![
        asset_of(&root, "Photos/a.jpg", 1),
        asset_of(&root, "Photos/a.jpg", 2),
    ]);
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    assert_eq!(ready_paths(&listed), vec!["Photos/a.jpg"]);
    let refused = listed["refused"].as_array().unwrap();
    assert_eq!(refused.len(), 1, "{listed}");
    assert_eq!(refused[0]["why"], "The album lists this file twice.");
}

fn dir_id(config_db: &std::path::Path, name: &str) -> i64 {
    let conn = rusqlite::Connection::open(config_db).unwrap();
    conn.query_row(
        "SELECT id FROM dirs WHERE name=?1",
        [name.as_bytes()],
        |r| r.get(0),
    )
    .unwrap()
}

/// The words the normal Delete gives for this one path.
fn delete_words(server: &Server, owner: &str, rel: &str) -> String {
    let r = server.post(
        "/api/cleanup/plan",
        owner,
        &json!({"ask": {"kind": "things", "things": [{"place": "archive", "rel": hex_of(rel.as_bytes())}]}, "days": 30}).to_string(),
    );
    assert_ne!(r.code, 200, "{rel} was not refused by the Delete");
    error_of(&r)
}

#[test]
fn plan_rules_per_item() {
    let place = Place::new();
    place.put("Keep/k.jpg", &noise(1, 500));
    place.put("Old/o.jpg", &noise(2, 500));
    place.put("Spare/busy.jpg", &noise(3, 500));
    for n in ["0", "1", "2"] {
        place.put(
            &format!("Photos/Trip 2019/{n}.jpg"),
            &noise(10 + n.parse::<u64>().unwrap(), 500),
        );
    }
    let (server, owner) = owner_server(&place, "");
    let db = place.dir.path().join("data").join("tidydrive.db");
    // Protected, left alone, and held by a busy move to the Safe Bin.
    let r = server.post(
        "/api/protect",
        &owner,
        &json!({"kind": "tree", "path": "Keep"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let r = server.post(
        "/api/leave-alone",
        &owner,
        &json!({"dir": dir_id(&db, "Old"), "label": "Program data"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let busy = json!({
        "by": "owner", "action": "delete", "to": null, "instant": false, "needs_dialog": true,
        "typed": false, "button": "Move", "lines": [], "files": 1, "bytes": 500, "counting": false,
        "problem": "", "left_out": [],
        "things": [{"r": {"place": "archive", "rel": hex_of(b"Spare/busy.jpg")}, "place": "archive",
                    "path": hex_of(b"Spare/busy.jpg"), "shown": "Spare/busy.jpg", "folder": false,
                    "dev": 0, "ino": 0, "size": 500, "mtime_ns": 0}],
    });
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO file_jobs(action,who,state,step,body,place_from,place_to,created,expires,files,bytes)
             VALUES('delete','{\"key\":\"owner\",\"name\":\"Sam\",\"id\":0,\"folders\":[]}','running','bin',?1,'archive','',1,1,1,500)",
            [busy.to_string()],
        )
        .unwrap();
    let root = place.root();
    let rels = [
        "Keep/k.jpg",
        "Old/o.jpg",
        "Spare/busy.jpg",
        "Photos/Trip 2019/0.jpg",
        "Photos/Trip 2019/1.jpg",
        "Photos/Trip 2019/2.jpg",
    ];
    let fake = fake_with(
        rels.iter()
            .enumerate()
            .map(|(i, r)| asset_of(&root, r, i))
            .collect(),
    );
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    assert_eq!(
        ready_paths(&listed),
        vec![
            "Photos/Trip 2019/0.jpg",
            "Photos/Trip 2019/1.jpg",
            "Photos/Trip 2019/2.jpg"
        ],
        "{listed}"
    );
    // Each refused with the engine's own words: what the normal Delete says of it alone.
    for rel in &rels[..3] {
        let shown = format!("/mnt/archive/{rel}");
        assert_eq!(
            why(&listed, &shown),
            delete_words(&server, &owner, rel),
            "{rel}"
        );
    }
    // The three ready ones make a Plan.
    let things: Vec<Value> = listed["ready"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| json!({"place": "archive", "id": r["ref"]}))
        .collect();
    let plan = server.post(
        "/api/cleanup/plan",
        &owner,
        &json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    assert_eq!(plan.json()["files"], 3);
}

/// Every file and folder of the Archive with its size, time and content's hash, and the
/// index's row counts.
fn picture(place: &Place) -> (Vec<String>, Vec<i64>) {
    let mut out = Vec::new();
    let mut stack = vec![place.root()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let e = e.unwrap();
            let m = e.metadata().unwrap();
            let rel = e
                .path()
                .strip_prefix(place.root())
                .unwrap()
                .display()
                .to_string();
            if m.is_dir() {
                out.push(format!(
                    "{rel}/ {}",
                    m.mtime_nsec() + m.mtime() * 1_000_000_000
                ));
                stack.push(e.path());
            } else {
                let content = std::fs::read(e.path()).unwrap();
                out.push(format!(
                    "{rel} {} {} {}",
                    m.len(),
                    m.mtime(),
                    blake3::hash(&content)
                ));
            }
        }
    }
    out.sort();
    let conn =
        rusqlite::Connection::open(place.dir.path().join("data").join("tidydrive.db")).unwrap();
    let counts = [
        "dirs",
        "files",
        "history",
        "bin_items",
        "bin_batches",
        "cleanup_plans",
        "file_jobs",
        "settings",
    ]
    .iter()
    .map(|t| {
        conn.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))
            .unwrap()
    })
    .collect();
    (out, counts)
}

#[test]
fn nothing_changed_by_list() {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", &noise(1, 500));
    place.put("Kids/Asha/0.jpg", &noise(2, 500));
    let (server, owner) = owner_server(&place, "");
    let root = place.root();
    let fake = fake_with(vec![
        asset_of(&root, "Photos/Trip 2019/a.jpg", 1),
        asset_of(&root, "Kids/Asha/0.jpg", 2),
    ]);
    save(&server, &owner, &fake);
    let before = picture(&place);
    assert_eq!(server.post("/api/immich/test", &owner, "{}").code, 200);
    assert_eq!(list(&server, &owner)["ready"].as_array().unwrap().len(), 2);
    assert_eq!(before, picture(&place));
}

#[test]
fn handoff_end_to_end() {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", &noise(1, 500));
    place.put("Photos/Trip 2019/0.jpg", &noise(2, 500));
    place.put("Kids/Asha/0.jpg", &noise(3, 500));
    let (server, owner) = owner_server(&place, "");
    let root = place.root();
    let fake = fake_with(vec![
        asset_of(&root, "Photos/Trip 2019/a.jpg", 1),
        asset_of(&root, "Photos/Trip 2019/0.jpg", 2),
    ]);
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    assert_eq!(listed["ready"].as_array().unwrap().len(), 2, "{listed}");
    for r in listed["ready"].as_array().unwrap() {
        assert!(r["ref"].as_str().unwrap().starts_with('f'), "{r}");
        assert!(r["size"].as_i64().unwrap() > 0, "{r}");
    }
    fake.forget_heads();
    let things: Vec<Value> = listed["ready"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| json!({"place": "archive", "id": r["ref"]}))
        .collect();
    let plan = server.post(
        "/api/cleanup/plan",
        &owner,
        &json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    assert!(!root.join("Photos/Trip 2019/a.jpg").exists());
    assert!(!root.join("Photos/Trip 2019/0.jpg").exists());
    assert!(root.join("Kids/Asha/0.jpg").exists());
    // The usual History line, and the usual Safe Bin batch.
    let history = server.get("/api/history", &owner).json().to_string();
    assert!(history.contains("moved"), "{history}");
    assert!(!history.contains("Immich"), "{history}");
    let bin = server.get("/api/safebin", &owner).json();
    let batch = bin.to_string();
    let batch = batch
        .split('"')
        .find(|w| {
            w.len() > 15 && w.chars().take(8).all(|c| c.is_ascii_digit()) && w.as_bytes()[8] == b'-'
        })
        .unwrap_or_else(|| panic!("no batch in {bin}"))
        .to_string();
    let back = server.post(
        "/api/safebin/put-back",
        &owner,
        &json!({"batch": batch}).to_string(),
    );
    assert_eq!(back.code, 200, "{}", String::from_utf8_lossy(&back.body));
    assert!(root.join("Photos/Trip 2019/a.jpg").exists());
    assert!(root.join("Photos/Trip 2019/0.jpg").exists());
    assert!(
        fake.heads().is_empty(),
        "Immich was asked after the list: {:?}",
        fake.heads()
    );
}

fn copies_of(list: &Value, path: &str) -> i64 {
    list["ready"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == path)
        .unwrap_or_else(|| panic!("{path} is not ready: {list}"))["copies"]
        .as_i64()
        .unwrap()
}

/// Safety MUST 1 of the T15 panel: "another copy" counts only what the Delete Plan would keep:
/// not the album's other ready items, not a copy binned since the scan.
#[test]
fn copies_count_only_what_would_stay() {
    let place = Place::new();
    // Two copies, both in the album; two copies, one binned since the scan; two copies, one
    // in the album.
    place.put("Photos/Trip 2019/a.jpg", &noise(1, 900));
    place.put("Old/a.jpg", &noise(1, 900));
    place.put("Photos/Trip 2019/0.jpg", &noise(2, 900));
    place.put("Old/0.jpg", &noise(2, 900));
    place.put("Photos/Trip 2019/1.jpg", &noise(3, 900));
    place.put("Keep/1.jpg", &noise(3, 900));
    let (server, owner) = owner_server(&place, "");
    let plan = server.post(
        "/api/cleanup/plan",
        &owner,
        &json!({"ask": {"kind": "things", "things": [{"place": "archive", "rel": hex_of(b"Old/0.jpg")}]}, "days": 30}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let root = place.root();
    let fake = fake_with(vec![
        asset_of(&root, "Photos/Trip 2019/a.jpg", 1),
        asset_of(&root, "Old/a.jpg", 2),
        asset_of(&root, "Photos/Trip 2019/0.jpg", 3),
        asset_of(&root, "Photos/Trip 2019/1.jpg", 4),
    ]);
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    assert_eq!(
        copies_of(&listed, "Photos/Trip 2019/a.jpg"),
        0,
        "its copy is in the album too"
    );
    assert_eq!(
        copies_of(&listed, "Old/a.jpg"),
        0,
        "its copy is in the album too"
    );
    assert_eq!(
        copies_of(&listed, "Photos/Trip 2019/0.jpg"),
        0,
        "its copy is in the Safe Bin"
    );
    assert_eq!(
        copies_of(&listed, "Photos/Trip 2019/1.jpg"),
        1,
        "Keep/1.jpg stays"
    );
}

/// The delete of the page, as DeleteDialog asks it: the ready refs and what the list showed.
fn delete_from_list(server: &Server, owner: &str, listed: &Value) -> (Reply, Value) {
    let ready = listed["ready"].as_array().unwrap();
    let things: Vec<Value> = ready
        .iter()
        .map(|r| json!({"place": "archive", "id": r["ref"]}))
        .collect();
    let facts: Vec<Value> = ready.iter().map(|r| r["listed"].clone()).collect();
    let plan = server.post(
        "/api/cleanup/plan",
        owner,
        &json!({"ask": {"kind": "things", "things": things, "listed": facts}, "days": 30})
            .to_string(),
    );
    let body = if plan.code == 200 {
        plan.json()
    } else {
        Value::Null
    };
    (plan, body)
}

/// Safety S1 of the T15 panel, raised to MUST 7: a file changed after the list was read is never
/// moved; the Plan or the run names it, and nothing moves.
#[test]
fn changed_since_listed_is_never_moved() {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", &noise(1, 900));
    place.put("Photos/Trip 2019/0.jpg", &noise(2, 900));
    // A copy, so the scan reads a.jpg whole and has its content's hash.
    place.put("Old/a.jpg", &noise(1, 900));
    let (server, owner) = owner_server(&place, "");
    let root = place.root();
    let fake = fake_with(vec![
        asset_of(&root, "Photos/Trip 2019/a.jpg", 1),
        asset_of(&root, "Photos/Trip 2019/0.jpg", 2),
    ]);
    save(&server, &owner, &fake);
    let a = root.join("Photos/Trip 2019/a.jpg");
    let zero = root.join("Photos/Trip 2019/0.jpg");
    // 1. Other bytes, the same size and time, written in place after the list: the Plan is
    //    made (it sees the same size, time and inode), the run reads the content and refuses.
    let listed = list(&server, &owner);
    assert_eq!(listed["ready"].as_array().unwrap().len(), 2, "{listed}");
    // The nanoseconds go as text: a page's numbers would round them (found in the screenshots).
    for r in listed["ready"].as_array().unwrap() {
        assert!(
            r["listed"]["mtime_ns"].is_string() && r["listed"]["ino"].is_string(),
            "{r}"
        );
    }
    let when = std::fs::metadata(&a).unwrap().modified().unwrap();
    std::fs::write(&a, noise(9, 900)).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&a)
        .unwrap()
        .set_modified(when)
        .unwrap();
    let (r, plan) = delete_from_list(&server, &owner, &listed);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 409, "{}", String::from_utf8_lossy(&run.body));
    assert_eq!(
        error_of(&run),
        "Photos > Trip 2019 > a.jpg changed since it was listed. Nothing was moved. Read the album again."
    );
    assert!(a.exists() && zero.exists(), "something was moved");
    // 2. Another size after the list: the Plan itself refuses, naming the file.
    std::fs::write(&a, noise(1, 900)).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&a)
        .unwrap()
        .set_modified(when)
        .unwrap();
    server.scan(&owner);
    let listed = list(&server, &owner);
    assert_eq!(listed["ready"].as_array().unwrap().len(), 2, "{listed}");
    std::fs::write(&zero, noise(2, 950)).unwrap();
    let (r, _) = delete_from_list(&server, &owner, &listed);
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(
        error_of(&r),
        "Photos > Trip 2019 > 0.jpg changed since it was listed. Nothing was moved. Read the album again."
    );
    assert!(a.exists() && zero.exists(), "something was moved");
    // 3. As listed (Immich sees the new size too): both go.
    server.scan(&owner);
    fake.set(|s| {
        s.items = vec![
            asset_of(&root, "Photos/Trip 2019/a.jpg", 1),
            asset_of(&root, "Photos/Trip 2019/0.jpg", 2),
        ]
    });
    let listed = list(&server, &owner);
    assert_eq!(listed["ready"].as_array().unwrap().len(), 2, "{listed}");
    let (r, plan) = delete_from_list(&server, &owner, &listed);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    assert!(
        !a.exists() && !zero.exists(),
        "{}",
        String::from_utf8_lossy(&run.body)
    );
}

/// A server as `owner_server` makes, with each Safe Bin move waiting `ms` first (a test build).
fn slow_owner_server(place: &Place, ms: u64) -> (Server, String) {
    let (server, _config) = serve_root(
        place,
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[("TIDYDRIVE_SLOW", format!("bin_move:{ms}"))],
    );
    let owner = server.login();
    server.scan(&owner);
    (server, owner)
}

/// Another size and other bytes, written in place: the same file (inode), changed.
fn rewrite(path: &std::path::Path, seed: u64) {
    let size = std::fs::metadata(path).unwrap().len() as usize;
    std::fs::write(path, noise(seed, size + 7)).unwrap();
}

fn history_texts(server: &Server, owner: &str) -> Vec<String> {
    server.get("/api/history", owner).json()["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["text"].as_str().unwrap_or("").to_string())
        .collect()
}

const LEFT: &str = "changed since it was listed, left in place";

/// A POST from another thread: the status and the whole JSON answer.
fn post_json_at(port: u16, path: &str, cookie: &str, body: &str) -> (u16, Value) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let host = format!("127.0.0.1:{port}");
    let text = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\nCookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(text.as_bytes()).unwrap();
    let mut all = Vec::new();
    s.read_to_end(&mut all).unwrap();
    let cut = all
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("an HTTP answer");
    let head = String::from_utf8_lossy(&all[..cut]).into_owned();
    assert!(
        !head
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked"),
        "{head}"
    );
    let code = head.split(' ').nth(1).unwrap().parse().unwrap();
    let answer = serde_json::from_slice(&all[cut + 4..])
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&all[cut + 4..]).into_owned()));
    (code, answer)
}

/// Safety S1 of the T15 panel, round 2 (planning's words): a file changed after the run's start
/// (a sync app writing it while the moves go) is looked at again at its own Safe Bin move and,
/// when its size, modified time, inode or content differ from the list, left where it is: not
/// counted as moved, named "changed since it was listed, left in place" in the run's end words
/// and in History. The files after it still go.
#[test]
fn changed_at_its_move_is_left_in_place() {
    let place = Place::new();
    for i in 0..3 {
        place.put(&format!("Photos/Trip 2019/{i}.jpg"), &noise(10 + i, 900));
    }
    let (server, owner) = slow_owner_server(&place, 2500);
    let root = place.root();
    let fake = fake_with(
        (0..3)
            .map(|i| asset_of(&root, &format!("Photos/Trip 2019/{i}.jpg"), i as usize + 1))
            .collect(),
    );
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    // The run moves the things in the order the delete names them: the list's order.
    let order = ready_paths(&listed);
    assert_eq!(order.len(), 3, "{listed}");
    let (r, plan) = delete_from_list(&server, &owner, &listed);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let body = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string();
    let (port, cookie) = (server.port, owner.clone());
    let run = std::thread::spawn(move || post_json_at(port, "/api/cleanup/run", &cookie, &body));
    // The first move waits 2.5 s, after the run's own checks under the lock: the second file is
    // written again now, before its turn.
    std::thread::sleep(Duration::from_millis(1000));
    for p in &order {
        assert!(root.join(p).exists(), "{p} moved before the change");
    }
    rewrite(&root.join(&order[1]), 77);
    let (code, end) = run.join().unwrap();
    assert_eq!(code, 200, "{end}");
    let text = end["text"].as_str().unwrap_or_default().to_string();
    println!("the run's end words: {text}");
    assert!(
        !root.join(&order[0]).exists(),
        "the first file stayed: {text}"
    );
    assert!(
        root.join(&order[1]).exists(),
        "the changed file was moved: {text}"
    );
    assert!(
        !root.join(&order[2]).exists(),
        "the file after it stayed: {text}"
    );
    let named = format!("{} {LEFT}.", order[1]);
    assert!(
        text.contains(&named),
        "the end words do not say {named:?}: {text}"
    );
    assert!(text.contains("moved 2 files"), "{text}");
    let history = history_texts(&server, &owner);
    println!("History: {history:?}");
    assert!(
        history.iter().any(|t| t.contains(&named)),
        "History does not say {named:?}: {history:?}"
    );
}

/// The same in a delete that runs as a job (more than 200 files): the changed file is left, the
/// job goes on and moves the rest, and the job's end words and History name it.
#[test]
fn changed_during_a_delete_job_is_left_in_place() {
    const MANY: usize = 205;
    let place = Place::new();
    for i in 0..MANY {
        place.put(
            &format!("Photos/Trip 2019/{i:03}.jpg"),
            &noise(1000 + i as u64, 300),
        );
    }
    let (server, owner) = slow_owner_server(&place, 40);
    let root = place.root();
    let fake = fake_with(
        (0..MANY)
            .map(|i| asset_of(&root, &format!("Photos/Trip 2019/{i:03}.jpg"), i + 1))
            .collect(),
    );
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    let order = ready_paths(&listed);
    assert_eq!(order.len(), MANY, "{listed}");
    let (r, plan) = delete_from_list(&server, &owner, &listed);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let pressed = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(
        pressed.code,
        200,
        "{}",
        String::from_utf8_lossy(&pressed.body)
    );
    let pressed = pressed.json();
    let id = pressed["job"]
        .as_i64()
        .unwrap_or_else(|| panic!("a job: {pressed}"));
    // Once the job is moving, a file well ahead of it is written again: the file before it is
    // still there, so the moves (in the list's order) have not reached it yet.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while root.join(&order[0]).exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the job did not start"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let target = 150;
    assert!(
        root.join(&order[target - 1]).exists(),
        "the job was too fast"
    );
    rewrite(&root.join(&order[target]), 77);
    let still_there: Vec<usize> = (0..MANY)
        .filter(|&i| i != target && root.join(&order[i]).exists())
        .collect();
    let job = loop {
        let j = server.get(&format!("/api/files/jobs/{id}"), &owner).json();
        if matches!(j["state"].as_str(), Some("done" | "stopped" | "failed")) {
            break j;
        }
        assert!(std::time::Instant::now() < deadline, "{j}");
        std::thread::sleep(Duration::from_millis(100));
    };
    println!("the job at its end: {job}");
    assert!(
        root.join(&order[target]).exists(),
        "the changed file was moved: {job}"
    );
    let left: Vec<&String> = (0..MANY)
        .filter(|&i| i != target && root.join(&order[i]).exists())
        .map(|i| &order[i])
        .collect();
    assert!(
        left.is_empty(),
        "the job did not go on: {left:?} stayed; {job}"
    );
    assert!(
        still_there.len() > 40,
        "the job had not far to go after the change"
    );
    let named = format!("{} {LEFT}.", order[target]);
    let text = job["message"].as_str().unwrap_or_default();
    assert!(
        text.contains(&named),
        "the job's end words do not say {named:?}: {job}"
    );
    assert_eq!(job["doneFiles"], (MANY - 1) as i64, "{job}");
    assert_eq!(job["skipped"], 1, "{job}");
    let history = history_texts(&server, &owner);
    assert!(
        history.iter().any(|t| t.contains(&named)),
        "History does not say {named:?}: {history:?}"
    );
}

/// Safety S1 round 2, the content alone: a listed file whose scan had its hash is written again
/// during the run with other bytes of the same size, and its modified time put back, so its
/// size, modified time and inode are as listed. Only the hash shows the change: it is left
/// where it is and named, and the rest go.
#[test]
fn changed_only_in_content_at_its_move_is_left_in_place() {
    let place = Place::new();
    for i in 0..3u64 {
        place.put(&format!("Photos/Trip 2019/{i}.jpg"), &noise(20 + i, 900));
        // The same size elsewhere, other bytes: the scan reads each listed file whole (so the
        // list has its hash), and no copy of it stays outside the list.
        place.put(&format!("Other/{i}.bin"), &noise(40 + i, 900));
    }
    let (server, owner) = slow_owner_server(&place, 4000);
    let root = place.root();
    let fake = fake_with(
        (0..3)
            .map(|i| asset_of(&root, &format!("Photos/Trip 2019/{i}.jpg"), i + 1))
            .collect(),
    );
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    let order = ready_paths(&listed);
    assert_eq!(order.len(), 3, "{listed}");
    let second = &listed["ready"][1];
    assert!(
        second["listed"]["hash"].is_string(),
        "the scan has no hash of {}: {second}",
        order[1]
    );
    assert_eq!(second["copies"], 0, "{second}");
    let (r, plan) = delete_from_list(&server, &owner, &listed);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let body = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string();
    let (port, cookie) = (server.port, owner.clone());
    let run = std::thread::spawn(move || post_json_at(port, "/api/cleanup/run", &cookie, &body));
    std::thread::sleep(Duration::from_millis(1500));
    for p in &order {
        assert!(root.join(p).exists(), "{p} moved before the change");
    }
    let target = root.join(&order[1]);
    let before = std::fs::metadata(&target).unwrap();
    let bytes = std::fs::read(&target).unwrap();
    let mut other = noise(99, bytes.len());
    if other == bytes {
        other[0] ^= 1;
    }
    std::fs::write(&target, &other).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&target)
        .unwrap()
        .set_modified(before.modified().unwrap())
        .unwrap();
    let after = std::fs::metadata(&target).unwrap();
    assert_eq!(
        (after.len(), after.mtime(), after.mtime_nsec(), after.ino()),
        (
            before.len(),
            before.mtime(),
            before.mtime_nsec(),
            before.ino()
        ),
        "size, modified time and inode as listed"
    );
    let (code, end) = run.join().unwrap();
    assert_eq!(code, 200, "{end}");
    let text = end["text"].as_str().unwrap_or_default().to_string();
    println!("the run's end words: {text}");
    assert!(
        !root.join(&order[0]).exists(),
        "the first file stayed: {text}"
    );
    assert!(target.exists(), "the changed file was moved: {text}");
    assert_eq!(std::fs::read(&target).unwrap(), other);
    assert!(
        !root.join(&order[2]).exists(),
        "the file after it stayed: {text}"
    );
    let named = format!("{} {LEFT}.", order[1]);
    assert!(
        text.contains(&named),
        "the end words do not say {named:?}: {text}"
    );
    let history = history_texts(&server, &owner);
    assert!(
        history.iter().any(|t| t.contains(&named)),
        "History does not say {named:?}: {history:?}"
    );
}

/// The end words name at most 20 files changed since the list, then say how many more.
#[test]
fn more_than_twenty_changed_are_named_twenty_then_counted() {
    const MANY: usize = 25;
    const CHANGED: usize = 23;
    let place = Place::new();
    for i in 0..MANY {
        place.put(
            &format!("Photos/Trip 2019/{i:02}.jpg"),
            &noise(300 + i as u64, 500),
        );
    }
    let (server, owner) = slow_owner_server(&place, 4000);
    let root = place.root();
    let fake = fake_with(
        (0..MANY)
            .map(|i| asset_of(&root, &format!("Photos/Trip 2019/{i:02}.jpg"), i + 1))
            .collect(),
    );
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    let order = ready_paths(&listed);
    assert_eq!(order.len(), MANY, "{listed}");
    let (r, plan) = delete_from_list(&server, &owner, &listed);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let body = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string();
    let (port, cookie) = (server.port, owner.clone());
    let run = std::thread::spawn(move || post_json_at(port, "/api/cleanup/run", &cookie, &body));
    std::thread::sleep(Duration::from_millis(1500));
    for p in &order {
        assert!(root.join(p).exists(), "{p} moved before the change");
    }
    // The first file waits at its move; the next 23 are written again before their turn.
    for p in &order[1..=CHANGED] {
        rewrite(&root.join(p), 7);
    }
    let (code, end) = run.join().unwrap();
    assert_eq!(code, 200, "{end}");
    let text = end["text"].as_str().unwrap_or_default().to_string();
    println!("the run's end words: {text}");
    assert!(!root.join(&order[0]).exists(), "{text}");
    assert!(!root.join(&order[MANY - 1]).exists(), "{text}");
    for (k, p) in order[1..=CHANGED].iter().enumerate() {
        assert!(root.join(p).exists(), "{p} was moved: {text}");
        let named = format!("{p} {LEFT}.");
        if k < 20 {
            assert!(
                text.contains(&named),
                "the end words do not name {p}: {text}"
            );
        } else {
            assert!(!text.contains(&named), "more than 20 named: {p}: {text}");
        }
    }
    // Ruling CE: the overflow reads as a sentence.
    let more = format!(
        " {} more files changed since they were listed and were left in place.",
        CHANGED - 20
    );
    assert!(
        text.contains(&more),
        "the end words do not say {more:?}: {text}"
    );
    assert!(!text.contains("files more"), "{text}");
    assert_eq!(text.matches(LEFT).count(), 20, "{text}");
    // Two files moved: the only-copy words are said of both (group 4 panel, safety S3).
    assert!(
        text.contains("They were the only copies, so they stay until they are deleted by hand.")
            && !text.contains("It was the only copy"),
        "{text}"
    );
    let history = history_texts(&server, &owner);
    assert!(
        history.iter().any(|t| t.contains(&more)),
        "History does not say {more:?}: {history:?}"
    );
}
