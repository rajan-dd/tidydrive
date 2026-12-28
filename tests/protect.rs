//! Leave-alone rules and Protect marks: nothing that must stay is ever listed as extra, and
//! no mark is ever lost.

mod common;
#[path = "common/server.rs"]
mod running;

use common::*;
use running::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use tidydrive::config::Config;
use tidydrive::marks::{self, NewMark};
use tidydrive::shield::MarkKind;
use tidydrive::{db, scan};

type Paths = BTreeSet<Vec<u8>>;

/// The path below the root of one line of an export.
fn below(root: &Path, member: &Value) -> Vec<u8> {
    let full = hex::decode(member["pathHex"].as_str().unwrap()).unwrap();
    full[root.as_os_str().len() + 1..].to_vec()
}

fn is_in(path: &[u8], dir: &[u8]) -> bool {
    path == dir || (path.starts_with(dir) && path.get(dir.len()) == Some(&b'/'))
}

/// Every file that following the whole export would remove.
fn doomed(place: &Place, export: &Value) -> Paths {
    let (files, _) = read_all(&place.root());
    let lines: Vec<Vec<u8>> = export["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["members"].as_array().unwrap())
        .filter(|m| m["role"] == "extra" || m["role"] == "in_extra")
        .map(|m| below(&place.root(), m))
        .collect();
    files
        .into_keys()
        .filter(|f| lines.iter().any(|l| is_in(f, l)))
        .collect()
}

/// Every content that is in the tree is still there without the doomed files.
fn no_content_is_lost(place: &Place, doomed: &Paths) {
    let (files, _) = read_all(&place.root());
    let left: HashSet<_> = files
        .iter()
        .filter(|(p, _)| !doomed.contains(*p))
        .map(|(_, s)| s.content)
        .collect();
    for (path, seen) in &files {
        assert!(left.contains(&seen.content), "lost {}", db::lossy(path));
    }
}

fn text(paths: &Paths) -> BTreeSet<String> {
    paths.iter().map(|p| db::lossy(p)).collect()
}

fn find_group(server: &Server, cookie: &str, has: &str) -> Value {
    let list = server.get("/api/findings?min=0&left=1", cookie).json();
    for row in list["rows"].as_array().unwrap() {
        let one = server
            .get(&format!("/api/finding/{}", row["id"]), cookie)
            .json();
        if one["list"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["path"] == has)
        {
            return one;
        }
    }
    panic!("no finding holds {has}: {list}");
}

fn copy_in<'v>(finding: &'v Value, path: &str) -> &'v Value {
    finding["list"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["path"] == path)
        .unwrap()
}

fn set_mark(server: &Server, cookie: &str, body: Value) -> Value {
    let reply = server.post("/api/protect", cookie, &body.to_string());
    assert_eq!(reply.code, 200, "{}", String::from_utf8_lossy(&reply.body));
    reply.json()
}

/// Marks one copy in a finding, named by its path.
fn mark_copy(server: &Server, cookie: &str, kind: &str, path: &str, up: usize) {
    let finding = find_group(server, cookie, path);
    let item = copy_in(&finding, path)["item"].clone();
    set_mark(
        server,
        cookie,
        json!({"kind": kind, "group": finding["id"], "item": item, "up": up}),
    );
}

