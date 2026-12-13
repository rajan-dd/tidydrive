//! Copy into a Main folder and Merge ask the person's own view (`Seen`), at the Plan and at
//! the press, as every other action does (security review of group 2, MUST 1; planning AZ):
//! family never copies a hidden folder into sight, never writes into one, never sends the top
//! of their own folders to the Safe Bin; a hidden folder's id gets the words of a folder not in
//! the list, before any words that could name it; the list of Main folders holds only those
//! the person may write into. For family and a viewer. Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;

use common::*;
use running::*;
use serde_json::{Value, json};

const NOT_LISTED: &str = "This folder is not in the list any more.";
const KEPT: &str = "That name is kept for the owner.";

struct World {
    place: Place,
    server: Server,
    config: tidydrive::config::Config,
    owner: String,
    /// Family, with Owner (where Owner/Private is hidden) and Kids/Ravi.
    ravi: String,
    /// A viewer of Owner.
    neha: String,
}

fn world() -> World {
    let place = Place::new();
    place.put("Owner/Private/notes.txt", b"private notes private notes");
    place.put("Owner/Private/a.jpg", &noise(1, 3000));
    place.put("Owner/Private/Trip 2019/0.jpg", &noise(2, 3000));
    place.put("Owner/Album/x.jpg", &noise(3, 3000));
    place.put("Owner/Old/n.jpg", &noise(4, 3000));
    place.put("Kids/Ravi/r.txt", &noise(5, 3000));
    place.put("Kids/Ravi/a/x.txt", &noise(7, 3000));
    place.put("Kids/Ravi/b/y.txt", &noise(8, 3000));
    place.put("Owner/Old/Secret/s.txt", &noise(9, 3000));
    place.put("Kids/Asha/s.txt", &noise(6, 3000));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Private', 'Owner/Old/Secret']",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let ravi = server.person(&owner, "Ravi", "family", &["Owner", "Kids/Ravi"]);
    let neha = server.person(&owner, "Neha", "viewer", &["Owner"]);
    World {
        place,
        server,
        config,
        owner,
        ravi,
        neha,
    }
}

