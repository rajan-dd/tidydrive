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
const KEPT: &str = "cannot be used as a name here. Choose another name.";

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
    // True words about the person's own folder (code review of the hotfix, A; planning BF).
    assert!(
        body.contains("Only Sam can copy from that folder."),
        "{body}"
    );
    assert!(!body.contains("not in your folders"), "{body}");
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
            !body.contains("there already")
                && !body.replace(&format!("'{name}'"), "").contains("Private"),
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
    // The owner hides Kids/Ravi/c and keeps something there. From group 3 on (T3b), a whole
    // scan follows a merge once no merge is left, and a scan writes the settings file's hidden
    // folders into `roots` at its end: wait until that scan is over, so it cannot write over
    // the setting changed here (as the program's own settings change would come at rest).
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let running: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM runs WHERE state='running')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        if !running && !tidydrive::safe::reindex::scan_wanted(&conn).unwrap() {
            break;
        }
        assert!(
            std::time::Instant::now() < end,
            "the scan after the merge did not end within 30 s"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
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
    // The merge itself ended well and only its rename was skipped, for the rule's reason
    // (code review of the hotfix, NIT C); its card no longer heads with the new name (the
    // job-card note; planning BF).
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(j["renameSkipped"], true, "{j}");
    assert!(j["newName"].is_null(), "{j}");
    // UI review of round 2, MUST 2 (planning BH): the end words say the rename was skipped and
    // why, and the card is told the name it would have had.
    assert_eq!(j["renameSkippedTo"], "c", "{j}");
    let msg = j["message"].as_str().unwrap_or_default();
    assert!(
        msg.contains("could not be renamed to c") && msg.contains("cannot be used as a name here"),
        "{j}"
    );
    let history = String::from_utf8_lossy(&server.get("/api/history", &owner).body).into_owned();
    assert!(
        history.contains("cannot be used as a name here"),
        "{history}"
    );
    // Said once, at the end of the merged line (UI review of 848f94d, NIT; group 3 T7).
    assert_eq!(
        history.matches("could not be renamed to c").count(),
        1,
        "{history}"
    );
}