#[test]
fn no_export_lists_version_history_or_program_data() {
    let place = Place::new();
    plant(&place);
    plant_traps(&place);
    let (_, before) = read_all(&place.root());
    let (server, _) = serve(&place, "traps", "", TRAP_RULE);
    let cookie = server.login();
    server.scan(&cookie);
    let export = server.export(&cookie);
    let gone = doomed(&place, &export);
    for path in &gone {
        assert!(!is_trap(path), "{} would go", db::lossy(path));
    }
    no_content_is_lost(&place, &gone);

    // A copy that is left alone is never why the last ordinary copy can go.
    let (files, _) = read_all(&place.root());
    let ordinary = |p: &[u8]| !is_trap(p);
    let left: HashSet<_> = files
        .iter()
        .filter(|(p, _)| ordinary(p) && !gone.contains(*p))
        .map(|(_, s)| s.content)
        .collect();
    for (path, seen) in files.iter().filter(|(p, _)| ordinary(p)) {
        assert!(left.contains(&seen.content), "{}", db::lossy(path));
    }

    // The folders with version history stay, but the ordinary files in the copy can go.
    let gone = text(&gone);
    for path in [
        "Backup 2020/site/index.html",
        "Backup 2020/site/img/logo.png",
        "Code/tool - Copy/main.c",
        "Old/Vendor/engine.dll",
        "Old/Vendor/data/cache.bin",
    ] {
        assert!(gone.contains(path), "{path} could go: {gone:?}");
    }
    for path in [
        "Old/loose-x.i",
        "Programs/Vendor/engine.dll",
        "Work/site/index.html",
    ] {
        assert!(!gone.contains(path), "{path}");
    }
    assert_eq!(
        gone.iter().filter(|p| p.contains("a.bin")).count(),
        2,
        "look-alike names"
    );

    // What the pages say agrees: the space is exactly that of the files that can go.
    let bytes: u64 = {
        let gone = doomed(&place, &export);
        let mut inodes: HashMap<u64, u64> = HashMap::new();
        for p in &gone {
            inodes.insert(files[p].inode, files[p].size);
        }
        inodes.values().sum()
    };
    let home = server.get("/api/home", &cookie).json();
    assert_eq!(home["space"].as_u64(), Some(bytes));

    let site = find_group(&server, &cookie, "Work/site");
    assert_eq!(
        (&site["guard"], &site["reclaimable"]),
        (&json!("leave"), &json!(0))
    );
    assert_eq!(
        copy_in(&site, "Backup 2020/site")["leave"],
        json!({"label": "version history", "inside": true})
    );
    let vendor = find_group(&server, &cookie, "Programs/Vendor");
    let app = copy_in(&vendor, "Backups/AppData/Vendor");
    assert_eq!(app["role"], "leave");
    assert_eq!(
        app["leave"],
        json!({"label": "program data", "inside": false})
    );
    assert_eq!(copy_in(&vendor, "Programs/Vendor")["role"], "keep");
    assert_eq!(copy_in(&vendor, "Old/Vendor")["role"], "extra");

    // Findings with nothing to remove are out of the list, and counted, until asked for.
    let usual = server.get("/api/findings?min=0", &cookie).json();
    let with = server.get("/api/findings?min=0&left=1", &cookie).json();
    let n = |v: &Value, k: &str| v[k].as_i64().unwrap();
    assert!(n(&usual, "leftAlone") > 0);
    assert_eq!(
        n(&with, "total"),
        n(&usual, "total") + n(&usual, "leftAlone")
    );
    assert_eq!(home["leftAlone"], usual["leftAlone"]);
    let rows = |v: &Value| v["rows"].as_array().unwrap().clone();
    assert!(rows(&usual).iter().all(|r| r["guard"] != "leave"));
    assert!(rows(&with).iter().any(|r| r["guard"] == "leave"));
    let csv = server.get(&format!("/api/exports/{}/csv", 1), &cookie).body;
    assert!(
        String::from_utf8(csv)
            .unwrap()
            .contains("leave alone: program data")
    );
    let (_, after) = read_all(&place.root());
    assert_eq!(before, after);
}

#[test]
fn turning_the_rules_off_or_on_settles_again_and_retires_old_exports() {
    let place = Place::new();
    plant_traps(&place);
    let (server, _) = serve(
        &place,
        "rules",
        "",
        "[[root.leave_alone]]\nname='nothing'\nlabel='x'\n",
    );
    let cookie = server.login();
    server.scan(&cookie);
    let export = server.export(&cookie);
    let gone = doomed(&place, &export);
    assert!(
        gone.iter().any(|p| p.starts_with(b"Backups/AppData/")),
        "no rule yet"
    );
    drop(server);
    // A new rule, and no new scan.
    let (server, _) = serve(&place, "rules", "", TRAP_RULE);
    let cookie = server.login();
    assert_eq!(server.get("/api/exports/1/csv", &cookie).code, 410);
    assert_eq!(
        server.get("/api/exports", &cookie).json()[0]["outdated"],
        true
    );
    let vendor = find_group(&server, &cookie, "Programs/Vendor");
    assert_eq!(copy_in(&vendor, "Backups/AppData/Vendor")["role"], "leave");
    let gone = doomed(&place, &server.export(&cookie));
    assert!(!gone.iter().any(|p| is_trap(p)));
    assert_eq!(server.get("/api/exports/2/csv", &cookie).code, 200);
}

