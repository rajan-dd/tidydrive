//! The group 2 round for hidden folders (planning AZ, AY): the places a hidden folder was taken
//! to are found for its settings entry in any spelling (security MUST 3); what the owner moves
//! into a hidden folder leaves the whole-Archive views at once (security MUST 2); and a setting
//! of those places that cannot be read is an error, never "nothing taken" (code NIT 10, ruled a
//! MUST). Made-up names only (file 13).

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

fn act(server: &Server, owner: &str, body: Value) -> (u16, Value) {
    let plan = server.post("/api/files/plan", owner, &body.to_string());
    if plan.code != 200 {
        return (plan.code, plan.json());
    }
    let plan = plan.json();
    if !plan["problem"].as_str().unwrap_or_default().is_empty() {
        return (409, plan);
    }
    let ran = server.post(
        "/api/files/run",
        owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "shown": true}).to_string(),
    );
    (ran.code, ran.json())
}

/// MUST 3: the settings entry spelled with a slash at its end, or in other capitals, still
/// finds the place a rename took its folder to.
#[test]
fn a_hidden_entry_in_any_spelling_keeps_the_place_it_was_taken_to_hidden() {
    let place = Place::new();
    place.put("x.txt", b"x");
    let config = place.config("");
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    tidydrive::db::set_setting(
        &conn,
        "hidden_follow",
        r#"{"Owner/Private":["Owner/Secret"]}"#,
    )
    .unwrap();
    for spelled in [
        "Owner/Private",
        "Owner/Private/",
        "owner/private",
        "/OWNER/Private",
    ] {
        let now = tidydrive::db::hidden_now(&conn, &[spelled.to_string()]).unwrap();
        assert!(
            now.iter().any(|h| h == "Owner/Secret"),
            "{spelled}: {now:?}"
        );
    }
}

/// MUST 3: a rename followed with the entry spelled differently keeps one list under the entry
/// as the settings file spells it now, with the earlier place.
#[test]
fn a_rename_followed_with_another_spelling_keeps_the_earlier_place() {
    let place = Place::new();
    place.put("Owner/Secret/a.txt", b"a");
    let mut config = place.config("");
    config.root.hidden_prefixes = vec!["owner/private/".into()];
    let conn = place.scan(&config);
    tidydrive::db::set_setting(
        &conn,
        "hidden_follow",
        r#"{"Owner/Private":["Owner/Secret"]}"#,
    )
    .unwrap();
    tidydrive::safe::reindex::follow_path(&conn, &config, b"Owner/Secret", b"Owner/Hidden", true)
        .unwrap();
    let now = tidydrive::db::hidden_now(&conn, &config.root.hidden_prefixes).unwrap();
    assert!(now.iter().any(|h| h == "Owner/Hidden"), "{now:?}");
    assert!(!now.iter().any(|h| h == "Owner/Secret"), "{now:?}");
}

