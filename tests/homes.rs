//! Homes, leave-alone folders, the Plan, the folder view and the trust test; and that working
//! out only what a change touches gives the same as working out everything.

mod common;
#[path = "common/server.rs"]
mod running;

use common::*;
use running::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use std::time::Duration;
use tidydrive::config::Config;
use tidydrive::homes::{self, Change, Wish};
use tidydrive::keeper::Label;
use tidydrive::marks::{self, NewMark};
use tidydrive::scan::groups::{self as settling, Scope};
use tidydrive::shield::MarkKind;
use tidydrive::{db, leave, scan};

fn dir(server: &Server, cookie: &str, path: &str) -> i64 {
    let mut at = server.get("/api/folders/0", cookie).json();
    for name in path.split('/').filter(|n| !n.is_empty()) {
        let id = at["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in {at}"))["id"]
            .clone();
        at = server.get(&format!("/api/folders/{id}"), cookie).json();
    }
    at["id"].as_i64().unwrap()
}

fn set_label(server: &Server, cookie: &str, path: &str, label: &str, more: Value) -> Reply {
    let mut body = json!({"dir": dir(server, cookie, path), "label": label});
    for (k, v) in more.as_object().unwrap() {
        body[k] = v.clone();
    }
    server.post("/api/homes/set", cookie, &body.to_string())
}

fn label(server: &Server, cookie: &str, path: &str, label: &str) {
    let reply = set_label(server, cookie, path, label, json!({}));
    assert_eq!(reply.code, 200, "{}", String::from_utf8_lossy(&reply.body));
}

/// The rows of one folder, by name.
fn rows(server: &Server, cookie: &str, path: &str) -> std::collections::BTreeMap<String, Value> {
    let id = dir(server, cookie, path);
    let view = server.get(&format!("/api/by-folder/{id}"), cookie).json();
    view["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["name"].as_str().unwrap().to_string(), r.clone()))
        .collect()
}

fn badge(server: &Server, cookie: &str, path: &str, name: &str) -> String {
    rows(server, cookie, path)[name]["badge"]
        .as_str()
        .unwrap_or("none")
        .to_string()
}

/// Everything that is settled, with paths instead of row numbers.
fn settled(conn: &Connection) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut paths = db::Paths::default();
    for sql in [
        "SELECT hex(g.key_hash)||' file '||g.reclaimable||' '||g.waiting||' '||g.guard||' '||g.nested||' '||g.rule||' '||g.confidence
           ||' '||m.role||' '||m.keeper||' '||coalesce(m.leave_label,'-')||' '||coalesce(m.mark_label,'-')||' '||m.inside,
           f.dir_id,f.name FROM groups g JOIN group_members m ON m.group_id=g.id JOIN files f ON f.id=m.item_id WHERE g.kind='file'",
        "SELECT hex(g.key_hash)||' folder '||g.reclaimable||' '||g.waiting||' '||g.guard||' '||g.rule||' '||g.confidence
           ||' '||m.role||' '||m.keeper||' '||coalesce(m.leave_label,'-')||' '||coalesce(m.mark_label,'-')||' '||m.inside,
           m.item_id,NULL FROM groups g JOIN group_members m ON m.group_id=g.id WHERE g.kind='folder' AND g.nested=0",
    ] {
        let mut stmt = conn.prepare(sql).unwrap();
        let mut rows = stmt.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            let name: Option<Vec<u8>> = r.get(2).unwrap();
            let path = paths.bytes(conn, r.get(1).unwrap(), name.as_deref()).unwrap();
            out.insert(format!("{} {}", db::lossy(&path), r.get::<_, String>(0).unwrap()));
        }
    }
    out
}

fn random_tree(seed: u64, roll: &mut dyn FnMut(usize) -> usize) -> Place {
    let place = Place::new();
    for _ in 0..130 {
        let top = ["", "", "backup/", "Old/x/"][roll(4)];
        let history = ["", "", "", ".svn/"][roll(4)];
        let path = format!("{top}a{}/b{}/{history}f{}", roll(3), roll(2), roll(4));
        let full = place.root().join(&path);
        if full.exists() {
            continue;
        }
        if roll(9) == 0 && place.root().join("a0/b0/f0").exists() {
            place.link("a0/b0/f0", &path);
        } else {
            let kind = roll(5);
            place.put(&path, &noise(seed * 100 + kind as u64, 1000 + kind));
        }
    }
    place
}