#[test]
fn marks_outlive_rescans_restarts_exports_and_a_new_index() {
    let place = Place::new();
    plant(&place);
    for i in 0..3 {
        place.put(&format!("many/a{i}/same.bin"), &noise(90, 25_000));
        place.put(&format!("many/a{i}/own.bin"), &noise(200 + i, 1000));
        place.put(&format!("trip{i}/one.jpg"), &noise(91, 35_000));
        place.put(&format!("trip{i}/day/two.jpg"), &noise(92, 36_000));
        place.put(&format!("flat{i}/f.bin"), &noise(93, 12_345));
        place.put(&format!("flat{i}/below/g.bin"), &noise(94, 23_456));
    }
    let (server, config) = serve(&place, "marks", "", "");
    let cookie = server.login();
    server.scan(&cookie);
    let start = server.get("/api/home", &cookie).json()["space"]
        .as_i64()
        .unwrap();
    let first = server.export(&cookie);
    assert!(doomed(&place, &first).contains(b"huge/two.bin".as_slice()));
    assert_eq!(server.get("/api/exports/1/csv", &cookie).code, 200);

    // All four kinds, on copies that the first export would remove.
    mark_copy(&server, &cookie, "copy", "huge/two.bin", 0);
    assert_eq!(
        server.get("/api/exports/1/csv", &cookie).code,
        410,
        "an older export"
    );
    mark_copy(&server, &cookie, "same", "many/a1/same.bin", 0);
    mark_copy(&server, &cookie, "folder", "flat1", 0);
    set_mark(&server, &cookie, json!({"kind": "tree", "path": "trip2"}));
    assert_eq!(
        server
            .post(
                "/api/protect",
                &cookie,
                "{\"kind\":\"tree\",\"path\":\"trip2\"}"
            )
            .code,
        409,
        "the same mark twice"
    );

    let stays: BTreeSet<String> = [
        "huge/two.bin",
        "many/a0/same.bin",
        "many/a1/same.bin",
        "many/a2/same.bin",
        "flat1/f.bin",
        "trip2/one.jpg",
        "trip2/day/two.jpg",
    ]
    .map(String::from)
    .into();
    let check = |server: &Server, cookie: &str, place: &Place| {
        let gone = doomed(place, &server.export(cookie));
        no_content_is_lost(place, &gone);
        let gone = text(&gone);
        assert!(gone.is_disjoint(&stays), "{gone:?}");
        for p in &stays {
            assert!(place.root().join(p).exists());
        }
        let marks = server.get("/api/protected", cookie).json();
        let rows = marks["rows"].as_array().unwrap().clone();
        assert_eq!(rows.len(), 4, "{marks}");
        rows
    };
    let rows = check(&server, &cookie, &place);
    let words: Vec<(&str, &str, &str)> = rows
        .iter()
        .map(|r| {
            (
                r["kind"].as_str().unwrap(),
                r["state"].as_str().unwrap(),
                r["path"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        words,
        [
            ("tree", "ok", "trip2"),
            ("folder", "ok", "flat1"),
            ("same", "ok", "many/a1/same.bin"),
            ("copy", "ok", "huge/two.bin")
        ]
    );
    assert_eq!(
        (&rows[0]["files"], &rows[2]["files"]),
        (&json!(2), &json!(3))
    );
    assert!(
        rows.iter()
            .all(|r| r["setBy"] == "admin" && r["created"].as_i64() > Some(0))
    );
    // The marked copy is the one to keep, so the other one can go instead.
    let huge = find_group(&server, &cookie, "huge/two.bin");
    assert_eq!(copy_in(&huge, "huge/two.bin")["role"], "keep");
    assert_eq!(copy_in(&huge, "huge/one.bin")["role"], "extra");
    assert_eq!(huge["reason"], "Protected: you protected this copy.");
    // Every copy protected: shown as such, and it frees nothing.
    let many = find_group(&server, &cookie, "many/a0/same.bin");
    assert_eq!(
        (&many["guard"], &many["reclaimable"]),
        (&json!("protected"), &json!(0))
    );
    let after = server.get("/api/home", &cookie).json();
    assert_eq!(after["marks"], 4);
    assert!(after["space"].as_i64().unwrap() <= start);

    // Two scans, a spot-check and a restart in between; files added later are covered too.
    server.scan(&cookie);
    place.put("trip2/day/later/new.jpg", &noise(95, 45_000));
    // With files of its own, so that the other folder is not the fuller one.
    place.put("trip2/day/later/own1.jpg", &noise(98, 3000));
    place.put("trip2/day/later/own2.jpg", &noise(99, 3100));
    place.put("a-better-name/new.jpg", &noise(95, 45_000));
    place.put("a-better-name/own.bin", &noise(96, 1000));
    place.put("elsewhere/own.bin", &noise(97, 1000));
    place.put("elsewhere/same.bin", &noise(90, 25_000));
    server.scan(&cookie);
    assert_eq!(server.post("/api/spotcheck/new", &cookie, "{}").code, 200);
    let rows = check(&server, &cookie, &place);
    assert_eq!(rows[2]["files"], 4, "a copy found later");
    assert_eq!(rows[0]["files"], 5);
    let new = find_group(&server, &cookie, "a-better-name/new.jpg");
    assert_eq!(copy_in(&new, "trip2/day/later/new.jpg")["role"], "keep");
    let many = find_group(&server, &cookie, "elsewhere/same.bin");
    assert_eq!(
        copy_in(&many, "elsewhere/same.bin")["mark"]["label"],
        "all copies of this file"
    );
    drop(server);
    let (server, _) = serve(&place, "marks", "", "");
    let cookie = server.login();
    let rows = check(&server, &cookie, &place);
    drop(server);

    // The index is lost; the file beside it brings every mark back.
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{end}", config.db_path().display()));
    }
    let (server, config) = serve(&place, "marks", "", "");
    let cookie = server.login();
    server.scan(&cookie);
    let again = check(&server, &cookie, &place);
    let same = |rows: &[Value]| -> Vec<Value> {
        rows.iter()
            .map(|r| json!([r["kind"], r["path"], r["setBy"], r["created"], r["files"]]))
            .collect()
    };
    assert_eq!(same(&rows), same(&again));
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(config.marks_path())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(!config.marks_path().with_extension("json.part").exists());
}

#[test]
fn a_protected_thing_that_changes_or_goes_keeps_its_mark_and_says_so() {
    let place = Place::new();
    for d in ["a", "b", "c"] {
        place.put(&format!("{d}/one.bin"), &noise(1, 9000));
        place.put(&format!("{d}/two.bin"), &noise(2, 9500));
    }
    place.put("x1.bin", &noise(3, 7000));
    place.put("x2.bin", &noise(3, 7000));
    place.put("x3.bin", &noise(3, 7000));
    let (server, _) = serve(&place, "changes", "", "");
    let cookie = server.login();
    server.scan(&cookie);
    mark_copy(&server, &cookie, "copy", "x1.bin", 0);
    mark_copy(&server, &cookie, "same", "x2.bin", 0);
    set_mark(&server, &cookie, json!({"kind": "tree", "path": "b"}));
    set_mark(&server, &cookie, json!({"kind": "folder", "path": "c"}));
    let state = || -> Vec<(String, String)> {
        server.get("/api/protected", &cookie).json()["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["kind"].as_str().unwrap().into(),
                    r["state"].as_str().unwrap().into(),
                )
            })
            .collect()
    };
    let is = |want: [(&str, &str); 4]| want.map(|(a, b)| (a.to_string(), b.to_string())).to_vec();
    assert_eq!(
        state(),
        is([
            ("folder", "ok"),
            ("tree", "ok"),
            ("same", "ok"),
            ("copy", "ok")
        ])
    );

    place.put("x1.bin", &noise(4, 7100));
    std::fs::remove_file(place.root().join("b/one.bin")).unwrap();
    std::fs::remove_dir_all(place.root().join("c")).unwrap();
    server.scan(&cookie);
    assert_eq!(
        state(),
        is([
            ("folder", "gone"),
            ("tree", "fewer"),
            ("same", "fewer"),
            ("copy", "changed")
        ])
    );
    let rows = server.get("/api/protected", &cookie).json();
    assert_eq!(rows["rows"][1]["gone"], 1);
    std::fs::remove_file(place.root().join("x1.bin")).unwrap();
    server.scan(&cookie);
    assert_eq!(state()[3], ("copy".into(), "gone".into()));
    // It is back: the mark counts again by itself.
    place.put("x1.bin", &noise(3, 7000));
    place.put("c/one.bin", &noise(1, 9000));
    server.scan(&cookie);
    let now = state();
    assert_eq!(now[2].1, "ok");
    assert_eq!(now[3].1, "ok");
    assert_eq!(
        copy_in(&find_group(&server, &cookie, "c/one.bin"), "c/one.bin")["mark"]["label"],
        "files in c"
    );
}

