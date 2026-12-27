//! Linked folders (backlog 17, item 1a): which folders share files with one, by second names and
//! by copies, and who sees what of it. Made-up files and names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;

use common::*;
use running::*;
use serde_json::{Value, json};
use std::collections::HashSet;
use tidydrive::config::Config;
use tidydrive::linked;
use tidydrive::rollup::{self, Scope};

const SAFETY: &str = "[safety]\nsnapshots='off'\nowner_name='Sam'\n";

fn open(config: &Config) -> (rusqlite::Connection, i64) {
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root = tidydrive::scan::root_id(&conn, config).unwrap();
    (conn, root)
}

fn dir_id(config: &Config, path: &str) -> i64 {
    let (conn, root) = open(config);
    tidydrive::db::dir_at(&conn, root, path.as_bytes())
        .unwrap()
        .unwrap_or_else(|| panic!("{path} is not in the index"))
}

fn ask(server: &Server, config: &Config, cookie: &str, path: &str) -> Value {
    let got = server.get(
        &format!("/api/folders/linked?dir={}", dir_id(config, path)),
        cookie,
    );
    assert_eq!(got.code, 200, "{}", String::from_utf8_lossy(&got.body));
    got.json()
}

/// (path, second names, copies) of each line, in the order given.
fn lines(answer: &Value) -> Vec<(String, i64, i64)> {
    answer["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            let (names, copies) = (l["names"].as_i64().unwrap(), l["copies"].as_i64().unwrap());
            assert_eq!(l["shared"], names + copies, "{l}");
            (
                l["folder"]["path"].as_str().unwrap().to_string(),
                names,
                copies,
            )
        })
        .collect()
}

fn found(list: &[(&str, i64, i64)]) -> Vec<(String, i64, i64)> {
    list.iter()
        .map(|(p, n, c)| (p.to_string(), *n, *c))
        .collect()
}

/// The folders linked to `path` for the owner, without a server.
fn plain(place: &Place, path: &str, most: usize) -> (Vec<(String, i64, i64)>, bool) {
    let config = place.config("");
    let conn = place.scan(&config);
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let roll = rollup::count(&conn, root, &[], &Scope(None)).unwrap();
    let dir = dir_id(&config, path);
    let got = linked::find(&conn, &roll, dir, &HashSet::new(), most).unwrap();
    let mut paths = tidydrive::db::Paths::default();
    let list = got
        .list
        .iter()
        .map(|l| {
            let p = paths.bytes(&conn, l.dir, None).unwrap();
            (String::from_utf8(p).unwrap(), l.names, l.copies)
        })
        .collect();
    (list, got.partial)
}

fn all(place: &Place, path: &str) -> Vec<(String, i64, i64)> {
    let (list, partial) = plain(place, path, linked::MOST_ROWS);
    assert!(!partial);
    list
}

/// `n` files numbered from `from`, in `dir`; the same number is the same content.
fn put(place: &Place, dir: &str, from: u64, n: u64) {
    for i in from..from + n {
        place.put(&format!("{dir}/{i}.jpg"), &noise(1000 + i, 900));
    }
}

fn link(place: &Place, from: &str, to: &str, first: u64, n: u64) {
    for i in first..first + n {
        place.link(&format!("{from}/{i}.jpg"), &format!("{to}/{i}.jpg"));
    }
}

// ---------------------------------------------------------------- What is counted