/// Security review of group 2, SHOULD 6 (planning AZ, ruling S(ii)): the owner's copy out of a
/// hidden folder into a Main folder says family will see the copies, and does not promise the
/// hidden folder can go to the Safe Bin in one step.
#[test]
fn the_owners_copy_out_of_a_hidden_folder_says_family_will_see_it() {
    let w = world();
    w.main("Owner/Album");
    let private = w.id("Owner/Private");
    let album = w.id("Owner/Album");
    let (code, body) = w.plan(&w.owner, "gather", private, album);
    assert_eq!(code, 200, "{body}");
    assert!(
        body.contains("Family and viewers will see the copies there"),
        "{body}"
    );
    assert!(
        !body.contains("can go to the Safe Bin in one step"),
        "{body}"
    );
    // A folder with nothing hidden keeps its promise.
    let (code, body) = w.plan(&w.owner, "gather", w.id("Kids/Ravi/a"), album);
    assert_eq!(code, 200, "{body}");
    assert!(
        body.contains("can go to the Safe Bin in one step"),
        "{body}"
    );
    assert!(!body.contains("Family and viewers will see"), "{body}");
    // UI review of round 2, MUST 1 (planning BH): the copy's end words and its History line
    // keep the Plan's promise, not the opposite.
    let (_, body) = w.plan(&w.owner, "gather", private, album);
    let plan: Value = serde_json::from_str(&body).unwrap();
    let r = w.server.post(
        "/api/copy/run",
        &w.owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let pid = plan["id"].as_i64().unwrap();
    let j = w
        .server
        .wait_for(&w.owner, &format!("/api/copy/jobs/{pid}"), |j| {
            matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
        });
    assert_eq!(j["state"], "done", "{j}");
    let msg = j["message"].as_str().unwrap_or_default();
    assert!(!msg.contains("can go to the Safe Bin in one step"), "{j}");
    assert!(
        msg.contains("Family and viewers will see the copies there"),
        "{j}"
    );
    let history =
        String::from_utf8_lossy(&w.server.get("/api/history", &w.owner).body).into_owned();
    assert!(
        !history.contains("can go to the Safe Bin in one step"),
        "{history}"
    );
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

/// Safety review of the hotfix, NIT 2 (planning BB, with AX 4): a job the program finds waiting
/// or running when it starts again is asked again, for the person as they are now. Ravi's merge
/// stopped in the middle; the owner took Kids/Ravi from him before the program came back; the
/// merge does not go on with his old folders, and nothing of his goes to the Safe Bin.
#[test]
fn a_job_resumed_after_a_restart_is_asked_again() {
    let place = Place::new();
    place.put("Kids/Ravi/a/x.txt", &noise(7, 3000));
    place.put("Kids/Ravi/b/y.txt", &noise(8, 3000));
    place.put("Kids/Other/o.txt", &noise(9, 3000));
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
        &json!({"kind": "merge", "dir": id("Kids/Ravi/a"), "other": id("Kids/Ravi/b"), "days": 30})
            .to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let plan = r.json();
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
    // The owner gives Ravi another folder instead, before the program starts again.
    conn.execute(
        "UPDATE people SET folders='[\"Kids/Other\"]' WHERE name='Ravi'",
        [],
    )
    .unwrap();
    drop(conn);
    let path = place.dir.path().join("data.toml");
    let server = launch(&path, port, &[]);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let owner = server.login();
    let pid = plan["id"].as_i64().unwrap();
    let j = server.wait_for(&owner, &format!("/api/copy/jobs/{pid}"), |j| {
        matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
    });
    // Planning BH: a refusal at a resume ends the job "stopped", with true words and a History
    // line, and leaves no part-file of its own (safety review of round 2, SHOULD 2).
    assert_eq!(j["state"], "stopped", "{j}");
    let msg = j["message"].as_str().unwrap_or_default();
    assert!(
        msg.contains("was stopped when TidyDrive took it up again")
            && msg.contains("Nothing went to the Safe Bin and nothing was renamed."),
        "{j}"
    );
    assert!(
        place.root().join("Kids/Ravi/b/y.txt").exists(),
        "nothing of b went to the Safe Bin: {j}"
    );
    assert!(j["batch"].is_null(), "{j}");
    let history = String::from_utf8_lossy(&server.get("/api/history", &owner).body).into_owned();
    assert!(
        history.contains("was stopped when TidyDrive took it up again"),
        "{history}"
    );
    assert!(no_part_files(&place), "a part-file was left");
}

/// No part-file of a copy job anywhere in the made-up Archive.
fn no_part_files(place: &Place) -> bool {
    fn walk(d: &std::path::Path) -> bool {
        std::fs::read_dir(d).unwrap().flatten().all(|e| {
            let n = e.file_name();
            let n = n.to_string_lossy();
            if n.starts_with(".tidydrive-part-copy-") {
                return false;
            }
            !e.file_type().unwrap().is_dir()
                || n.starts_with(".tidydrive-safebin")
                || walk(&e.path())
        })
    }
    walk(&place.root())
}

/// Safety review of round 2, MUST 1: a merge cut after its disk rename, or in the middle of its
/// Safe Bin move, is not asked again at the restart (it must finish what it began, and the
/// rename step asks its own rule): with the person's folders changed meanwhile, it still ends
/// "done", with its rename and its batch written down, so Undo merge works.
fn cut_merge_then_restart(point: &str, name: Option<&str>) -> (Value, Place) {
    cut_merge_then_restart_with(
        point,
        name,
        "UPDATE people SET folders='[\"Kids/Other\"]' WHERE name='Ravi'",
    )
}

/// The same, with `change` done to the database while the program is down.
fn cut_merge_then_restart_with(point: &str, name: Option<&str>, change: &str) -> (Value, Place) {
    cut_merge_then_restart_full(point, name, change, None, &[])
}

/// The same, with the settings file's text `edit` (from, to) changed too, and `env` for the
/// program that comes back.
fn cut_merge_then_restart_full(
    point: &str,
    name: Option<&str>,
    change: &str,
    edit: Option<(&str, &str)>,
    env: &[(&str, String)],
) -> (Value, Place) {
    let place = Place::new();
    place.put("Kids/Ravi/a/x.txt", &noise(17, 3000));
    place.put("Kids/Ravi/b/y.txt", &noise(18, 3000));
    place.put("Kids/Ravi/b/z.txt", &noise(20, 3000));
    place.put("Kids/Other/o.txt", &noise(19, 3000));
    let (mut server, config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Private']",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[(
            "TIDYDRIVE_FAILPOINT",
            if point.contains(':') {
                point.to_string()
            } else {
                format!("{point}:1")
            },
        )],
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
    let mut ask =
        json!({"kind": "merge", "dir": id("Kids/Ravi/a"), "other": id("Kids/Ravi/b"), "days": 30});
    if let Some(n) = name {
        ask["name"] = json!(n);
    }
    let r = server.post("/api/copy/plan", &ravi, &ask.to_string());
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let plan = r.json();
    let r = server.post(
        "/api/copy/run",
        &ravi,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while server.child.try_wait().unwrap().is_none() {
        assert!(
            std::time::Instant::now() < end,
            "the failpoint was not reached"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let port = server.port;
    drop(server);
    // For example, Kids/Ravi is taken from Ravi before the program comes back.
    conn.execute(change, []).unwrap();
    drop(conn);
    let path = place.dir.path().join("data.toml");
    if let Some((from, to)) = edit {
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(from), "{text}");
        std::fs::write(&path, text.replace(from, to)).unwrap();
    }
    let server = launch(&path, port, env);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let owner = server.login();
    let pid = plan["id"].as_i64().unwrap();
    let j = server.wait_for(&owner, &format!("/api/copy/jobs/{pid}"), |j| {
        matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
    });
    (j, place)
}

/// Safety review of round 2, NIT 3 (group 3 T7): a merge stopped before its rename step names
/// no new name on its card: the folder never got it.
#[test]
fn a_merge_stopped_before_its_rename_names_no_new_name() {
    let (j, place) = cut_merge_then_restart("copy_named", Some("c"));
    assert_eq!(j["state"], "stopped", "{j}");
    assert!(j["newName"].is_null(), "{j}");
    assert!(place.root().join("Kids/Ravi/a").exists(), "{j}");
}

/// Safety review of round 2, NIT 4 (group 3 T7): a merge of Ravi's that fails after its Safe
/// Bin move, whose folder is hidden now, does not promise Ravi an Undo he may not do: only Sam
/// can undo it.
#[test]
fn a_merge_failed_after_its_safe_bin_move_says_who_can_undo_it() {
    let (j, _place) = cut_merge_then_restart_full(
        "rename:2",
        None,
        "UPDATE people SET name=name WHERE 0",
        Some((
            "hidden_prefixes=['Owner/Private']",
            "hidden_prefixes=['Owner/Private', 'Kids/Ravi/a']",
        )),
        &[("TIDYDRIVE_FAILSTEP", "merge_tidy:1".into())],
    );
    assert_eq!(j["state"], "failed", "{j}");
    let words = j["message"].as_str().unwrap_or_default();
    assert!(words.contains("Sam can undo it"), "{j}");
    assert!(!words.contains("Undo merge or Put back still work"), "{j}");
}

/// The same failure for a merge whose folder is not hidden: Ravi may undo it himself.
#[test]
fn a_merge_failed_after_its_safe_bin_move_says_the_person_can_undo_it() {
    let (j, _place) = cut_merge_then_restart_full(
        "rename:2",
        None,
        "UPDATE people SET name=name WHERE 0",
        None,
        &[("TIDYDRIVE_FAILSTEP", "merge_tidy:1".into())],
    );
    assert_eq!(j["state"], "failed", "{j}");
    let words = j["message"].as_str().unwrap_or_default();
    assert!(words.contains("Undo merge or Put back still work"), "{j}");
}

/// Code review of 848f94d, N2; safety NIT (group 3 T7): an error at the resume ask that is not
/// a refusal (here the People list cannot be read) ends the job "failed" with its words, and
/// does not leave it "running", holding the queue.
#[test]
fn an_error_at_the_resume_ask_ends_the_job_failed() {
    let (j, _place) = cut_merge_then_restart_with(
        "copy_named",
        None,
        "ALTER TABLE people RENAME COLUMN folders TO folders_gone",
    );
    assert_eq!(j["state"], "failed", "{j}");
    assert!(
        j["message"]
            .as_str()
            .unwrap_or_default()
            .contains("stopped"),
        "{j}"
    );
}

/// Safety review of 848f94d, SHOULD (group 3 T7): past its Safe Bin move a merge finishes, but
/// its rename is a new write, asked for the person as they are now. Ravi lost Kids/Ravi while
/// the program was down: the merge ends done, the folder keeps its name, and the card and the
/// end words say the rename was skipped and why.
#[test]
fn a_merge_past_its_safe_bin_move_renames_only_if_the_person_may_still_change_the_folder() {
    let (j, place) = cut_merge_then_restart("rename:2", Some("c"));
    assert_eq!(j["state"], "done", "{j}");
    assert!(j["batch"].is_string(), "{j}");
    assert_eq!(j["renameSkipped"], true, "{j}");
    assert!(j["renamed"].is_null(), "{j}");
    assert!(place.root().join("Kids/Ravi/a/x.txt").exists(), "{j}");
    assert!(!place.root().join("Kids/Ravi/c").exists(), "{j}");
    let words = j["message"].as_str().unwrap_or_default();
    assert!(
        words.contains("Only Sam can change that folder"),
        "the end words say why: {j}"
    );
}

/// The same when the person left the People list: the job finishes as the person who pressed
/// it, but gives no new name.
#[test]
fn a_merge_past_its_safe_bin_move_gives_no_new_name_once_the_person_is_gone() {
    let (j, place) = cut_merge_then_restart_with(
        "rename:2",
        Some("c"),
        "DELETE FROM people WHERE name='Ravi'",
    );
    assert_eq!(j["state"], "done", "{j}");
    assert!(j["batch"].is_string(), "{j}");
    assert_eq!(j["renameSkipped"], true, "{j}");
    assert!(!place.root().join("Kids/Ravi/c").exists(), "{j}");
    assert!(place.root().join("Kids/Ravi/a/y.txt").exists(), "{j}");
    let words = j["message"].as_str().unwrap_or_default();
    assert!(
        words.contains("Ravi is no longer on the People list"),
        "{j}"
    );
}

#[test]
fn a_merge_cut_after_its_rename_finishes_at_the_restart() {
    let (j, place) = cut_merge_then_restart("merge_renamed", Some("c"));
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(
        j["renamed"], "Kids/Ravi/c",
        "the rename is written down: {j}"
    );
    assert!(place.root().join("Kids/Ravi/c/x.txt").exists(), "{j}");
}

#[test]
fn a_merge_cut_in_its_safe_bin_move_finishes_at_the_restart() {
    // b holds two files: the cut comes at the second move into the Safe Bin.
    let (j, place) = cut_merge_then_restart("rename:2", None);
    assert_eq!(j["state"], "done", "{j}");
    assert!(
        j["batch"].is_string(),
        "its batch is written down, so Undo merge works: {j}"
    );
    assert!(place.root().join("Kids/Ravi/a/y.txt").exists(), "{j}");
    assert!(place.root().join("Kids/Ravi/a/z.txt").exists(), "{j}");
    assert!(
        !place.root().join("Kids/Ravi/b/y.txt").exists(),
        "the move made before the cut is written down: {j}"
    );
}

/// Planning BH: a copy job cut right after it named a copy, then refused when the program
/// comes back (the folders were taken from the person meanwhile), counts that copy first
/// (from the disk against the journal), ends "stopped" with true words and a History line, and
/// leaves no part-file.
#[test]
fn a_copy_cut_after_naming_counts_the_copy_and_ends_stopped_when_refused() {
    let place = Place::new();
    place.put("Kids/Ravi/Album/k.txt", &noise(30, 3000));
    place.put("Kids/Ravi/old/p.txt", &noise(31, 3000));
    place.put("Kids/Ravi/old/q.txt", &noise(32, 3000));
    place.put("Kids/Other/o.txt", &noise(33, 3000));
    let (mut server, config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Private']",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[("TIDYDRIVE_FAILPOINT", "copy_named:1".into())],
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
        "/api/main/set",
        &owner,
        &json!({"dir": id("Kids/Ravi/Album"), "main": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let r = server.post(
        "/api/copy/plan",
        &ravi,
        &json!({"kind": "gather", "dir": id("Kids/Ravi/old"), "other": id("Kids/Ravi/Album")})
            .to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let plan = r.json();
    let r = server.post(
        "/api/copy/run",
        &ravi,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while server.child.try_wait().unwrap().is_none() {
        assert!(
            std::time::Instant::now() < end,
            "the failpoint was not reached"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let port = server.port;
    drop(server);
    conn.execute(
        "UPDATE people SET folders='[\"Kids/Other\"]' WHERE name='Ravi'",
        [],
    )
    .unwrap();
    drop(conn);
    let path = place.dir.path().join("data.toml");
    let server = launch(&path, port, &[]);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let owner = server.login();
    let pid = plan["id"].as_i64().unwrap();
    let j = server.wait_for(&owner, &format!("/api/copy/jobs/{pid}"), |j| {
        matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
    });
    assert_eq!(j["state"], "stopped", "{j}");
    assert_eq!(j["doneFiles"], 1, "the named copy is counted: {j}");
    let msg = j["message"].as_str().unwrap_or_default();
    assert!(msg.contains("1 file had been copied into"), "{j}");
    assert!(msg.contains("Nothing was removed."), "{j}");
    let history = String::from_utf8_lossy(&server.get("/api/history", &owner).body).into_owned();
    assert!(history.contains("1 file had been copied into"), "{history}");
    assert!(no_part_files(&place), "a part-file was left");
}

/// UI review of round 2, SHOULD 4 (planning BH): the Folders screen offers "Copy into a Main
/// folder" only when the Plan would take it, by the same function as the server's check of the
/// folder copied from (`may_read`): never for a folder of Ravi's that holds a hidden one.
#[test]
fn the_copy_offer_asks_the_folder_copied_from_as_the_plan_does() {
    let place = Place::new();
    place.put("Owner/Keep/x.jpg", &noise(41, 3000));
    place.put("Owner/Album/x.jpg", &noise(41, 3000));
    place.put("Owner/Album/own.jpg", &noise(43, 3000));
    place.put("Owner/Album/Secret/s.txt", &noise(42, 3000));
    place.put("Owner/Trip/x.jpg", &noise(41, 3000));
    place.put("Owner/Trip/own.jpg", &noise(44, 3000));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Album/Secret']",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let ravi = server.person(&owner, "Ravi", "family", &["Owner"]);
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
    // A folder with nothing hidden in it: offered to Ravi, and his Plan takes it.
    assert_eq!(child(&ravi, "Trip")["roll"]["chiefMainDir"], keep);
    let r = server.post(
        "/api/copy/plan",
        &ravi,
        &json!({"kind": "gather", "dir": id("Owner/Trip"), "other": keep}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    // Album holds a hidden folder: his Plan refuses it, so it is not offered either.
    let r = server.post(
        "/api/copy/plan",
        &ravi,
        &json!({"kind": "gather", "dir": id("Owner/Album"), "other": keep}).to_string(),
    );
    assert_eq!(r.code, 403, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(
        child(&ravi, "Album")["roll"]["chiefMainDir"],
        Value::Null,
        "offered a copy the Plan refuses"
    );
    // The owner is offered it, and may copy it.
    assert_eq!(child(&owner, "Album")["roll"]["chiefMainDir"], keep);
}

/// Safety review of 848f94d, NIT (group 3 T7): a copy counted at a restart (named at its place
/// before the cut, not yet counted) keeps its "shares disk blocks" count when it was a clone.
#[test]
fn a_cloned_copy_counted_at_a_restart_still_counts_as_cloned() {
    let place = Place::new();
    place.put("Kids/Ravi/Album/k.txt", &noise(40, 3000));
    place.put("Kids/Ravi/old/p.txt", &noise(41, 3000));
    place.put("Kids/Ravi/old/q.txt", &noise(42, 2000));
    let (mut server, config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Private']",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[
            ("TIDYDRIVE_FAILPOINT", "copy_named:1".into()),
            ("TIDYDRIVE_FAILSTEP", "pretend_clone:1".into()),
        ],
    );
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let id = |p: &str| {
        tidydrive::db::dir_at(&conn, root, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    let r = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": id("Kids/Ravi/Album"), "main": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let r = server.post(
        "/api/copy/plan",
        &owner,
        &json!({"kind": "gather", "dir": id("Kids/Ravi/old"), "other": id("Kids/Ravi/Album")})
            .to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let plan = r.json();
    let r = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while server.child.try_wait().unwrap().is_none() {
        assert!(
            std::time::Instant::now() < end,
            "the failpoint was not reached"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let port = server.port;
    drop(server);
    drop(conn);
    let path = place.dir.path().join("data.toml");
    let server = launch(&path, port, &[]);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let owner = server.login();
    let pid = plan["id"].as_i64().unwrap();
    let j = server.wait_for(&owner, &format!("/api/copy/jobs/{pid}"), |j| {
        matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
    });
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(j["doneFiles"], 2, "{j}");
    let first = plan["items"][0]["size"].as_i64().unwrap_or(0);
    assert!(
        j["clonedBytes"].as_i64().unwrap_or(0) > 0,
        "the clone counted at the restart is still a clone: {j} (first item {first} bytes)"
    );
    assert!(
        j["message"]
            .as_str()
            .unwrap_or_default()
            .contains("shares disk blocks"),
        "{j}"
    );
}

/// Code review of the hotfix, NIT B (group 3 T7): the owner's merge whose new name is a hidden
/// folder's says, as a plain rename's Plan does, that family and viewers will no longer see it.
#[test]
fn the_owners_merge_into_a_hidden_name_says_family_will_no_longer_see_it() {
    let w = world();
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    conn.execute(
        "UPDATE roots SET hidden_prefixes='[\"Owner/Private\",\"Owner/Old/Secret\",\"Kids/Ravi/c\"]'",
        [],
    )
    .unwrap();
    let (a, b) = (w.id("Kids/Ravi/a"), w.id("Kids/Ravi/b"));
    let r = w.server.post(
        "/api/copy/plan",
        &w.owner,
        &json!({"kind": "merge", "dir": a, "other": b, "name": "c", "days": 30}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let plan = r.json();
    let lines = plan["lines"].to_string();
    assert!(
        lines.contains("Family and viewers will no longer see it there"),
        "{plan}"
    );
    // Without a new name, or with a name that is not hidden, no such line.
    let r = w.server.post(
        "/api/copy/plan",
        &w.owner,
        &json!({"kind": "merge", "dir": a, "other": b, "name": "d", "days": 30}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert!(!r.json()["lines"].to_string().contains("no longer see it"));
}