/// Marks on a few things must not cost the space of everything around them.
#[test]
fn a_protected_copy_lets_the_other_copies_of_it_go() {
    let place = Place::new();
    for top in ["a", "Backup 1", "Old/b"] {
        for sub in ["x", "y", "z"] {
            place.put(
                &format!("{top}/{sub}/f.bin"),
                &noise(sub.len() as u64 + sub.as_bytes()[0] as u64, 10_000),
            );
            place.put(
                &format!("{top}/{sub}/own.bin"),
                &noise(sub.as_bytes()[0] as u64 * 7, 2_000),
            );
        }
    }
    let config = place.config("");
    let conn = place.scan(&config);
    let root = scan::root_id(&conn, &config).unwrap();
    for (kind, path) in [
        (MarkKind::Tree, b"Backup 1/x".as_slice()),
        (MarkKind::Copy, b"Old/b/y/f.bin"),
        (MarkKind::Copy, b"a/z/f.bin"),
    ] {
        add(&conn, &config, root, kind, path, None);
    }
    let dirs: Vec<Vec<u8>> = groups(&conn, "folder", "nested=0 AND m.role='extra'")
        .into_iter()
        .flatten()
        .collect();
    let want: BTreeSet<String> = [
        "a/x",
        "Old/b/x",
        "a/y",
        "Backup 1/y",
        "Backup 1/z",
        "Old/b/z",
    ]
    .map(String::from)
    .into();
    assert_eq!(text(&dirs.into_iter().collect()), want);
}