/// MUST 2: the owner moves a folder into a hidden one; a viewer of everything no longer gets
/// its path from the whole-Archive views at once, not only after the next scan.
#[test]
fn a_move_into_a_hidden_folder_leaves_the_whole_archive_views_at_once() {
    let place = Place::new();
    place.put("Work/k.jpg", &noise(1, 3000));
    place.put("Keep/k.jpg", &noise(1, 3000));
    place.put("Owner/Secret/s.txt", &noise(2, 3000));
    let (server, _config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Secret']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let tara = server.person(&owner, "Tara", "viewer", &[]);
    let home = server.get("/api/home", &tara);
    assert!(
        String::from_utf8_lossy(&home.body).contains("\"Work\""),
        "before the move: {}",
        String::from_utf8_lossy(&home.body)
    );
    let (code, r) = act(
        &server,
        &owner,
        json!({"action": "move", "things": [rel("Work")], "to": rel("Owner/Secret")}),
    );
    assert_eq!(code, 200, "{r}");
    assert!(place.root().join("Owner/Secret/Work/k.jpg").exists());
    for route in ["/api/home", "/api/findings"] {
        let got = server.get(route, &tara);
        let body = String::from_utf8_lossy(&got.body).into_owned();
        assert!(!body.contains("Secret"), "{route}: {body}");
    }
}

/// NIT 10, ruled a MUST: a setting of the places taken that cannot be read is an error: the
/// start keeps the hidden list stored last and says so, and a rename or a move is refused in
/// those words.
#[test]
fn an_unreadable_list_of_taken_places_keeps_the_hidden_folders_and_stops_renames() {
    let place = Place::new();
    place.put("Owner/Secret/s.txt", &noise(2, 3000));
    place.put("Work/a.txt", &noise(3, 3000));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Private']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    // As a rename left it, then the setting is damaged.
    conn.execute(
        "UPDATE roots SET hidden_prefixes='[\"Owner/Private\",\"Owner/Secret\"]'",
        [],
    )
    .unwrap();
    tidydrive::db::set_setting(&conn, "hidden_follow", "{not json").unwrap();
    let e = tidydrive::db::hidden_now(&conn, &config.root.hidden_prefixes).unwrap_err();
    assert_eq!(e.to_string(), tidydrive::db::HIDDEN_FOLLOW_UNREADABLE);
    let (kept, words) = tidydrive::db::hidden_or_kept(&conn, &config.root.hidden_prefixes).unwrap();
    assert!(kept.iter().any(|h| h == "Owner/Secret"), "{kept:?}");
    assert_eq!(words, Some(tidydrive::db::HIDDEN_FOLLOW_UNREADABLE));
    drop(conn);
    let (code, r) = act(
        &server,
        &owner,
        json!({"action": "rename", "things": [rel("Work/a.txt")], "name": hex_of(b"b.txt")}),
    );
    assert_eq!(code, 409, "{r}");
    assert!(r.to_string().contains("cannot be read"), "{r}");
    assert!(place.root().join("Work/a.txt").exists());
}

/// UI review of group 2, MUST 1, the server's part (planning BA): a Plan whose dialog says a
/// thing enters a hidden folder is refused at the press unless the page showed its lines; a
/// page that echoes the button without them changes nothing.
#[test]
fn a_plan_with_a_hidden_folder_line_is_refused_unless_its_lines_were_shown() {
    let place = Place::new();
    place.put("Renames/IMG_0001.png", &noise(5, 900));
    let (server, _config) = serve_root(
        &place,
        "hidden_prefixes=['Renames/Secret']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let plan = server.post(
        "/api/files/plan",
        &owner,
        &json!({"action": "rename", "things": [rel("Renames/IMG_0001.png")], "name": hex_of(b"Secret")})
            .to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    assert_eq!(plan["needsDialog"], true, "{plan}");
    let run = |shown: Option<bool>| {
        let mut body = json!({"id": plan["id"], "confirm": plan["button"]});
        if let Some(s) = shown {
            body["shown"] = json!(s);
        }
        server.post("/api/files/run", &owner, &body.to_string())
    };
    let r = run(None);
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    assert!(String::from_utf8_lossy(&r.body).contains("lines to read first"));
    assert!(
        !place.root().join("Renames/Secret").exists(),
        "nothing renamed"
    );
    let r = run(Some(true));
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert!(place.root().join("Renames/Secret").exists());
}

/// Security review of group 2, SHOULD 4 (planning AZ): a Safe Bin row put back keeps no old
/// name of a hidden folder once that folder moves on: its path and where it was put back to
/// follow, and the page says where only as the person may see it.
#[test]
fn a_put_back_row_names_no_old_place_of_a_hidden_folder() {
    let place = Place::new();
    place.put("Owner/Private/a.jpg", &noise(7, 900));
    place.put("Owner/Album/a.jpg", &noise(7, 900));
    let (server, _config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Private']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let ravi = server.person(&owner, "Ravi", "family", &["Owner"]);
    let tara = server.person(&owner, "Tara", "viewer", &[]);
    // The hidden folder is renamed, a file of it binned and put back, then it moves on.
    let (code, r) = act(
        &server,
        &owner,
        json!({"action": "rename", "things": [rel("Owner/Private")], "name": hex_of(b"Secret")}),
    );
    assert_eq!(code, 200, "{r}");
    let plan = server.post(
        "/api/cleanup/plan",
        &owner,
        &json!({"ask": {"kind": "things", "things": [rel("Owner/Secret/a.jpg")]}, "days": 30})
            .to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let ran = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    let bin = server.get("/api/safebin?only=in_bin", &owner).json();
    let batch = bin["items"][0]["batch"].clone();
    let back = server.post(
        "/api/safebin/put-back",
        &owner,
        &json!({"batch": batch}).to_string(),
    );
    assert_eq!(back.code, 200, "{}", String::from_utf8_lossy(&back.body));
    let (code, r) = act(
        &server,
        &owner,
        json!({"action": "move", "things": [rel("Owner/Secret")], "to": rel("")}),
    );
    assert_eq!(code, 200, "{r}");
    for (who, cookie) in [("family", &ravi), ("a viewer of everything", &tara)] {
        let body = String::from_utf8_lossy(&server.get("/api/safebin", cookie).body).into_owned();
        assert!(!body.contains("Owner/Secret"), "{who}: {body}");
    }
}

/// Security review of group 2, NIT 8 and NIT 9 (planning AZ): a folder's proof counts no Safe Bin
/// item from below a hidden folder for family (`sees_binned`), and a put-back by a hidden
/// folder's id answers as one that is not there.
#[test]
fn the_proof_and_put_back_by_folder_tell_nothing_of_a_hidden_folder() {
    let place = Place::new();
    place.put("Kids/Asha/Diary/d.jpg", &noise(31, 900));
    place.put("Kids/Asha/a.jpg", &noise(32, 900));
    place.put("Kids/Asha/b.jpg", &noise(33, 900));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Kids/Asha/Diary']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    // The owner moves the hidden file, then a file Asha may see, to the Safe Bin through the
    // app, each in a batch of its own. The visible one opens the folder's Safe Bin panel; the
    // hidden one must not be counted in it for Asha.
    let bin_one = |rel_path: &str| {
        let plan = server.post(
            "/api/cleanup/plan",
            &owner,
            &json!({"ask": {"kind": "things", "things": [rel(rel_path)]}, "days": 30}).to_string(),
        );
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        let plan = plan.json();
        let ran = server.post(
            "/api/cleanup/run",
            &owner,
            &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
        );
        assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
        assert!(!place.root().join(rel_path).exists(), "{rel_path}");
    };
    bin_one("Kids/Asha/Diary/d.jpg");
    let hidden_batch =
        server.get("/api/safebin?only=in_bin", &owner).json()["items"][0]["batch"].clone();
    bin_one("Kids/Asha/a.jpg");
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let id = |p: &str| tidydrive::db::dir_at(&conn, root, p.as_bytes()).unwrap();
    let mine = id("Kids/Asha").unwrap();
    let batches = |cookie: &str| {
        let proof = server
            .get(&format!("/api/tree/{mine}/proof"), cookie)
            .json();
        let rows = proof["bin"].as_array().cloned().unwrap_or_default();
        (
            rows.len(),
            rows.iter().any(|r| r["batch"] == hidden_batch),
            proof,
        )
    };
    let (n, hidden_shown, proof) = batches(&asha);
    assert_eq!(
        (n, hidden_shown),
        (1, false),
        "only the batch Asha may see: {proof}"
    );
    let (n, hidden_shown, proof) = batches(&owner);
    assert_eq!((n, hidden_shown), (2, true), "the owner sees both: {proof}");
    // Put back by a folder id: the hidden one and one that is not there, one answer.
    let ask = |dir: i64| {
        let r = server.post(
            "/api/safebin/put-back",
            &asha,
            &json!({"batch": hidden_batch, "dir": dir}).to_string(),
        );
        (r.code, String::from_utf8_lossy(&r.body).into_owned())
    };
    if let Some(diary) = id("Kids/Asha/Diary") {
        assert_eq!(ask(diary), ask(999_999), "a hidden id and a missing id");
    }
    assert!(
        !place.root().join("Kids/Asha/Diary/d.jpg").exists(),
        "nothing of the hidden folder put back by family"
    );
}