impl World {
    /// A folder's id in the index (a hidden one is not in the owner's tree either).
    fn id(&self, path: &str) -> i64 {
        let conn = tidydrive::db::open(&self.config.db_path()).unwrap();
        let root = tidydrive::scan::root_id(&conn, &self.config).unwrap();
        tidydrive::db::dir_at(&conn, root, path.as_bytes())
            .unwrap()
            .unwrap_or_else(|| panic!("{path} is not in the index"))
    }
    fn main(&self, path: &str) {
        let r = self.server.post(
            "/api/main/set",
            &self.owner,
            &json!({"dir": self.id(path), "main": true}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    }
    fn plan(&self, who: &str, kind: &str, dir: i64, other: i64) -> (u16, String) {
        let r = self.server.post(
            "/api/copy/plan",
            who,
            &json!({"kind": kind, "dir": dir, "other": other, "days": 30}).to_string(),
        );
        (r.code, String::from_utf8_lossy(&r.body).into_owned())
    }
    fn has(&self, path: &str) -> bool {
        self.place.root().join(path).exists()
    }
}

/// Probe 1: a merge of the hidden folder into one in sight (and the other way round) is
/// refused at the Plan with the words of a folder not in the list; nothing is copied.
#[test]
fn family_cannot_merge_a_hidden_folder_into_sight_nor_into_it() {
    let w = world();
    let private = w.id("Owner/Private");
    let album = w.id("Owner/Album");
    for (dir, other) in [(album, private), (private, album)] {
        let (code, body) = w.plan(&w.ravi, "merge", dir, other);
        assert_eq!(code, 404, "family: {body}");
        assert!(body.contains(NOT_LISTED), "{body}");
        assert!(!body.contains("Private"), "{body}");
        let (code, body) = w.plan(&w.neha, "merge", dir, other);
        assert_eq!(code, 403, "a viewer: {body}");
        assert!(!body.contains("Private"), "{body}");
    }
    assert!(!w.has("Owner/Album/notes.txt"));
    assert!(w.has("Owner/Private/notes.txt"));
}

/// Probe 2: family never copies into a hidden Main folder.
#[test]
fn family_cannot_copy_into_a_hidden_main_folder() {
    let w = world();
    w.main("Owner/Private");
    let old = w.id("Owner/Old");
    let private = w.id("Owner/Private");
    let (code, body) = w.plan(&w.ravi, "gather", old, private);
    assert_eq!(code, 404, "family: {body}");
    assert!(body.contains(NOT_LISTED), "{body}");
    assert!(!body.contains("Private"), "{body}");
    let (code, body) = w.plan(&w.neha, "gather", old, private);
    assert_eq!(code, 403, "a viewer: {body}");
    assert!(!body.contains("Private"), "{body}");
    assert!(!w.has("Owner/Private/From Old"));
}

/// Probe 3: a folder below a hidden one, by id, gets the words of a folder not in the list,
/// never words that name it.
#[test]
fn a_folder_below_a_hidden_one_is_never_named_in_the_words() {
    let w = world();
    w.main("Owner/Private");
    w.main("Owner/Album");
    let trip = w.id("Owner/Private/Trip 2019");
    let album = w.id("Owner/Album");
    for (kind, dir, other) in [("gather", trip, album), ("merge", album, trip)] {
        let (code, body) = w.plan(&w.ravi, kind, dir, other);
        assert_eq!(code, 404, "family, {kind}: {body}");
        assert!(body.contains(NOT_LISTED), "{body}");
        assert!(
            !body.contains("Private") && !body.contains("Trip"),
            "{body}"
        );
        let (code, body) = w.plan(&w.neha, kind, dir, other);
        assert_eq!(code, 403, "a viewer, {kind}: {body}");
        assert!(
            !body.contains("Private") && !body.contains("Trip"),
            "{body}"
        );
    }
}

/// Probe 4: the Main folders a person may pick are only those they may write into: never a
/// hidden one, none for a viewer.
#[test]
fn the_list_of_main_folders_holds_only_those_the_person_may_write_into() {
    let w = world();
    w.main("Owner/Private");
    w.main("Owner/Album");
    let paths = |who: &str| -> Vec<String> {
        let r = w.server.get("/api/copy/mains", who);
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
        r.json()
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["path"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(paths(&w.owner), vec!["Owner/Album", "Owner/Private"]);
    assert_eq!(paths(&w.ravi), vec!["Owner/Album"], "family");
    assert_eq!(paths(&w.neha), Vec::<String>::new(), "a viewer");
}

/// Probe 5: family never sends the top of their own folders to the Safe Bin by a merge, nor a
/// folder that holds a hidden one.
#[test]
fn family_cannot_merge_away_the_top_of_their_own_folders() {
    let w = world();
    let old = w.id("Owner/Old");
    let ravi = w.id("Kids/Ravi");
    let owner = w.id("Owner");
    for (dir, other) in [(old, ravi), (ravi, owner)] {
        let (code, body) = w.plan(&w.ravi, "merge", dir, other);
        assert_eq!(code, 403, "family: {body}");
        // True words for a person's own folders too, with no reason (planning BD).
        assert!(body.contains("Only Sam can change that folder."), "{body}");
        assert!(!body.contains("Private"), "{body}");
        let (code, body) = w.plan(&w.neha, "merge", dir, other);
        assert_eq!(code, 403, "a viewer: {body}");
    }
    assert!(w.has("Kids/Ravi/r.txt"));
    assert!(w.has("Owner/Private/notes.txt"));
}

/// The press asks again: a Plan made while the person might, pressed after the target became
/// a shared folder (family never writes into one), is refused and nothing is copied.
#[test]
fn the_press_asks_the_persons_view_again() {
    let w = world();
    w.main("Owner/Album");
    let a = w.id("Kids/Ravi/a");
    let album = w.id("Owner/Album");
    let (code, body) = w.plan(&w.ravi, "gather", a, album);
    assert_eq!(code, 200, "{body}");
    let plan: Value = serde_json::from_str(&body).unwrap();
    let r = w.server.post(
        "/api/people/shared",
        &w.owner,
        r#"{"folders":["Owner/Album"]}"#,
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let r = w.server.post(
        "/api/copy/run",
        &w.ravi,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(r.code, 403, "{}", String::from_utf8_lossy(&r.body));
    assert!(!w.has("Owner/Album/From a"));
}

/// Code review of the hotfix, SHOULD 1 (P1): a folder that holds a hidden one is not copied
/// from by family, even their own top folder: its hidden files would arrive in sight.
#[test]
fn family_cannot_copy_from_a_folder_that_holds_a_hidden_one() {
    let w = world();
    w.main("Kids/Ravi");
    let owner = w.id("Owner");
    let target = w.id("Kids/Ravi");
    let (code, body) = w.plan(&w.ravi, "gather", owner, target);
    assert_eq!(code, 403, "family: {body}");
    assert!(
        !body.contains("Private") && !body.contains("notes"),
        "{body}"
    );
    assert!(!w.has("Kids/Ravi/From Owner"));
}

/// Code review of the hotfix, SHOULD 1 (P2): a folder that holds a hidden one is never merged
/// away by family (it would go to the Safe Bin), nor merged into (its layout could put files
/// into the hidden folder).
#[test]
fn family_cannot_merge_a_folder_that_holds_a_hidden_one_either_way() {
    let w = world();
    let old = w.id("Owner/Old");
    let album = w.id("Owner/Album");
    for (dir, other) in [(album, old), (old, album)] {
        let (code, body) = w.plan(&w.ravi, "merge", dir, other);
        assert_eq!(code, 403, "family: {body}");
        assert!(!body.contains("Secret"), "{body}");
    }
    assert!(w.has("Owner/Old/Secret/s.txt"));
}

/// The press asks a merge again too: the folder that goes to the Safe Bin became shared after
/// the Plan, so family may not change it any more.
#[test]
fn the_press_asks_a_merge_again() {
    let w = world();
    let a = w.id("Kids/Ravi/a");
    let b = w.id("Kids/Ravi/b");
    let (code, body) = w.plan(&w.ravi, "merge", a, b);
    assert_eq!(code, 200, "{body}");
    let plan: Value = serde_json::from_str(&body).unwrap();
    let r = w.server.post(
        "/api/people/shared",
        &w.owner,
        r#"{"folders":["Kids/Ravi/b"]}"#,
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let r = w.server.post(
        "/api/copy/run",
        &w.ravi,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 403, "{}", String::from_utf8_lossy(&r.body));
    assert!(w.has("Kids/Ravi/b/y.txt"));
}

/// Code review of the hotfix, SHOULD 2 (P3): the Plan and the press ask one rename rule: a
/// "new" name that is the folder's own name is no rename, so family may merge into the top of
/// their own folders typing its own name.
#[test]
fn a_new_name_equal_to_the_folders_own_name_is_no_rename() {
    let w = world();
    let ravi = w.id("Kids/Ravi");
    let a = w.id("Kids/Ravi/a");
    let r = w.server.post(
        "/api/copy/plan",
        &w.ravi,
        &json!({"kind": "merge", "dir": ravi, "other": a, "name": "Ravi", "days": 30}).to_string(),
    );
    assert_eq!(
        r.code,
        409,
        "inside one another: {}",
        String::from_utf8_lossy(&r.body)
    );
    let old = w.id("Owner/Album");
    let r = w.server.post(
        "/api/copy/plan",
        &w.ravi,
        &json!({"kind": "merge", "dir": ravi, "other": old, "name": "Ravi", "days": 30})
            .to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.json()["newName"], Value::Null);
}

/// Security review of the hotfix, MUST 1: a merge's new name is a new place, and never one
/// hidden for family: in any capitals, and also a hidden name with no folder there yet. Asked
/// before any words say whether the name is taken.
#[test]
fn family_cannot_give_a_merged_folder_a_hidden_name() {
    let w = world();
    let album = w.id("Owner/Album");
    let a = w.id("Kids/Ravi/a");
    for name in ["private", "PRIVATE", "Private"] {
        let r = w.server.post(
            "/api/copy/plan",
            &w.ravi,
            &json!({"kind": "merge", "dir": album, "other": a, "name": name, "days": 30})
                .to_string(),
        );
        let body = String::from_utf8_lossy(&r.body).into_owned();
        // The plain rename route's answer and words (ruling S addition 1).
        assert_eq!(r.code, 409, "{name}: {body}");
        assert!(body.contains(KEPT), "{body}");
        assert!(
            !body.contains("there already") && !body.contains("Private"),
            "{body}"
        );
        let r = w.server.post(
            "/api/copy/plan",
            &w.neha,
            &json!({"kind": "merge", "dir": album, "other": a, "name": name, "days": 30})
                .to_string(),
        );
        assert_eq!(r.code, 403, "a viewer");
        assert!(!String::from_utf8_lossy(&r.body).contains("Private"));
    }
    // A hidden name with no folder there yet.
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    conn.execute(
        "UPDATE roots SET hidden_prefixes='[\"Owner/Private\",\"Owner/Old/Secret\",\"Owner/Later\"]'",
        [],
    )
    .unwrap();
    let r = w.server.post(
        "/api/copy/plan",
        &w.ravi,
        &json!({"kind": "merge", "dir": album, "other": a, "name": "Later", "days": 30})
            .to_string(),
    );
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    assert!(String::from_utf8_lossy(&r.body).contains(KEPT));
    assert!(w.has("Owner/Album/x.jpg") && w.has("Kids/Ravi/a/x.txt"));
}

/// Security review of the hotfix, MUST 1: family's Undo merge of a folder that is now hidden
/// (the setting changed after the merge) is refused: it would bring what is kept there into
/// sight.
#[test]
fn family_cannot_undo_a_merge_whose_folder_is_now_hidden() {
    let w = world();
    let a = w.id("Kids/Ravi/a");
    let b = w.id("Kids/Ravi/b");
    let r = w.server.post(
        "/api/copy/plan",
        &w.ravi,
        &json!({"kind": "merge", "dir": a, "other": b, "name": "c", "days": 30}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let plan = r.json();
    let r = w.server.post(
        "/api/copy/run",
        &w.ravi,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let id = plan["id"].as_i64().unwrap();
    let j = w
        .server
        .wait_for(&w.ravi, &format!("/api/copy/jobs/{id}"), |j| {
            matches!(j["state"].as_str(), Some("done" | "failed"))
        });
    assert_eq!(j["state"], "done", "{j}");
    assert!(w.has("Kids/Ravi/c/x.txt"));
    // The owner hides Kids/Ravi/c and keeps something there.
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    conn.execute(
        "UPDATE roots SET hidden_prefixes='[\"Owner/Private\",\"Owner/Old/Secret\",\"Kids/Ravi/c\"]'",
        [],
    )
    .unwrap();
    w.place.put("Kids/Ravi/c/secret.txt", b"kept by Sam");
    let r = w
        .server
        .post("/api/copy/undo", &w.ravi, &json!({"id": id}).to_string());
    assert_eq!(r.code, 403, "{}", String::from_utf8_lossy(&r.body));
    assert!(!String::from_utf8_lossy(&r.body).contains("secret"));
    let r = w
        .server
        .post("/api/copy/undo", &w.neha, &json!({"id": id}).to_string());
    assert_eq!(r.code, 403, "a viewer");
    assert!(w.has("Kids/Ravi/c/secret.txt") && !w.has("Kids/Ravi/a"));
}

/// Planning BC: the merge's rename step asks the rename rule again, under the engine lock: a
/// merge pressed while its new name was allowed, whose name became hidden before the rename
/// step (the program stopped in the middle, the setting changed), renames nothing.
#[test]
fn the_rename_step_asks_the_rename_rule_again() {
    let place = Place::new();
    place.put("Kids/Ravi/a/x.txt", &noise(7, 3000));
    place.put("Kids/Ravi/b/y.txt", &noise(8, 3000));
    let (mut server, config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Private']",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[("TIDYDRIVE_FAILPOINT", "copy_new_file:1".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let ravi = server.person(&owner, "Ravi", "family", &["Kids/Ravi"]);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let id = |p: &str| {
        tidydrive::db::dir_at(&conn, root, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    let r = server.post(
        "/api/copy/plan",
        &ravi,
        &json!({"kind": "merge", "dir": id("Kids/Ravi/a"), "other": id("Kids/Ravi/b"), "name": "c", "days": 30})
            .to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let plan = r.json();
    drop(conn);
    let r = server.post(
        "/api/copy/run",
        &ravi,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while server.child.try_wait().unwrap().is_none() {
        assert!(
            std::time::Instant::now() < end,
            "the failpoint was not reached"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let port = server.port;
    drop(server);
    // The owner hides Kids/Ravi/c before the program starts again.
    let path = place.dir.path().join("data.toml");
    let text = std::fs::read_to_string(&path).unwrap().replace(
        "hidden_prefixes=['Owner/Private']",
        "hidden_prefixes=['Owner/Private', 'Kids/Ravi/c']",
    );
    std::fs::write(&path, text).unwrap();
    let server = launch(&path, port, &[]);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let owner = server.login();
    let pid = plan["id"].as_i64().unwrap();
    let j = server.wait_for(&owner, &format!("/api/copy/jobs/{pid}"), |j| {
        matches!(j["state"].as_str(), Some("done" | "failed"))
    });
    assert!(
        !place.root().join("Kids/Ravi/c").exists(),
        "renamed into a hidden name: {j}"
    );
    assert!(place.root().join("Kids/Ravi/a").exists(), "{j}");
}

/// Planning BD (UI review of the hotfix, MUST 1 and SHOULD 3): the Folders screen offers a copy
/// into a Main folder only when the person may write into it, by the same answer as
/// /api/copy/mains; and a folder whose only subfolder is hidden shows no open arrow to a person
/// shown some folders. For family and a viewer of some folders.
#[test]
fn the_main_folder_offer_and_the_open_arrow_follow_what_the_person_is_shown() {
    let place = Place::new();
    place.put("Owner/Album/x.jpg", &noise(3, 3000));
    place.put("Owner/Keep/x.jpg", &noise(3, 3000));
    place.put("Owner/Keep/Secret/s.txt", &noise(4, 3000));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Keep/Secret']",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let ravi = server.person(&owner, "Ravi", "family", &["Owner"]);
    let neha = server.person(&owner, "Neha", "viewer", &["Owner"]);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let id = |p: &str| {
        tidydrive::db::dir_at(&conn, root, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    let keep = id("Owner/Keep");
    let r = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": keep, "main": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let child = |who: &str, name: &str| -> Value {
        let tree = server
            .get(&format!("/api/tree/{}", id("Owner")), who)
            .json();
        tree["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .cloned()
            .unwrap_or_else(|| panic!("no {name} in {tree}"))
    };
    let mains = |who: &str| -> Vec<i64> {
        server
            .get("/api/copy/mains", who)
            .json()
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_i64().unwrap())
            .collect()
    };
    // The owner: offered, and listed.
    assert_eq!(child(&owner, "Album")["roll"]["chiefMainDir"], keep);
    assert_eq!(mains(&owner), vec![keep]);
    // The tree lists no hidden folder for anyone (the whole-Archive views go by the roll-up's
    // hidden marks): the arrow follows the children, so none for the owner either.
    assert_eq!(child(&owner, "Keep")["more"], false);
    for (who, cookie) in [("family", &ravi), ("a viewer of some", &neha)] {
        // Keep holds a hidden folder: not offered, and not listed: one answer.
        assert_eq!(
            child(cookie, "Album")["roll"]["chiefMainDir"],
            Value::Null,
            "{who}"
        );
        assert!(mains(cookie).is_empty(), "{who}");
        // Its only subfolder is hidden: no open arrow.
        assert_eq!(child(cookie, "Keep")["more"], false, "{who}");
    }
}