/// The marks on one thing, so that a mark can be removed where it shows: each kind, on a file
/// and on a folder, and none that only looks alike.
#[test]
fn the_marks_on_one_thing_are_told() {
    let place = Place::new();
    for d in ["Photos/Trip 2019", "Photos copy/Trip 2019", "Old/Trip 2019"] {
        place.put(&format!("{d}/a.jpg"), &noise(1, 9000));
        place.put(&format!("{d}/b.jpg"), &noise(2, 9500));
        // A file of its own above it, so that the finding is the folder "Trip 2019" itself.
        let top = d.split('/').next().unwrap();
        place.put(&format!("{top}/own.txt"), &noise(d.len() as u64 + 50, 700));
    }
    let (server, _) = serve(&place, "on", "", "");
    let cookie = server.login();
    server.scan(&cookie);
    let on = |what: &str, id: &Value| -> (Vec<Value>, Vec<Value>) {
        let r = server.get(&format!("/api/protect/on/{what}/{id}"), &cookie);
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
        let kinds = |v: &Value| {
            v.as_array()
                .unwrap()
                .iter()
                .map(|m| m["kind"].clone())
                .collect()
        };
        (kinds(&r.json()["rows"]), kinds(&r.json()["inside"]))
    };
    let trip = find_group(&server, &cookie, "Photos/Trip 2019");
    let dir = |path: &str| copy_in(&trip, path)["item"].clone();
    let file = |path: &str| {
        let top = path.rsplit_once('/').unwrap();
        let rows = server
            .get(&format!("/api/panel/{}", dir(top.0)), &cookie)
            .json();
        rows["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == top.1)
            .unwrap()["id"]
            .clone()
    };
    let (photo, copy) = ("Photos/Trip 2019", "Photos copy/Trip 2019");
    assert_eq!(on("folder", &dir(photo)), (vec![], vec![]));

    for (kind, path) in [
        ("tree", "Photos"),
        ("folder", photo),
        ("copy", "Photos/Trip 2019/a.jpg"),
        ("same", "Photos/Trip 2019/b.jpg"),
    ] {
        set_mark(&server, &cookie, json!({"kind": kind, "path": path}));
    }
    let v = |k: &[&str]| k.iter().map(|k| json!(k)).collect::<Vec<_>>();
    assert_eq!(
        on("file", &file("Photos/Trip 2019/a.jpg")),
        (v(&["copy", "folder", "tree"]), vec![])
    );
    assert_eq!(
        on("file", &file("Photos/Trip 2019/b.jpg")),
        (v(&["same", "folder", "tree"]), vec![])
    );
    assert_eq!(
        on("folder", &dir(photo)),
        (v(&["tree"]), v(&["copy", "same", "folder"]))
    );
    // "Photos copy" only starts like "Photos"; its b.jpg has the content that is protected.
    assert_eq!(
        on("file", &file("Photos copy/Trip 2019/a.jpg")),
        (vec![], vec![])
    );
    assert_eq!(
        on("file", &file("Photos copy/Trip 2019/b.jpg")),
        (v(&["same"]), vec![])
    );
    assert_eq!(on("folder", &dir(copy)), (vec![], v(&["same"])));

    // The narrowest first, whenever it was set; the top folder is the widest. Figures only when
    // they are asked for.
    set_mark(&server, &cookie, json!({"kind": "tree", "path": ""}));
    set_mark(&server, &cookie, json!({"kind": "tree", "path": photo}));
    let route = format!("/api/protect/on/file/{}", file("Photos/Trip 2019/a.jpg"));
    let paths = |r: Value| -> Vec<String> {
        r["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["path"].as_str().unwrap().into())
            .collect()
    };
    let quick = server.get(&route, &cookie).json();
    assert!(quick["rows"][0]["files"].is_null() && quick["rows"][0]["id"].is_i64());
    let told = server.get(&format!("{route}?figures=1"), &cookie).json();
    assert_eq!(told["rows"][1]["files"], 2, "{told}");
    assert_eq!(paths(quick), paths(told.clone()));
    assert_eq!(
        paths(told),
        [
            "Photos/Trip 2019/a.jpg",
            photo,
            photo,
            "Photos",
            "the top folder"
        ]
    );
    let all = server.get("/api/protected", &cookie).json();
    for m in all["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["path"] == "the top folder")
    {
        let id = &m["id"];
        assert_eq!(
            server
                .post(
                    &format!("/api/protect/{id}/remove"),
                    &cookie,
                    "{\"confirm\":true}"
                )
                .code,
            200
        );
    }

    // The answer has what the page needs to remove it, and then it is gone from here.
    let b = file("Photos copy/Trip 2019/b.jpg");
    let one = server
        .get(&format!("/api/protect/on/file/{b}"), &cookie)
        .json();
    let id = &one["rows"][0]["id"];
    let gone = server.post(
        &format!("/api/protect/{id}/remove"),
        &cookie,
        "{\"confirm\":true}",
    );
    assert_eq!(gone.code, 200);
    assert_eq!(on("file", &b), (vec![], vec![]));
    for bad in ["file/999999", "folder/999999", "drive/1"] {
        assert_eq!(
            server.get(&format!("/api/protect/on/{bad}"), &cookie).code,
            404
        );
    }
    // Removing is the owner's, so a viewer of everything is not told either.
    let neha = server.person(&cookie, "Neha", "viewer", &[]);
    assert_eq!(
        server.get(&format!("/api/protect/on/file/{b}"), &neha).code,
        403
    );
}

#[test]
fn requests_to_protect_are_checked() {
    let place = Place::new();
    plant(&place);
    let (server, config) = serve(&place, "asks", "", "");
    for (method, path) in [
        ("GET", "/api/protected"),
        ("GET", "/api/protect/folders/1/1"),
        ("GET", "/api/protect/on/file/1"),
        ("POST", "/api/protect"),
        ("POST", "/api/protect/1/remove"),
    ] {
        let reply = match method {
            "GET" => server.get(path, "tidydrive=00"),
            _ => server.post(
                path,
                "",
                "{\"kind\":\"tree\",\"path\":\"Photos\",\"confirm\":true}",
            ),
        };
        assert_eq!(reply.code, 401, "{path}");
    }
    let cookie = server.login();
    server.scan(&cookie);
    let host = server.host();
    let forged = |path: &str, headers: &[(&str, &str)]| {
        let mut all = vec![("Host", host.as_str()), ("Cookie", cookie.as_str())];
        all.extend(headers);
        server
            .raw(
                "POST",
                path,
                &all,
                "{\"kind\":\"tree\",\"path\":\"Photos\",\"confirm\":true}",
            )
            .code
    };
    for path in ["/api/protect", "/api/protect/1/remove"] {
        assert_eq!(forged(path, &[("X-TidyDrive", "1")]), 403);
        assert_eq!(
            forged(
                path,
                &[("X-TidyDrive", "1"), ("Origin", "http://evil.example")]
            ),
            403
        );
        assert_eq!(forged(path, &[("Origin", &format!("http://{host}"))]), 403);
    }
    let ask = |body: &str| server.post("/api/protect", &cookie, body).code;
    assert_eq!(ask("{\"kind\":\"tree\",\"path\":\"no/such\"}"), 404);
    assert_eq!(
        ask("{\"kind\":\"tree\",\"path\":\"Private-configs\"}"),
        404,
        "hidden"
    );
    assert_eq!(ask("{\"kind\":\"all\",\"path\":\"Photos\"}"), 400);
    assert_eq!(ask("{\"kind\":\"copy\",\"path\":\"Photos/no.jpg\"}"), 404);
    assert_eq!(
        ask("{\"kind\":\"copy\",\"path\":\"Private-configs/vpn.conf\"}"),
        404
    );
    assert_eq!(ask("{\"kind\":\"same\",\"path\":\"near/middle.jpg\"}"), 200);
    assert_eq!(
        ask("{\"kind\":\"same\",\"path\":\"links/only.bin\"}"),
        409,
        "no known content"
    );
    assert_eq!(
        ask("{\"kind\":\"copy\",\"path\":\"Photos/sub/b.jpg\"}"),
        200
    );
    assert_eq!(ask("{\"kind\":\"tree\"}"), 400);
    assert_eq!(ask("{\"kind\":\"copy\",\"group\":99999,\"item\":1}"), 404);
    let photos = find_group(&server, &cookie, "Photos");
    let copy = copy_in(&photos, "Backup 2019/Photos").clone();
    let body = |kind: &str, up: i64| {
        json!({"kind": kind, "group": photos["id"], "item": copy["item"], "up": up}).to_string()
    };
    assert_eq!(ask(&body("same", 0)), 404, "a folder has no such kind");
    assert_eq!(ask(&body("tree", 3)), 404, "above the root");
    let choices = server
        .get(
            &format!("/api/protect/folders/{}/{}", photos["id"], copy["item"]),
            &cookie,
        )
        .json();
    let names: Vec<&str> = choices["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["Backup 2019/Photos", "Backup 2019", "the top folder"]
    );
    assert_eq!(ask(&body("tree", 1)), 200);
    let rows = server.get("/api/protected", &cookie).json()["rows"].clone();
    assert_eq!(rows[0]["path"], "Backup 2019");
    for row in &rows.as_array().unwrap()[1..] {
        let body = "{\"confirm\":true}";
        assert_eq!(
            server
                .post(&format!("/api/protect/{}/remove", row["id"]), &cookie, body)
                .code,
            200
        );
    }
    let id = &rows[0]["id"];
    // Protected, the backup is the one to keep.
    let photos = find_group(&server, &cookie, "Photos");
    assert_eq!(copy_in(&photos, "Backup 2019/Photos")["role"], "keep");
    // Removing needs the confirm step, and then everything is as before.
    let remove = |body: &str| {
        server
            .post(&format!("/api/protect/{id}/remove"), &cookie, body)
            .code
    };
    assert_eq!(remove("{}"), 400);
    assert_eq!(remove("{\"confirm\":true}"), 200);
    assert_eq!(remove("{\"confirm\":true}"), 404);
    let photos = find_group(&server, &cookie, "Photos");
    assert_eq!(copy_in(&photos, "Photos")["role"], "keep");
    let saved: Value =
        serde_json::from_slice(&std::fs::read(config.marks_path()).unwrap()).unwrap();
    assert_eq!(saved["marks"], json!([]));
    let log = std::fs::read_to_string(&server.log).unwrap();
    assert!(!log.contains("Backup 2019"), "the log names no path");
}

#[test]
fn a_mark_set_during_a_scan_counts_when_it_ends() {
    let place = Place::new();
    for n in ["a", "b", "c"] {
        place.put(&format!("{n}/f.bin"), &noise(1, 50_000));
    }
    let (server, _) = serve(&place, "during", "", "");
    let cookie = server.login();
    server.scan(&cookie);
    server.post("/api/pause", &cookie, "{}");
    server.post("/api/scan/start", &cookie, "{}");
    let reply = set_mark(&server, &cookie, json!({"kind": "tree", "path": "c"}));
    assert_eq!(reply["settled"], false);
    let finding = find_group(&server, &cookie, "c");
    assert_eq!(
        copy_in(&finding, "c")["mark"]["label"],
        "all of c",
        "shown at once"
    );
    server.post("/api/resume", &cookie, "{}");
    server.wait_for(&cookie, "/api/progress", |p| p["state"] == "done");
    let finding = find_group(&server, &cookie, "c");
    assert_eq!(copy_in(&finding, "c")["role"], "keep");
    let gone = doomed(&place, &server.export(&cookie));
    assert!(!gone.contains(b"c/f.bin".as_slice()) && gone.len() == 2);
}

#[test]
fn an_unreadable_marks_file_is_never_taken_for_no_marks() {
    let place = Place::new();
    place.put("a/f.bin", &noise(1, 5000));
    place.put("b/f.bin", &noise(1, 5000));
    let config = place.config("");
    let conn = place.scan(&config);
    let root = scan::root_id(&conn, &config).unwrap();
    add(&conn, &config, root, MarkKind::Tree, b"b", None);
    drop(conn);
    std::fs::write(config.marks_path(), "{ broken").unwrap();

    // The index still has the mark: the bad file is kept aside and a good one written.
    let mut conn = db::create(&config.db_path()).unwrap();
    marks::start(&mut conn, &config, root).unwrap();
    assert_eq!(marks::count_in_file(&config.marks_path()).unwrap(), 1);
    let aside = std::fs::read_dir(&config.data_dir)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("unreadable")
        })
        .count();
    assert_eq!(aside, 1);
    drop(conn);

    // A new index and a bad file: refuse to start, and leave the file as it is.
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{end}", config.db_path().display()));
    }
    for bad in ["{ broken", "{\"note\":\"\",\"version\":9,\"marks\":[]}"] {
        std::fs::write(config.marks_path(), bad).unwrap();
        let mut conn = db::create(&config.db_path()).unwrap();
        let root = scan::root_id(&conn, &config).unwrap();
        assert!(marks::start(&mut conn, &config, root).is_err());
        assert_eq!(std::fs::read_to_string(config.marks_path()).unwrap(), bad);
    }
}