#[test]
fn names_and_copies_are_counted_apart_and_each_file_once() {
    let place = Place::new();
    put(&place, "Backup 2020", 0, 6);
    // 0 to 2 are second names, 3 and 4 copies, 9 is only here; 0 also has a copy there.
    link(&place, "Backup 2020", "Photos", 0, 3);
    put(&place, "Photos", 3, 2);
    put(&place, "Photos", 9, 1);
    place.put("Backup 2020/again.jpg", &noise(1000, 900));
    // Empty files say nothing.
    place.put("Photos/.nomedia", b"");
    place.put("Backup 2020/.nomedia", b"");
    let (server, config) = serve(&place, "data", "", SAFETY);
    let owner = server.login();
    server.scan(&owner);
    let got = ask(&server, &config, &owner, "Photos");
    assert_eq!(lines(&got), found(&[("Backup 2020", 3, 2)]), "{got}");
    assert_eq!(got["files"], 6);
    assert_eq!(got["partial"], false);
    let line = &got["folders"][0];
    assert_eq!(line["said"], "Backup 2020");
    assert_eq!(line["folder"]["name"], "Backup 2020");
    assert_eq!(line["folder"]["roll"]["files"], 7);
    // The other way round: `again.jpg` is a copy of what Photos has under another name.
    let back = ask(&server, &config, &owner, "Backup 2020");
    assert_eq!(lines(&back), found(&[("Photos", 3, 3)]), "{back}");
}

#[test]
fn a_folder_without_shared_files_has_none_and_the_top_folder_too() {
    let place = Place::new();
    put(&place, "Photos", 0, 2);
    // Copies inside the folder itself are no link to another one.
    put(&place, "Photos/Old", 0, 2);
    put(&place, "Work", 5, 1);
    assert_eq!(all(&place, "Photos"), []);
    assert_eq!(all(&place, "Work"), []);
    assert_eq!(all(&place, ""), []);
}

#[test]
fn what_waits_in_the_safe_bin_never_counts() {
    let place = Place::new();
    put(&place, "Photos", 0, 4);
    put(&place, "Old", 0, 4);
    let (server, config) = serve(&place, "data", "", SAFETY);
    let owner = server.login();
    server.scan(&owner);
    let main = json!({"dir": dir_id(&config, "Photos"), "main": true}).to_string();
    assert_eq!(server.post("/api/main/set", &owner, &main).code, 200);
    assert_eq!(
        lines(&ask(&server, &config, &owner, "Photos")),
        found(&[("Old", 0, 4)])
    );
    let plan = json!({"ask": {"kind": "folder", "dir": dir_id(&config, "Old")}, "days": 90});
    let plan = server
        .post("/api/cleanup/plan", &owner, &plan.to_string())
        .json();
    let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
    let run = server.post("/api/cleanup/run", &owner, &run.to_string());
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let after = ask(&server, &config, &owner, "Photos");
    assert_eq!(lines(&after), [], "{after}");
}

#[test]
fn it_stops_at_the_most_rows_and_says_so() {
    let place = Place::new();
    put(&place, "Photos", 0, 20);
    put(&place, "Old", 0, 10);
    link(&place, "Photos", "Old", 10, 10);
    let (list, partial) = plain(&place, "Photos", 30);
    assert!(partial);
    let shared: i64 = list.iter().map(|l| l.1 + l.2).sum();
    assert!(shared > 0 && shared < 20, "{list:?}");
    let (list, partial) = plain(&place, "Photos", 10_000);
    assert!(!partial);
    assert_eq!(list, found(&[("Old", 10, 10)]));
}

// ---------------------------------------------------------------- Which folder is named

#[test]
fn the_parts_of_one_folder_are_named_as_that_folder() {
    let place = Place::new();
    put(&place, "Photos", 0, 6);
    put(&place, "Backup 2020/A", 0, 3);
    put(&place, "Backup 2020/B", 3, 2);
    // Another top folder never joins it: the top of the Archive is not named.
    put(&place, "Work", 5, 1);
    assert_eq!(
        all(&place, "Photos"),
        found(&[("Backup 2020", 0, 5), ("Work", 0, 1)])
    );
}

#[test]
fn a_folder_deep_down_is_named_itself() {
    let place = Place::new();
    put(&place, "Photos/Trip 2019", 0, 3);
    put(&place, "Old/Work copy/Album", 0, 3);
    put(&place, "Old/Other", 50, 1);
    assert_eq!(
        all(&place, "Photos/Trip 2019"),
        found(&[("Old/Work copy/Album", 0, 3)])
    );
}