fn is_in(path: &[u8], dir: &[u8]) -> bool {
    path == dir || (path.starts_with(dir) && path.get(dir.len()) == Some(&b'/'))
}

/// Random marks, leave-alone folders and labels, set and taken away: each time, only what a
/// change touches is worked out, and the result is that of working out everything. What would
/// go never holds a Home or anything that must stay, and every content stays.
#[test]
fn a_small_change_gives_the_same_as_working_out_everything() {
    let mut went = 0;
    let mut homes_seen = 0;
    for seed in 0..14u64 {
        let dice = noise(7000 + seed, 9000);
        let mut at = 0;
        let mut roll = |n: usize| {
            at += 1;
            dice[at] as usize % n
        };
        let place = random_tree(seed, &mut roll);
        let config = place.config("");
        let conn = place.scan(&config);
        let root = scan::root_id(&conn, &config).unwrap();
        let generation: i64 = conn
            .query_row("SELECT max(generation) FROM runs", [], |r| r.get(0))
            .unwrap();
        let (files, _) = read_all(&place.root());
        let all: Vec<&Vec<u8>> = files.keys().collect();
        for step in 0..22 {
            let path = all[roll(all.len())].clone();
            let mut dir_path = path[..path.iter().rposition(|b| *b == b'/').unwrap()].to_vec();
            for _ in 0..roll(3) {
                if let Some(cut) = dir_path.iter().rposition(|b| *b == b'/') {
                    dir_path.truncate(cut);
                }
            }
            match roll(8) {
                n @ 0..=3 => {
                    let kind = [
                        MarkKind::Copy,
                        MarkKind::Same,
                        MarkKind::Folder,
                        MarkKind::Tree,
                    ][n];
                    let content = files[&path].content.as_bytes().to_vec();
                    let mark = NewMark {
                        kind,
                        path: if n < 2 { path } else { dir_path },
                        hash: (n < 2).then_some(content),
                        size: Some(0),
                        mtime_ns: Some(0),
                    };
                    marks::add(&conn, &config, root, &mark, "test").unwrap();
                }
                4 => {
                    leave::add(&conn, &config, root, &dir_path, "x", "test").unwrap();
                }
                5 | 6 => {
                    let word = [Label::Home, Label::Home, Label::Old, Label::Undecided][roll(4)];
                    let before = settled(&conn);
                    let wish = |preview| Wish {
                        label: word,
                        instead: true,
                        preview,
                    };
                    let shown =
                        homes::set(&conn, &config, root, &dir_path, wish(true), "test").unwrap();
                    assert_eq!(before, settled(&conn), "a preview changes nothing");
                    homes::set(&conn, &config, root, &dir_path, wish(false), "test").unwrap();
                    if let Change::Preview { after, .. } = shown {
                        assert_eq!(after, homes::Totals::read(&conn).unwrap());
                    }
                }
                _ => {
                    let table = ["protect_marks", "leave_marks"][roll(2)];
                    let id: Option<i64> = conn
                        .query_row(&format!("SELECT max(id) FROM {table}"), [], |r| r.get(0))
                        .unwrap();
                    if let Some(id) = id {
                        if table == "leave_marks" {
                            leave::remove(&conn, &config, root, id).unwrap();
                        } else {
                            marks::remove(&conn, &config, root, id).unwrap();
                        }
                    }
                }
            }
            let quick = settled(&conn);
            conn.execute_batch("BEGIN").unwrap();
            settling::settle(&conn, &config.root, root, generation, Scope::All).unwrap();
            let whole = settled(&conn);
            conn.execute_batch("COMMIT").unwrap();
            let odd: Vec<&String> = quick.symmetric_difference(&whole).collect();
            assert!(odd.is_empty(), "seed {seed} step {step}: {odd:#?}");

            // Nothing that must stay goes, and nothing is lost.
            let dirs: Vec<Vec<u8>> = groups(&conn, "folder", "nested=0 AND m.role='extra'")
                .into_iter()
                .flatten()
                .collect();
            let mut gone: BTreeSet<Vec<u8>> =
                groups(&conn, "file", "m.role IN ('extra','in_extra')")
                    .into_iter()
                    .flatten()
                    .collect();
            gone.extend(
                files
                    .keys()
                    .filter(|p| dirs.iter().any(|d| is_in(p, d)))
                    .cloned(),
            );
            let lost: HashSet<_> = files
                .iter()
                .filter(|(p, _)| !gone.contains(*p))
                .map(|(_, s)| s.content)
                .collect();
            let labels: Vec<(Vec<u8>, String)> = conn
                .prepare("SELECT path,label FROM folder_labels ORDER BY length(path) DESC")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            let left: Vec<Vec<u8>> = conn
                .prepare("SELECT path FROM leave_marks")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            for (path, seen) in &files {
                assert!(lost.contains(&seen.content), "lost {}", db::lossy(path));
            }
            for path in &gone {
                let nearest = labels.iter().find(|(p, _)| is_in(path, p));
                let in_home = nearest.is_some_and(|(_, l)| l == "home");
                assert!(!in_home, "seed {seed}: a Home loses {}", db::lossy(path));
                assert!(!left.iter().any(|p| is_in(path, p)), "{}", db::lossy(path));
            }
            homes_seen += labels.iter().filter(|l| l.1 == "home").count();
            went += gone.len();
        }
    }
    assert!(went > 1000 && homes_seen > 20, "{went} {homes_seen}");
}