#[test]
fn an_index_of_the_version_before_is_brought_up_to_date() {
    let place = Place::new();
    plant_traps(&place);
    let config = place.config("");
    let conn = place.scan(&config);
    // What the version before did not have, and what it would have said.
    conn.execute_batch(
        "DROP TABLE protect_marks; DELETE FROM settings;
         ALTER TABLE groups DROP COLUMN guard; ALTER TABLE group_members DROP COLUMN leave_label;
         ALTER TABLE group_members DROP COLUMN mark_label; ALTER TABLE group_members DROP COLUMN inside;
         ALTER TABLE export_jobs DROP COLUMN shield;
         UPDATE group_members SET role='extra' WHERE keeper=0;
         INSERT INTO export_jobs(created,state) VALUES(1,'done');",
    )
    .unwrap();
    drop(conn);
    let mut conn = db::create(&config.db_path()).unwrap();
    let root = scan::root_id(&conn, &config).unwrap();
    marks::start(&mut conn, &config, root).unwrap();
    for group in groups(&conn, "file", "m.role='extra'") {
        for path in group {
            let parts = path.split(|b| *b == b'/').collect::<Vec<_>>();
            assert!(!parts.contains(&b".svn".as_slice()) && !parts.contains(&b".git".as_slice()));
        }
    }
    let old: i64 = conn
        .query_row("SELECT shield FROM export_jobs", [], |r| r.get(0))
        .unwrap();
    assert_ne!(
        old,
        marks::version(&conn).unwrap(),
        "an old export is out of date"
    );
    // The second time there is nothing to do.
    db::create(&config.db_path()).unwrap();
}