#[test]
fn copies_that_lie_side_by_side_are_named_one_by_one() {
    let place = Place::new();
    put(&place, "Photos", 0, 10);
    // Two copies of one drive, by date: none of them holds all, and they overlap.
    put(&place, "Drives/Cam/2024-01-01", 0, 8);
    put(&place, "Drives/Cam/2024-06-01", 4, 6);
    assert_eq!(
        all(&place, "Photos"),
        found(&[
            ("Drives/Cam/2024-01-01", 0, 8),
            ("Drives/Cam/2024-06-01", 0, 6)
        ])
    );
}

#[test]
fn a_folder_above_or_beside_is_right() {
    let place = Place::new();
    put(&place, "Photos/Trip 2019", 0, 4);
    put(&place, "Photos/Album", 0, 2);
    // Directly in the folder above: that one is never named.
    put(&place, "Photos", 2, 1);
    assert_eq!(
        all(&place, "Photos/Trip 2019"),
        found(&[("Photos/Album", 0, 2)])
    );
}

#[test]
fn files_directly_in_a_folder_name_that_folder() {
    let place = Place::new();
    put(&place, "Photos", 0, 4);
    put(&place, "Old", 0, 4);
    put(&place, "Old/Album", 0, 2);
    assert_eq!(all(&place, "Photos"), found(&[("Old", 0, 4)]));
}

#[test]
fn the_five_that_share_the_most_come_first() {
    let place = Place::new();
    put(&place, "Photos", 0, 8);
    for (i, name) in ["Old", "Keep", "Other", "Spare", "Work", "Shared"]
        .iter()
        .enumerate()
    {
        put(&place, name, 0, i as u64 + 1);
    }
    // As many as Shared, but as second names: before it.
    link(&place, "Photos", "Documents", 0, 6);
    assert_eq!(
        all(&place, "Photos"),
        found(&[
            ("Documents", 6, 0),
            ("Shared", 0, 6),
            ("Work", 0, 5),
            ("Spare", 0, 4),
            ("Other", 0, 3)
        ])
    );
}

// ---------------------------------------------------------------- Who sees what

struct World {
    _place: Place,
    server: Server,
    config: Config,
    owner: String,
    asha: String,
    neha: String,
    viewer: String,
}

/// Asha and Neha (a viewer of some folders) are shown Kids/Asha, with a hidden folder in it, and
/// Shared. The same four files are everywhere.
fn world() -> World {
    let place = Place::new();
    for dir in [
        "Kids/Asha/Album",
        "Kids/Asha/Private",
        "Kids/Ravi",
        "Shared/Trip 2019",
        "Work",
    ] {
        put(&place, dir, 0, 4);
    }
    place.link("Kids/Asha/Album/0.jpg", "Kids/Asha/Album copy/0.jpg");
    place.link("Kids/Asha/Album/0.jpg", "Kids/Asha/Private/other.jpg");
    let (server, config) = serve_root(&place, "hidden_prefixes=['Kids/Asha/Private']", SAFETY, &[]);
    let owner = server.login();
    server.scan(&owner);
    let shared = server.post(
        "/api/people/shared",
        &owner,
        &json!({"folders": ["Shared"]}).to_string(),
    );
    assert_eq!(
        shared.code,
        200,
        "{}",
        String::from_utf8_lossy(&shared.body)
    );
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let neha = server.person(&owner, "Neha", "viewer", &["Kids/Asha"]);
    let viewer = server.person(&owner, "Ravi", "viewer", &[]);
    World {
        _place: place,
        server,
        config,
        owner,
        asha,
        neha,
        viewer,
    }
}