#[test]
fn a_folder_is_left_alone_from_the_app_and_outlives_the_index() {
    let place = Place::new();
    for top in ["Programs/App", "Documents/App", "Old/App"] {
        place.put(&format!("{top}/engine.dll"), &noise(1, 20_000));
        place.put(&format!("{top}/data.bin"), &noise(2, 30_000));
        let own = format!("{}/own {top}", top.split('/').next().unwrap()).replace("/App", " App");
        place.put(&own, &noise(top.len() as u64 + 50, 700));
    }
    place.put("Private-configs/x", &noise(3, 900));
    let (server, config) = serve(&place, "leave", "", "");
    for (method, path) in [
        ("GET", "/api/leave-alone"),
        ("GET", "/api/homes"),
        ("GET", "/api/plan"),
        ("GET", "/api/trust"),
        ("GET", "/api/folders/0"),
        ("GET", "/api/by-folder/0"),
        ("POST", "/api/leave-alone"),
        ("POST", "/api/homes/set"),
        ("POST", "/api/trust/start"),
    ] {
        let reply = match method {
            "GET" => server.get(path, "tidydrive=00"),
            _ => server.post(path, "", "{}"),
        };
        assert_eq!(reply.code, 401, "{path}");
    }
    let cookie = server.login();
    server.scan(&cookie);
    // Private folders are in no tree, and cannot be chosen.
    let top = server.get("/api/folders/0", &cookie).json();
    assert!(!top.to_string().contains("Private"));
    let conn = db::open(&config.db_path()).unwrap();
    let private: i64 = conn
        .query_row(
            "SELECT id FROM dirs WHERE name=?1",
            [b"Private-configs".as_slice()],
            |r| r.get(0),
        )
        .unwrap();
    for url in ["folders", "by-folder"] {
        assert_eq!(
            server.get(&format!("/api/{url}/{private}"), &cookie).code,
            404
        );
    }
    let ask = |dir: i64, label: &str| {
        let body = json!({"dir": dir, "label": label}).to_string();
        server.post("/api/leave-alone", &cookie, &body).code
    };
    assert_eq!(ask(private, "x"), 404);
    assert_eq!(ask(0, "x"), 400, "not the top folder");
    let programs = dir(&server, &cookie, "Programs");
    assert_eq!(ask(programs, "  "), 400);
    assert_eq!(ask(programs, &"x".repeat(41)), 400);
    assert_eq!(ask(programs, "program data"), 200);
    assert_eq!(ask(programs, "again"), 409);

    // It is never removed, and never why the last ordinary copy can go.
    assert_eq!(badge(&server, &cookie, "Programs", "App"), "keep");
    assert_eq!(badge(&server, &cookie, "Documents", "App"), "keep");
    assert_eq!(badge(&server, &cookie, "Old", "App"), "extra");
    let row = rows(&server, &cookie, "Programs")["App"].clone();
    assert!(
        row["text"]
            .as_str()
            .unwrap()
            .starts_with("Left alone: program data")
    );
    label(&server, &cookie, "Documents", "old");
    assert_ne!(badge(&server, &cookie, "Programs", "App"), "extra");

    let saved = std::fs::read_to_string(config.leave_path()).unwrap();
    assert!(saved.contains("Programs") && saved.contains("program data"));
    drop(conn);
    drop(server);
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{end}", config.db_path().display()));
    }
    let (server, _) = serve(&place, "leave", "", "");
    let cookie = server.login();
    server.scan(&cookie);
    let list = server.get("/api/leave-alone", &cookie).json();
    assert_eq!(list["rows"][0]["path"], "Programs");
    assert_eq!(list["rows"][0]["files"], 3);
    assert_eq!(list["rules"].as_array().unwrap().len(), 3);
    assert_eq!(badge(&server, &cookie, "Programs", "App"), "keep");
    let homes = server.get("/api/homes", &cookie).json();
    assert_eq!(homes["rows"][0]["label"], "old", "labels come back too");

    let id = &list["rows"][0]["id"];
    let remove = |body: &str| {
        server
            .post(&format!("/api/leave-alone/{id}/remove"), &cookie, body)
            .code
    };
    assert_eq!(remove("{}"), 400, "it must be confirmed");
    assert_eq!(remove("{\"confirm\":true}"), 200);
    assert_eq!(remove("{\"confirm\":true}"), 404);
    let log = std::fs::read_to_string(&server.log).unwrap();
    assert!(!log.contains("Programs"), "the log names no path");
}