fn add(
    conn: &Connection,
    config: &Config,
    root: i64,
    kind: MarkKind,
    path: &[u8],
    hash: Option<Vec<u8>>,
) {
    let mark = NewMark {
        kind,
        path: path.to_vec(),
        hash,
        size: Some(0),
        mtime_ns: Some(0),
    };
    marks::add(conn, config, root, &mark, "test").unwrap();
}

/// Random trees, rules and marks: what the suggestions and an export would remove never holds
/// anything that must stay, and always leaves one copy of every content.
#[test]
fn random_marks_and_rules_are_always_kept() {
    let mut removed = 0;
    for seed in 0..25u64 {
        let place = Place::new();
        let dice = noise(9000 + seed, 8000);
        let mut at = 0;
        let mut roll = |n: usize| {
            at += 1;
            dice[at] as usize % n
        };
        for _ in 0..140 {
            let backup = ["", "", "backup/"][roll(3)];
            let history = ["", "", "", ".svn/"][roll(4)];
            let path = format!("{backup}a{}/b{}/{history}f{}", roll(3), roll(2), roll(3));
            if roll(9) == 0
                && place.root().join("a0/b0/f0").exists()
                && !place.root().join(&path).exists()
            {
                place.link("a0/b0/f0", &path);
            } else if !place.root().join(&path).exists() {
                let kind = roll(3);
                place.put(&path, &noise(kind as u64, 1000 + kind));
            }
        }
        let rule = format!(
            "[[root.leave_alone]]\npath='Backup/A{}'\nlabel='program data'\n",
            roll(3)
        );
        let config = place.config(if seed % 2 == 0 { &rule } else { "" });
        let conn = place.scan(&config);
        let root = scan::root_id(&conn, &config).unwrap();
        let (files, _) = read_all(&place.root());
        let all: Vec<&Vec<u8>> = files.keys().collect();
        let dir_of = |p: &[u8]| p[..p.iter().rposition(|b| *b == b'/').unwrap()].to_vec();
        let mut must_stay: Paths = BTreeSet::new();
        for _ in 0..roll(4) {
            let path = all[roll(all.len())].clone();
            let dir = dir_of(&path);
            match roll(4) {
                0 => {
                    add(&conn, &config, root, MarkKind::Copy, &path, None);
                    must_stay.insert(path);
                }
                1 => {
                    let content = files[&path].content;
                    add(
                        &conn,
                        &config,
                        root,
                        MarkKind::Same,
                        &path,
                        Some(content.as_bytes().to_vec()),
                    );
                    must_stay.extend(
                        files
                            .iter()
                            .filter(|(_, s)| s.content == content)
                            .map(|(p, _)| p.clone()),
                    );
                }
                2 => {
                    add(&conn, &config, root, MarkKind::Folder, &dir, None);
                    must_stay.extend(files.keys().filter(|p| dir_of(p) == dir).cloned());
                }
                _ => {
                    add(&conn, &config, root, MarkKind::Tree, &dir, None);
                    must_stay.extend(files.keys().filter(|p| is_in(p, &dir)).cloned());
                }
            }
        }
        let ruled = format!(
            "backup/a{}/",
            rule.as_bytes()[rule.find("/A").unwrap() + 2] as char
        );
        must_stay.extend(
            files
                .keys()
                .filter(|p| {
                    let t = db::lossy(p);
                    t.contains("/.svn/") || (seed % 2 == 0 && t.starts_with(&ruled))
                })
                .cloned(),
        );
        // What the pages say.
        let dirs: Vec<Vec<u8>> = groups(&conn, "folder", "nested=0 AND m.role='extra'")
            .into_iter()
            .flatten()
            .collect();
        let mut gone: Paths = groups(&conn, "file", "m.role IN ('extra','in_extra')")
            .into_iter()
            .flatten()
            .collect();
        gone.extend(
            files
                .keys()
                .filter(|p| dirs.iter().any(|d| is_in(p, d)))
                .cloned(),
        );
        assert!(
            gone.is_disjoint(&must_stay),
            "seed {seed}: {:?}",
            text(&gone.intersection(&must_stay).cloned().collect())
        );
        no_content_is_lost(&place, &gone);
        // The space is that of the physical files whose every name would go.
        let mut names: HashMap<u64, (bool, u64)> = HashMap::new();
        for (p, s) in &files {
            let entry = names.entry(s.inode).or_insert((true, s.size));
            entry.0 &= gone.contains(p);
        }
        let bytes: u64 = names.values().filter(|n| n.0).map(|n| n.1).sum();
        let said: i64 = conn
            .query_row(
                "SELECT coalesce(sum(reclaimable),0) FROM groups WHERE kind='file'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(said as u64, bytes, "seed {seed}");
        // What an export says.
        conn.execute(
            "INSERT INTO export_jobs(created,state) VALUES(1,'waiting')",
            [],
        )
        .unwrap();
        let job = conn.last_insert_rowid();
        tidydrive::export::run(conn, &config, &place.gate(&config), job).unwrap();
        let (_, json_path) = tidydrive::export::paths_of(&config.export_dir(), job);
        let export: Value = serde_json::from_slice(&std::fs::read(json_path).unwrap()).unwrap();
        assert_eq!(text(&doomed(&place, &export)), text(&gone), "seed {seed}");
        removed += gone.len();
    }
    assert!(
        removed > 300,
        "the test must have something to remove: {removed}"
    );
}