#[test]
fn each_person_counts_only_what_they_are_shown_and_never_a_hidden_folder() {
    let w = world();
    let some = found(&[("Shared/Trip 2019", 0, 4), ("Kids/Asha/Album copy", 1, 0)]);
    let everything = found(&[
        ("Shared/Trip 2019", 0, 4),
        ("Work", 0, 4),
        ("Kids/Ravi", 0, 4),
        ("Kids/Asha/Album copy", 1, 0),
    ]);
    for (who, cookie, want) in [
        ("owner", &w.owner, &everything),
        ("family", &w.asha, &some),
        ("a viewer of some", &w.neha, &some),
        ("a viewer of everything", &w.viewer, &everything),
    ] {
        let got = ask(&w.server, &w.config, cookie, "Kids/Asha/Album");
        let (mut have, mut want) = (lines(&got), want.clone());
        have.sort();
        want.sort();
        assert_eq!(have, want, "{who}: {got}");
        assert!(!got.to_string().contains("Private"), "{who}: {got}");
        assert_eq!(got["files"], 4, "{who}");
    }
}

#[test]
fn a_folder_that_may_not_be_opened_answers_as_the_tree_does() {
    let w = world();
    for path in ["Kids/Asha/Private", "Kids/Ravi", "Work"] {
        for cookie in [&w.asha, &w.neha] {
            let dir = dir_id(&w.config, path);
            let got = w
                .server
                .get(&format!("/api/folders/linked?dir={dir}"), cookie);
            let tree = w.server.get(&format!("/api/tree/{dir}"), cookie);
            assert_eq!((got.code, tree.code), (404, 404), "{path}");
            assert_eq!(got.body, tree.body, "{path}");
        }
    }
    for cookie in [&w.owner, &w.asha, &w.neha, &w.viewer] {
        let none = w.server.get("/api/folders/linked?dir=999999", cookie);
        assert_eq!(none.code, 404);
    }
    assert_eq!(w.server.get("/api/folders/linked?dir=1", "").code, 401);
    // It only reads: a press is no way to it.
    assert_eq!(
        w.server
            .post("/api/folders/linked?dir=1", &w.owner, "{}")
            .code,
        405
    );
}

/// The buttons, by the server's own rules: (may merge, may be a Main folder); None: not offered.
#[test]
fn the_buttons_follow_what_each_person_may_do() {
    let w = world();
    let buttons = |cookie: &str, at: &str| {
        let got = ask(&w.server, &w.config, cookie, "Kids/Asha/Album");
        let line = got["folders"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["folder"]["path"] == at)
            .unwrap_or_else(|| panic!("{at}: {got}"))
            .clone();
        for b in ["merge", "main"] {
            // A refused button says why.
            assert_eq!(
                line[b]["ok"] == false,
                line[b]["why"].as_str().is_some_and(|s| !s.is_empty()),
                "{line}"
            );
        }
        (line["merge"]["ok"].as_bool(), line["main"]["ok"].as_bool())
    };
    let (yes, no) = (Some(true), Some(false));
    assert_eq!(buttons(&w.owner, "Work"), (yes, yes));
    assert_eq!(buttons(&w.owner, "Shared/Trip 2019"), (yes, yes));
    assert_eq!(buttons(&w.asha, "Kids/Asha/Album copy"), (yes, yes));
    // Shared: the owner decides about it.
    assert_eq!(buttons(&w.asha, "Shared/Trip 2019"), (no, no));
    for viewer in [&w.neha, &w.viewer] {
        assert_eq!(buttons(viewer, "Shared/Trip 2019"), (None, None));
    }

    // A Main folder is not offered as one again; a merge may still keep it.
    let set = json!({"dir": dir_id(&w.config, "Work"), "main": true}).to_string();
    assert_eq!(w.server.post("/api/main/set", &w.owner, &set).code, 200);
    assert_eq!(buttons(&w.owner, "Work"), (yes, None));
    // A protected folder is not merged.
    let protect = json!({"kind": "tree", "path": "Work"}).to_string();
    assert_eq!(w.server.post("/api/protect", &w.owner, &protect).code, 200);
    assert_eq!(buttons(&w.owner, "Work"), (no, None));
}