#[test]
fn unreadable_files_of_decisions_stop_a_new_index() {
    let place = Place::new();
    place.put("a/f", &noise(1, 5000));
    for file in ["leave-alone.json", "folder-labels.json", "trust-tests.json"] {
        let config = place.config("");
        std::fs::write(config.data_dir.join(file), "{ broken").unwrap();
        let mut conn = db::create(&config.db_path()).unwrap();
        let root = scan::root_id(&conn, &config).unwrap();
        assert!(marks::start(&mut conn, &config, root).is_err(), "{file}");
        std::fs::remove_file(config.data_dir.join(file)).unwrap();
        marks::start(&mut conn, &config, root).unwrap();
    }
}

fn plant_photos(place: &Place) {
    for i in 0..6u64 {
        place.put(&format!("Photos/2019/Goa/{i}.jpg"), &noise(100 + i, 9000));
        place.put(&format!("Disk/Trip/{i}.jpg"), &noise(100 + i, 9000));
        place.put(&format!("Old laptop/Goa/{i}.jpg"), &noise(100 + i, 9000));
    }
    place.put("Photos/2019/Goa/own.jpg", &noise(120, 9000));
    place.put("Disk/Trip/note.txt", &noise(121, 700));
    place.put("Old laptop/Goa/only here.txt", &noise(122, 800));
}

