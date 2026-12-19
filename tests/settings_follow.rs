//! Planning S item 4 and T item 3 (T1b-2): the hidden folders, a person's own folders and the
//! shared folders follow an owner's rename or move in the same step, and its Undo puts them
//! back; so for the owner the stop-gap refusals fall away. The person still sees their things, nobody else gains sight, and /api/me names only what the person may see.
//! Family and viewers are refused as before. Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn act(server: &Server, cookie: &str, req: Value) -> running::Reply {
    let plan = server.post("/api/files/plan", cookie, &req.to_string());
    if plan.code != 200 {
        return plan;
    }
    let plan = plan.json();
    if !plan["problem"].as_str().unwrap_or_default().is_empty() {
        panic!("{plan}");
    }
    server.post(
        "/api/files/run",
        cookie,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    )
}

fn names(server: &Server, cookie: &str, path: &str) -> Vec<String> {
    let mut id = 0i64;
    for part in path.split('/').filter(|p| !p.is_empty()) {
        let tree = server.get(&format!("/api/tree/{id}"), cookie).json();
        let Some(c) = tree["children"]
            .as_array()
            .and_then(|a| a.iter().find(|c| c["name"] == part))
        else {
            return Vec::new();
        };
        id = c["id"].as_i64().unwrap();
    }
    let tree = server.get(&format!("/api/tree/{id}"), cookie).json();
    tree["children"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|c| c["name"].as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn last_seq(server: &Server, owner: &str) -> i64 {
    let lines = server.get("/api/history", owner).json();
    lines["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|l| {
            l["undo"]["can"]
                .as_bool()
                .filter(|c| *c)
                .and(l["undo"]["seq"].as_i64())
        })
        .max()
        .unwrap()
}

/// S item 4: the owner renames a hidden folder; it stays hidden under its new name (also
/// after a scan), the dialog does not say it leaves hidden, and Undo puts it and its setting
/// back. A viewer never sees it.
#[test]
fn an_owners_rename_of_a_hidden_folder_keeps_it_hidden_and_undo_puts_it_back() {
    let place = Place::new();
    place.put("Private/diary.txt", &noise(1, 200));
    place.put("Home/a.txt", &noise(2, 200));
    let (server, _config) = serve_root(
        &place,
        "hidden_prefixes=['Private']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let viewer = server.person(&owner, "Ravi", "viewer", &[]);
    assert!(!names(&server, &viewer, "").contains(&"Private".to_string()));
    let plan = server.post(
        "/api/files/plan",
        &owner,
        &json!({"action": "rename", "things": [rel("Private")], "name": hex_of(b"Private 2")})
            .to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    assert_eq!(plan["problem"], "", "{plan}");
    assert!(
        !plan["lines"].to_string().contains("will see it there"),
        "it does not leave hidden: {plan}"
    );
    let ran = server.post(
        "/api/files/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    assert!(place.root().join("Private 2/diary.txt").is_file());
    let root = names(&server, &viewer, "");
    assert!(!root.contains(&"Private 2".to_string()), "{root:?}");
    server.scan_when_free(&owner);
    let root = names(&server, &viewer, "");
    assert!(
        !root.contains(&"Private 2".to_string()),
        "after a scan: {root:?}"
    );
    // Undo: the folder and its setting go back.
    let seq = last_seq(&server, &owner);
    let undo = server.post("/api/files/undo", &owner, &json!({"seq": seq}).to_string());
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(place.root().join("Private/diary.txt").is_file());
    server.scan_when_free(&owner);
    let root = names(&server, &viewer, "");
    assert!(!root.contains(&"Private".to_string()), "{root:?}");
}

/// T item 3: the owner moves a person's own folder to another place inside the same shared
/// parent; the person still sees and may change their things there, /api/me names the new
/// place, another family member gains nothing, a viewer of the parent keeps seeing it; Undo
/// puts the folder and the list back. Family are still refused the rename of their own folder.
#[test]
fn an_owners_move_of_a_persons_folder_takes_their_list_along_and_undo_puts_it_back() {
    let place = Place::new();
    place.put("Kids/Asha/a.txt", &noise(1, 200));
    place.put("Kids/Ravi/r.txt", &noise(2, 200));
    place.put("Kids/Girls/.keep", &noise(3, 10));
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let ravi = server.person(&owner, "Ravi", "family", &["Kids/Ravi"]);
    let viewer = server.person(&owner, "Neha", "viewer", &["Kids"]);
    // Family: still refused the stop-gap words.
    let r = server.post(
        "/api/files/plan",
        &asha,
        &json!({"action": "rename", "things": [rel("Kids/Asha")], "name": hex_of(b"Asha 2")})
            .to_string(),
    );
    assert_ne!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let ran = act(
        &server,
        &owner,
        json!({"action": "move", "things": [rel("Kids/Asha")], "to": rel("Kids/Girls")}),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    assert!(place.root().join("Kids/Girls/Asha/a.txt").is_file());
    let me = server.get("/api/me", &asha).json();
    assert_eq!(me["folders"], json!(["Kids/Girls/Asha"]), "{me}");
    // She sees her folder in its new place (file actions are the owner's in this version, so
    // her changes are her clean-ups, which go by her list); Ravi does not gain it.
    assert!(
        names(&server, &asha, "Kids/Girls").contains(&"Asha".to_string()),
        "{:?}",
        names(&server, &asha, "Kids/Girls")
    );
    assert!(!names(&server, &ravi, "Kids/Girls").contains(&"Asha".to_string()));
    assert_eq!(
        server.get("/api/me", &ravi).json()["folders"],
        json!(["Kids/Ravi"])
    );
    assert!(names(&server, &viewer, "Kids/Girls").contains(&"Asha".to_string()));
    // Undo of the move.
    let seq = last_seq(&server, &owner);
    let undo = server.post("/api/files/undo", &owner, &json!({"seq": seq}).to_string());
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(place.root().join("Kids/Asha/a.txt").is_file());
    let me = server.get("/api/me", &asha).json();
    assert_eq!(me["folders"], json!(["Kids/Asha"]), "{me}");
}

// ---- Planning AS (T1b-2 round 1) ----

/// The id of the folder at `path`, as the index has it now (the tree does not list a hidden
/// folder, for the owner either).
fn dir_id(config: &tidydrive::config::Config, path: &str) -> i64 {
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let mut id: i64 = conn
        .query_row(
            "SELECT id FROM dirs WHERE depth=0 ORDER BY id LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        id = conn
            .query_row(
                "SELECT id FROM dirs WHERE parent_id=?1 AND CAST(name AS TEXT)=?2",
                rusqlite::params![id, part],
                |r| r.get(0),
            )
            .unwrap_or_else(|e| panic!("{path}: {e}"));
    }
    id
}

/// The id of the file `name` in the folder `dir`, as the index has it now.
fn file_id(config: &tidydrive::config::Config, dir: i64, name: &str) -> i64 {
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    conn.query_row(
        "SELECT id FROM files WHERE dir_id=?1 AND CAST(name AS TEXT)=?2 AND status<>'gone'",
        rusqlite::params![dir, name],
        |r| r.get(0),
    )
    .unwrap()
}

/// AS MUST 2: a person who may not see the hidden folder at `path` gets nothing of it or of
/// the file `name` in it: not in the tree of the folder above, not its rows or facts by id, not
/// in the search, no preview and no download.
#[allow(clippy::too_many_arguments)]
fn gets_nothing(
    server: &Server,
    config: &tidydrive::config::Config,
    who: &str,
    whose: &str,
    path: &str,
    name: &str,
    find: &str,
) {
    let dir = dir_id(config, path);
    let file = file_id(config, dir, name);
    let (above, last) = path.rsplit_once('/').unwrap_or(("", path));
    assert!(
        !names(server, who, above).contains(&last.to_string()),
        "{whose} sees {path} (with {name}) in the tree of {above:?}"
    );
    for route in [
        format!("/api/tree/{dir}"),
        format!("/api/tree/{dir}/rows"),
        format!("/api/file/{file}"),
        format!("/api/view?place=archive&id=f{file}"),
        format!("/api/view?place=archive&id=f{file}&download=1"),
        format!(
            "/api/view?place=archive&rel={}",
            hex_of(format!("{path}/{name}").as_bytes())
        ),
        format!(
            "/api/view?place=archive&rel={}&download=1",
            hex_of(format!("{path}/{name}").as_bytes())
        ),
    ] {
        let r = server.get(&route, who);
        assert!(
            r.code != 200,
            "{whose} got {route}: {}",
            String::from_utf8_lossy(&r.body)
        );
    }
    let found = server.get(&format!("/api/search?q={find}"), who);
    assert!(
        found.code != 200
            || found.json()["rows"]
                .as_array()
                .is_none_or(|rows| rows.is_empty()),
        "{whose} found {find}: {}",
        String::from_utf8_lossy(&found.body)
    );
}

/// AS MUST 2: the safe side. Hidden is the settings file's entry and the place a rename or a
/// move took it to, both: after the owner renames a hidden folder, a new folder made at the old
/// name is hidden too; the renamed folder stays hidden after it is moved into a shared folder.
/// Family and a viewer get nothing of any of them from the tree, rows by id, the facts of a
/// file, the search, a preview or a download.
#[test]
fn the_old_name_and_where_a_hidden_folder_went_are_both_hidden_from_family_and_viewers() {
    let place = Place::new();
    place.put("Home/Private/diary.txt", &noise(1, 200));
    place.put("Home/a.txt", &noise(2, 200));
    place.put("Ours/x.txt", &noise(3, 200));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Home/Private']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let shared = server.post("/api/people/shared", &owner, r#"{"folders":["Ours"]}"#);
    assert_eq!(
        shared.code,
        200,
        "{}",
        String::from_utf8_lossy(&shared.body)
    );
    let asha = server.person(&owner, "Asha", "family", &["Home"]);
    let ravi = server.person(&owner, "Ravi", "viewer", &[]);
    let people = [(&asha, "family"), (&ravi, "a viewer")];
    for (who, whose) in people {
        gets_nothing(
            &server,
            &config,
            who,
            whose,
            "Home/Private",
            "diary.txt",
            "diary",
        );
    }
    // The owner renames it.
    let ran = act(
        &server,
        &owner,
        json!({"action": "rename", "things": [rel("Home/Private")], "name": hex_of(b"Private 2")}),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    // A new folder at the old name, with a file in it, made in the app and found by a scan.
    let made = act(
        &server,
        &owner,
        json!({"action": "new_folder", "to": rel("Home"), "name": hex_of(b"Private")}),
    );
    assert_eq!(made.code, 200, "{}", String::from_utf8_lossy(&made.body));
    place.put("Home/Private/letter.txt", &noise(4, 200));
    server.scan(&owner);
    for (who, whose) in people {
        gets_nothing(
            &server,
            &config,
            who,
            whose,
            "Home/Private 2",
            "diary.txt",
            "diary",
        );
        gets_nothing(
            &server,
            &config,
            who,
            whose,
            "Home/Private",
            "letter.txt",
            "letter",
        );
    }
    // The renamed folder moved into the shared folder stays hidden there.
    let ran = act(
        &server,
        &owner,
        json!({"action": "move", "things": [rel("Home/Private 2")], "to": rel("Ours")}),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    assert!(place.root().join("Ours/Private 2/diary.txt").is_file());
    server.scan(&owner);
    for (who, whose) in people {
        gets_nothing(
            &server,
            &config,
            who,
            whose,
            "Ours/Private 2",
            "diary.txt",
            "diary",
        );
        gets_nothing(
            &server,
            &config,
            who,
            whose,
            "Home/Private",
            "letter.txt",
            "letter",
        );
        assert!(
            names(&server, who, "").contains(&"Ours".to_string()),
            "{whose} still sees the shared folder"
        );
    }
}

/// AS MUST 2: the Undo of the rename puts the folder back at the settings file's name, and the
/// place it had been taken to is dropped from what is hidden (only the entry stays).
#[test]
fn undo_of_the_rename_drops_the_place_the_hidden_folder_was_taken_to() {
    let place = Place::new();
    place.put("Home/Private/diary.txt", &noise(1, 200));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Home/Private']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let hidden = || -> Vec<String> {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        let list: String = conn
            .query_row("SELECT hidden_prefixes FROM roots", [], |r| r.get(0))
            .unwrap();
        let mut v: Vec<String> = serde_json::from_str(&list).unwrap();
        v.sort();
        v
    };
    let ran = act(
        &server,
        &owner,
        json!({"action": "rename", "things": [rel("Home/Private")], "name": hex_of(b"Private 2")}),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    assert_eq!(hidden(), ["Home/Private", "Home/Private 2"]);
    let seq = last_seq(&server, &owner);
    let undo = server.post("/api/files/undo", &owner, &json!({"seq": seq}).to_string());
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(place.root().join("Home/Private/diary.txt").is_file());
    assert_eq!(hidden(), ["Home/Private"]);
    server.scan(&owner);
    assert_eq!(hidden(), ["Home/Private"], "after a scan too");
}