#[test]
fn homes_are_proposed_previewed_and_set() {
    let place = Place::new();
    plant_photos(&place);
    let (server, config) = serve(&place, "homes", "", "");
    let cookie = server.login();
    server.scan(&cookie);
    let page = server.get("/api/homes", &cookie).json();
    let offer = |path: &str| {
        page["offers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["path"] == path)
            .unwrap()["label"]
            .clone()
    };
    assert_eq!(offer("Old laptop"), "old");
    assert_eq!(offer("Photos"), "home");
    assert!(
        page["rows"].as_array().unwrap().is_empty(),
        "a proposal counts for nothing"
    );
    // Two sets with files of their own: both stay, until the owner says which is Home.
    assert_eq!(badge(&server, &cookie, "Photos/2019/Goa", "0.jpg"), "both");
    assert_eq!(badge(&server, &cookie, "Disk/Trip", "0.jpg"), "both");
    assert_eq!(badge(&server, &cookie, "Old laptop/Goa", "0.jpg"), "extra");
    assert_eq!(
        badge(&server, &cookie, "Photos/2019/Goa", "own.jpg"),
        "only"
    );

    let shown = set_label(&server, &cookie, "Photos", "home", json!({"preview": true})).json();
    let frees = |v: &Value| v["frees"].as_i64().unwrap();
    assert_eq!(frees(&shown["after"]) - frees(&shown["before"]), 6 * 9000);
    assert!(
        server.get("/api/homes", &cookie).json()["rows"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        !config.labels_path().exists()
            || !std::fs::read_to_string(config.labels_path())
                .unwrap()
                .contains("Photos")
    );
    let before = server.get("/api/exports", &cookie).json();
    label(&server, &cookie, "Photos", "home");
    assert_eq!(
        set_label(&server, &cookie, "Photos", "home", json!({})).code,
        409
    );
    assert_eq!(before, server.get("/api/exports", &cookie).json());
    assert_eq!(badge(&server, &cookie, "Photos/2019/Goa", "0.jpg"), "keep");
    assert_eq!(badge(&server, &cookie, "Disk/Trip", "0.jpg"), "extra");
    let row = rows(&server, &cookie, "Disk/Trip")["0.jpg"].clone();
    assert_eq!(row["hollow"], false, "a Home is sure");
    assert!(row["text"].as_str().unwrap().contains("(Main folder)"));

    // A second Home: nothing between them is decided.
    label(&server, &cookie, "Disk", "home");
    assert_eq!(badge(&server, &cookie, "Photos/2019/Goa", "0.jpg"), "check");
    assert_eq!(badge(&server, &cookie, "Disk/Trip", "0.jpg"), "check");
    // Flipped back.
    label(&server, &cookie, "Disk", "undecided");
    assert_eq!(badge(&server, &cookie, "Disk/Trip", "0.jpg"), "extra");
    assert_eq!(
        set_label(&server, &cookie, "Disk", "best", json!({})).code,
        400
    );
    let body = json!({"dir": 0, "label": "home"}).to_string();
    assert_eq!(server.post("/api/homes/set", &cookie, &body).code, 400);
}

/// Two backups that are the same folder: neither is kept for the other's sake when the Home
/// holds all of it.
#[test]
fn a_home_beats_two_backups_that_are_the_same() {
    let place = Place::new();
    for i in 0..5u64 {
        for top in ["Photos/Goa", "Backup 1/Goa/sub", "Laptop/Goa/sub"] {
            place.put(&format!("{top}/{i}.jpg"), &noise(100 + i, 9000));
        }
    }
    place.put("Photos/Goa/own.jpg", &noise(120, 9000));
    let (server, _) = serve(&place, "backups", "", "");
    let cookie = server.login();
    server.scan(&cookie);
    let space = || {
        server.get("/api/home", &cookie).json()["space"]
            .as_i64()
            .unwrap()
    };
    let before = server
        .get("/api/findings?min=0&kind=folder", &cookie)
        .json();
    assert_eq!(before["total"], 1);
    label(&server, &cookie, "Photos", "home");
    assert_eq!(space(), 10 * 9000);
    let after = server
        .get("/api/findings?min=0&kind=folder", &cookie)
        .json();
    assert_eq!(after["total"], 0);
    for top in ["Backup 1", "Laptop"] {
        assert_eq!(
            badge(&server, &cookie, &format!("{top}/Goa/sub"), "0.jpg"),
            "extra"
        );
        assert_eq!(badge(&server, &cookie, top, "Goa"), "none");
    }
    let plan = server.get("/api/plan", &cookie).json();
    assert_eq!((&plan["files"], &plan["without"]), (&json!(10), &json!(0)));
    label(&server, &cookie, "Photos", "undecided");
    assert_eq!(
        server
            .get("/api/findings?min=0&kind=folder", &cookie)
            .json(),
        before
    );
}

#[test]
fn inside_one_home_a_clean_name_wins() {
    let place = Place::new();
    place.put("Photos/Goa/a.jpg", &noise(1, 9000));
    place.put("Photos/Goa/a (1).jpg", &noise(1, 9000));
    place.put("Photos/Goa/b.jpg", &noise(2, 9000));
    place.put("Work/b.jpg", &noise(2, 9000));
    place.put("Work/own.txt", &noise(3, 900));
    let (server, _) = serve(&place, "clean", "", "");
    let cookie = server.login();
    server.scan(&cookie);
    label(&server, &cookie, "Photos", "home");
    assert_eq!(badge(&server, &cookie, "Photos/Goa", "a.jpg"), "keep");
    assert_eq!(badge(&server, &cookie, "Photos/Goa", "a (1).jpg"), "extra");
    let row = rows(&server, &cookie, "Photos/Goa")["a (1).jpg"].clone();
    assert_eq!(row["hollow"], false, "in one folder it is sure");
    // A copy in a different Home is never decided for you.
    label(&server, &cookie, "Work", "home");
    assert_eq!(badge(&server, &cookie, "Photos/Goa", "b.jpg"), "check");
    assert_eq!(badge(&server, &cookie, "Work", "b.jpg"), "check");
    assert_eq!(badge(&server, &cookie, "Photos/Goa", "a (1).jpg"), "extra");
}

#[test]
fn a_home_that_is_less_complete_does_not_win() {
    let place = Place::new();
    plant_photos(&place);
    for i in 0..4 {
        place.put(&format!("Disk/Trip/more {i}.jpg"), &noise(200 + i, 5000));
    }
    let (server, _) = serve(&place, "less", "", "");
    let cookie = server.login();
    server.scan(&cookie);
    label(&server, &cookie, "Photos", "home");
    assert_eq!(badge(&server, &cookie, "Photos/2019/Goa", "0.jpg"), "check");
    assert_eq!(badge(&server, &cookie, "Disk/Trip", "0.jpg"), "check");
}

#[test]
fn two_homes_that_are_nearly_the_same_are_flagged() {
    let place = Place::new();
    for i in 0..40u64 {
        place.put(&format!("Photos/{i}.jpg"), &noise(100 + i, 3000));
        place.put(&format!("Pictures/{i}.jpg"), &noise(100 + i, 3000));
    }
    place.put("Pictures/own.jpg", &noise(1, 3000));
    let (server, _) = serve(&place, "twins", "", "");
    let cookie = server.login();
    server.scan(&cookie);
    let page = server.get("/api/homes", &cookie).json();
    for offer in page["offers"].as_array().unwrap() {
        assert_eq!(offer["label"], "undecided");
        assert!(offer["twin"].is_string());
    }
    label(&server, &cookie, "Photos", "home");
    let shown = set_label(
        &server,
        &cookie,
        "Pictures",
        "home",
        json!({"preview": true}),
    )
    .json();
    assert_eq!(shown["twin"], "Photos");
    assert_eq!(
        set_label(&server, &cookie, "Pictures", "home", json!({})).code,
        409
    );
    assert_eq!(
        set_label(
            &server,
            &cookie,
            "Pictures",
            "home",
            json!({"instead": true})
        )
        .code,
        200
    );
    let rows = server.get("/api/homes", &cookie).json()["rows"].clone();
    let labels: BTreeSet<(String, String)> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["path"].as_str().unwrap().into(),
                r["label"].as_str().unwrap().into(),
            )
        })
        .collect();
    let want = [("Photos", "undecided"), ("Pictures", "home")].map(|(a, b)| (a.into(), b.into()));
    assert_eq!(labels, want.into());
}

#[test]
fn files_that_were_not_read_are_not_checked_yet() {
    let place = Place::new();
    place.put("a/x.bin", &noise(1, 9000));
    place.put("b/x.bin", &noise(1, 9000));
    place.put("a/one.bin", &noise(2, 8000));
    place.put("a/none", b"");
    std::fs::File::options()
        .write(true)
        .open(place.root().join("b/x.bin"))
        .unwrap()
        .set_modified(std::time::SystemTime::now())
        .unwrap();
    let (server, _) = serve(&place, "unread", "", "");
    let path = place.dir.path().join("unread.toml");
    drop(server);
    // Files changed in the last ten minutes wait for the next scan.
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("fresh_minutes=0", "fresh_minutes=10");
    std::fs::write(&path, &text).unwrap();
    let config = Config::load(&path).unwrap();
    let port = config.bind[0].port();
    let server = launch(&path, port, &[]);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        std::thread::sleep(Duration::from_millis(50));
    }
    let cookie = server.login();
    server.scan(&cookie);
    let b = rows(&server, &cookie, "b")["x.bin"].clone();
    assert_eq!(b["badge"], "check");
    assert!(b["text"].as_str().unwrap().starts_with("Not checked yet"));
    let a = rows(&server, &cookie, "a");
    assert_eq!(
        a["x.bin"]["badge"], "only",
        "same name and size is not a copy"
    );
    assert_eq!(a["one.bin"]["badge"], "only");
    assert_eq!(a["none"]["badge"], "keep");
}

#[test]
fn the_plan_names_what_goes_and_what_stays() {
    let place = Place::new();
    plant(&place);
    plant_traps(&place);
    plant_photos(&place);
    let (_, before) = read_all(&place.root());
    let (server, _) = serve(&place, "plan", "", TRAP_RULE);
    let cookie = server.login();
    let empty = server.get("/api/plan", &cookie).json();
    assert_eq!(
        (&empty["scanned"], &empty["files"]),
        (&json!(false), &json!(0))
    );
    server.scan(&cookie);
    label(&server, &cookie, "Photos", "home");
    label(&server, &cookie, "Old laptop", "old");
    let body = json!({"kind": "tree", "path": "huge"}).to_string();
    assert_eq!(server.post("/api/protect", &cookie, &body).code, 200);

    let sure = server.get("/api/plan", &cookie).json();
    let all = server.get("/api/plan?probably=1", &cookie).json();
    let n = |v: &Value, k: &str| v[k].as_i64().unwrap();
    assert_eq!(sure["without"], 0);
    assert_eq!(all["without"], 0);
    assert!(n(&all, "files") > n(&sure, "files"));
    assert_eq!(
        n(&sure["more"], "files"),
        n(&all, "files") - n(&sure, "files")
    );
    assert_eq!(
        n(&sure["more"], "bytes"),
        n(&all, "bytes") - n(&sure, "bytes")
    );
    assert!(n(&sure["skipped"], "protected") >= 2 && n(&sure["skipped"], "left") > 0);
    // The whole Plan is what the findings and an export say together.
    assert_eq!(
        all["bytes"],
        server.get("/api/home", &cookie).json()["space"]
    );
    let export = server.export(&cookie);
    let (files, _) = read_all(&place.root());
    let lines: Vec<Vec<u8>> = export["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["members"].as_array().unwrap())
        .filter(|m| m["role"] == "extra" || m["role"] == "in_extra")
        .map(|m| {
            let full = hex::decode(m["pathHex"].as_str().unwrap()).unwrap();
            full[place.root().as_os_str().len() + 1..].to_vec()
        })
        .collect();
    let gone = files
        .keys()
        .filter(|f| lines.iter().any(|l| is_in(f, l)))
        .count();
    assert_eq!(n(&all, "files") as usize, gone);

    let row = all["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == "Old laptop/Goa")
        .unwrap();
    assert_eq!((&row["files"], &row["bytes"]), (&json!(6), &json!(54_000)));
    assert_eq!(row["confidence"], "sure");
    assert_eq!(row["stayNames"], json!(["only here.txt"]));
    assert!(n(&sure, "neighbours") >= 2);
    let text = all.to_string();
    assert!(!text.contains("Private-configs") && !text.contains("vpn"));
    let (_, after) = read_all(&place.root());
    assert_eq!(before, after, "nothing is moved");
}

#[test]
fn nothing_goes_when_every_copy_is_on_a_removable_drive() {
    let place = Place::new();
    for top in ["usb/a", "usb/b/c", "Photos"] {
        place.put(&format!("{top}/x.bin"), &noise(1, 9000));
    }
    for top in ["usb/a", "usb/b/c"] {
        place.put(&format!("{top}/y.bin"), &noise(2, 9000));
    }
    let text = place
        .config_text("")
        .replace("[rates]", "removable_prefixes=['USB']\n[rates]");
    let config: Config = toml::from_str(&text).unwrap();
    config.prepare_data_dir().unwrap();
    db::create(&config.db_path()).unwrap();
    let conn = place.scan(&config);
    let extra = groups(&conn, "file", "m.role IN ('extra','in_extra')");
    assert!(!extra.iter().flatten().any(|p| p.ends_with(b"y.bin")));
    let kept = groups(&conn, "file", "m.role='keep'");
    assert_eq!(kept, [set(&["Photos/x.bin"])].into());
    let dirs = groups(&conn, "folder", "nested=0 AND m.role='extra'");
    assert!(dirs.is_empty(), "{dirs:?}");
}

/// Answers a whole test, right or wrong at one place, as the owner would: by the paths.
fn take(server: &Server, cookie: &str, test: i64, wrong_at: Option<i64>) -> Value {
    for place in 1.. {
        let q = server.get(&format!("/api/trust/{test}"), cookie).json();
        assert_eq!((&q["place"], &q["of"]), (&json!(place), &json!(20)), "{q}");
        let text = q.to_string();
        for word in [
            "rule",
            "confidence",
            "role",
            "reason",
            "keep",
            "mark",
            "extra",
        ] {
            assert!(
                !text.contains(&format!("\"{word}\"")),
                "{word} gives it away: {text}"
            );
        }
        let copies = q["copies"].as_array().unwrap();
        let item = copies
            .iter()
            .find(|c| {
                let home = c["path"].as_str().unwrap().starts_with("Photos/");
                home != (wrong_at == Some(place))
            })
            .unwrap()["item"]
            .clone();
        let body = json!({"place": place, "item": item}).to_string();
        let reply = server.post(&format!("/api/trust/{test}/pick"), cookie, &body);
        assert_eq!(reply.code, 200);
        let reply = reply.json();
        if reply["state"] != "running" {
            return reply;
        }
        // The same question cannot be answered twice.
        assert_eq!(
            server
                .post(&format!("/api/trust/{test}/pick"), cookie, &body)
                .code,
            404
        );
    }
    unreachable!()
}

#[test]
fn twenty_of_twenty_make_a_rule_trusted_and_a_miss_locks_it() {
    let place = Place::new();
    for i in 0..30u64 {
        place.put(&format!("Photos/{i}/a.jpg"), &noise(100 + i, 3000));
        place.put(&format!("Photos/{i}/own.jpg"), &noise(500 + i, 3000));
        place.put(&format!("Backup/{i}/a.jpg"), &noise(100 + i, 3000));
    }
    let (server, config) = serve(&place, "trust", "", "");
    let cookie = server.login();
    server.scan(&cookie);
    let list =
        |server: &Server, cookie: &str| server.get("/api/trust", cookie).json()["rows"].clone();
    let of = |rows: &Value, rule: &str| {
        rows.as_array()
            .unwrap()
            .iter()
            .find(|r| r["rule"] == rule && r["confidence"] == "sure")
            .cloned()
    };
    let begin = |server: &Server, cookie: &str, rule: &str| {
        let body = json!({"rule": rule, "confidence": "sure"}).to_string();
        server.post("/api/trust/start", cookie, &body)
    };
    let set_rule = of(&list(&server, &cookie), "set").unwrap();
    assert_eq!(
        (&set_rule["findings"], &set_rule["state"]),
        (&json!(30), &json!("none"))
    );
    assert_eq!(
        begin(&server, &cookie, "home").code,
        409,
        "no findings of this rule"
    );
    assert_eq!(begin(&server, &cookie, "magic").code, 400);

    // A miss ends the test and locks the rule; now it says what it would have kept.
    let test = begin(&server, &cookie, "set").json()["test"]
        .as_i64()
        .unwrap();
    assert_eq!(
        begin(&server, &cookie, "set").json()["test"],
        test,
        "it goes on"
    );
    let end = take(&server, &cookie, test, Some(3));
    assert_eq!(
        (&end["right"], &end["state"]),
        (&json!(false), &json!("locked"))
    );
    assert!(end["keep"].as_str().unwrap().starts_with("Photos/"));
    assert_eq!(server.get(&format!("/api/trust/{test}"), &cookie).code, 404);
    assert_eq!(
        of(&list(&server, &cookie), "set").unwrap()["state"],
        "locked"
    );

    // Twenty right answers; then it is not asked again.
    let test = begin(&server, &cookie, "set").json()["test"]
        .as_i64()
        .unwrap();
    let end = take(&server, &cookie, test, None);
    assert_eq!(
        (&end["right"], &end["state"]),
        (&json!(true), &json!("trusted"))
    );
    let row = of(&list(&server, &cookie), "set").unwrap();
    assert_eq!(
        (&row["state"], &row["right"]),
        (&json!("trusted"), &json!(20))
    );
    assert_eq!(begin(&server, &cookie, "set").code, 409);
    server.scan(&cookie);
    assert_eq!(
        of(&list(&server, &cookie), "set").unwrap()["state"],
        "trusted",
        "not for each scan"
    );

    // The Home rule is a rule of its own, and it is asked again when the labels change.
    label(&server, &cookie, "Photos", "home");
    assert_eq!(
        of(&list(&server, &cookie), "set").unwrap()["state"],
        "trusted"
    );
    let test = begin(&server, &cookie, "home").json()["test"]
        .as_i64()
        .unwrap();
    assert_eq!(take(&server, &cookie, test, None)["state"], "trusted");
    label(&server, &cookie, "Backup", "old");
    assert_eq!(
        of(&list(&server, &cookie), "home").unwrap()["state"],
        "again"
    );
    let test = begin(&server, &cookie, "home").json()["test"]
        .as_i64()
        .unwrap();
    label(&server, &cookie, "Backup", "undecided");
    assert_eq!(
        server.get(&format!("/api/trust/{test}"), &cookie).code,
        410,
        "dropped"
    );
    label(&server, &cookie, "Backup", "old");
    let test = begin(&server, &cookie, "home").json()["test"]
        .as_i64()
        .unwrap();
    // "Not sure" is a miss.
    let body = json!({"place": 1, "item": null}).to_string();
    let reply = server
        .post(&format!("/api/trust/{test}/pick"), &cookie, &body)
        .json();
    assert_eq!(reply["state"], "locked");
    drop(server);

    // It outlives the index.
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{end}", config.db_path().display()));
    }
    let (server, _) = serve(&place, "trust", "", "");
    let cookie = server.login();
    server.scan(&cookie);
    assert_eq!(
        of(&list(&server, &cookie), "set").unwrap()["state"],
        "trusted"
    );
    assert_eq!(
        of(&list(&server, &cookie), "home").unwrap()["state"],
        "locked"
    );
}
