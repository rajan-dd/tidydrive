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

/// Code review 2 of deploy 2, S-B: a pass of a few folders that finds another list of hidden places
/// than the one kept marks every finding by it before it keeps it, not only those it works on.
#[test]
fn a_small_pass_that_finds_another_hidden_list_marks_every_finding() {
    let place = Place::new();
    place.put("Owner/Secret/s.txt", &noise(2, 3000));
    place.put("Owner/Secret/again.txt", &noise(2, 3000));
    place.put("Work/k.jpg", &noise(1, 3000));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Secret']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let n = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    let hidden = "SELECT count(*) FROM groups WHERE kind='file' AND hidden=1";
    assert_eq!(n(hidden), 1);
    // As if the list had not been known when it was kept.
    conn.execute_batch("UPDATE groups SET hidden=0; UPDATE roots SET hidden_prefixes='[]';")
        .unwrap();
    place.put("Work/new.jpg", &noise(3, 3000));
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let work = tidydrive::db::dir_at(&conn, root, b"Work")
        .unwrap()
        .unwrap();
    let r = server.post(&format!("/api/tree/{work}/check"), &owner, "{}");
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while n("SELECT count(*) FROM roots WHERE hidden_prefixes='[]'") > 0 {
        assert!(std::time::Instant::now() < end, "the pass");
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    assert_eq!(n(hidden), 1, "the list is kept, but its finding shows");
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
/// (Backlog 18, deploy 2: a delete takes its rows out of the index at once; here that step fails,
/// as after a very big delete, so the rows stay until the pass and say where their files are.)
#[test]
fn the_proof_and_put_back_by_folder_tell_nothing_of_a_hidden_folder() {
    // The rows stay until the pass, as after a very big delete; and as after any other one,
    // whose rows go with it.
    for normal in [false, true] {
        tells_nothing(normal);
    }
}

fn tells_nothing(normal: bool) {
    let place = Place::new();
    place.put("Kids/Asha/Diary/d.jpg", &noise(31, 900));
    place.put("Kids/Asha/a.jpg", &noise(32, 900));
    place.put("Kids/Asha/b.jpg", &noise(33, 900));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Kids/Asha/Diary']",
        &safety_extra(""),
        &[(
            "TIDYDRIVE_FAILSTEP",
            if normal { "none:1" } else { "bin_rows:1+" }.into(),
        )],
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
        (if normal { 0 } else { 1 }, false),
        "only the batch Asha may see: {proof}"
    );
    let (n, hidden_shown, proof) = batches(&owner);
    let both = if normal { (0, false) } else { (2, true) };
    assert_eq!((n, hidden_shown), both, "the owner sees both: {proof}");
    // The Safe Bin page has the one she may see, in both cases, and nothing of the hidden one.
    let bin = server.get("/api/safebin?only=in_bin", &asha);
    assert_eq!(bin.json()["items"].as_array().unwrap().len(), 1);
    assert!(!String::from_utf8_lossy(&bin.body).contains("Diary"));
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

/// Each way the owner can take a hidden folder to a new place, with an index that refuses the
/// edit that follows: what it is, the folders there, and where the hidden folder is after it.
fn taken_places() -> Vec<(Value, &'static str)> {
    vec![
        (
            json!({"action": "rename", "things": [rel("Work/Private")], "name": hex_of(b"Foo")}),
            "Work/Foo",
        ),
        (
            json!({"action": "rename", "things": [rel("Work")], "name": hex_of(b"Job")}),
            "Job/Private",
        ),
        (
            json!({"action": "move", "things": [rel("Work/Private")], "to": rel("Fun")}),
            "Fun/Private",
        ),
    ]
}

/// Security review of the safety update, round 4: a hidden folder is renamed or moved and the
/// index edit that follows fails. The next whole scan lists it under its new name, so it must be
/// hidden there too.
#[test]
fn a_hidden_folder_stays_hidden_when_the_index_could_not_follow_its_new_place() {
    for (body, new) in taken_places() {
        let place = Place::new();
        place.put("Work/Private/s.txt", &noise(1, 3000));
        place.put("Work/open.txt", &noise(2, 3000));
        place.put("Fun/f.txt", &noise(3, 3000));
        let (server, config) = serve_root(
            &place,
            "hidden_prefixes=['Work/Private']",
            &safety_extra(""),
            &[],
        );
        let owner = server.login();
        server.scan(&owner);
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER no_edit BEFORE UPDATE OF name,parent_id ON dirs
             BEGIN SELECT RAISE(ABORT, 'a test made the index edit fail'); END;",
        )
        .unwrap();
        let (code, r) = act(&server, &owner, body);
        assert_ne!(code, 200, "the index edit failed: {r}");
        assert!(place.root().join(new).join("s.txt").exists(), "{r}");
        conn.execute_batch("DROP TRIGGER no_edit").unwrap();
        server.scan_when_free(&owner);
        let now = tidydrive::db::hidden_now(&conn, &config.root.hidden_prefixes).unwrap();
        assert!(now.iter().any(|h| h == new), "{new}: {now:?}");
        // The index has it, and a viewer of everything finds nothing of it.
        let there: i64 = conn
            .query_row(
                "SELECT count(*) FROM files WHERE name=CAST('s.txt' AS BLOB) AND status='ok'
                    AND generation=(SELECT max(generation) FROM runs)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(there, 1, "{new}");
        let tara = server.person(&owner, "Tara", "viewer", &[]);
        let find = |who: &str| {
            let got = server.get("/api/search?q=s.txt", who);
            String::from_utf8_lossy(&got.body).into_owned()
        };
        assert!(!find(&tara).contains("s.txt"), "{new}: {}", find(&tara));
    }
}

/// The same while the pass that repairs the index is at work: it lists the new place long before
/// it writes the findings, and a viewer sees nothing of it at any moment.
#[test]
fn a_hidden_folder_stays_hidden_while_a_pass_lists_its_new_place() {
    for (body, new) in taken_places() {
        let place = Place::new();
        place.put("Work/Private/s.txt", &noise(1, 3000));
        place.put("Work/open.txt", &noise(2, 3000));
        place.put("Fun/f.txt", &noise(3, 3000));
        let (server, config) = serve_root(
            &place,
            "hidden_prefixes=['Work/Private']",
            &safety_extra(""),
            &[("TIDYDRIVE_SLOW", "pass_findings:4000".into())],
        );
        let owner = server.login();
        server.scan(&owner);
        let tara = server.person(&owner, "Tara", "viewer", &[]);
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER no_edit BEFORE UPDATE OF name,parent_id ON dirs
             BEGIN SELECT RAISE(ABORT, 'a test made the index edit fail'); END;",
        )
        .unwrap();
        let (code, r) = act(&server, &owner, body);
        assert_ne!(code, 200, "the index edit failed: {r}");
        conn.execute_batch("DROP TRIGGER no_edit").unwrap();
        // Until the pass has ended, and at least one look after it listed the new place.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(90);
        let mut listed = 0;
        loop {
            let ended = tidydrive::db::setting(&conn, "pass_ended")
                .unwrap()
                .is_some();
            let in_index: i64 = conn
                .query_row(
                    "SELECT count(*) FROM files WHERE name=CAST('s.txt' AS BLOB) AND status='added'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            listed += in_index;
            let got = server.get("/api/search?q=s.txt", &tara);
            assert_eq!(got.code, 200);
            assert!(
                !String::from_utf8_lossy(&got.body).contains("s.txt"),
                "{new} shows during the pass"
            );
            if ended {
                break;
            }
            assert!(std::time::Instant::now() < end, "{new}: no pass ended");
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(listed > 0, "{new}: the test never saw the row in the index");
    }
}

/// Two disk errors in a row: the rename or move of a hidden folder was done, the disk did not
/// confirm it, and then does not answer where the folder is. It is said as not done, but the
/// new place stays hidden: a pass and a whole scan list the folder there (security review of
/// the no-rescan work, round 3; ruling CT).
#[test]
fn a_hidden_folder_stays_hidden_when_the_disk_does_not_say_where_it_is() {
    let mut ways = taken_places();
    ways.push((
        json!({"action": "rename_many", "things": [rel("Work/Private"), rel("Work/open.txt")],
               "names": [hex_of(b"Foo"), hex_of(b"opened.txt")]}),
        "Work/Foo",
    ));
    // So many things that a job moves them.
    let mut many: Vec<Value> = (0..201).map(|i| rel(&format!("Work/{i:03}.txt"))).collect();
    many.push(rel("Work/Private"));
    ways.push((
        json!({"action": "move", "things": many, "to": rel("Fun")}),
        "Fun/Private",
    ));
    for (body, new) in ways {
        let action = format!("{} to {new}", body["action"]);
        let place = Place::new();
        place.put("Work/Private/s.txt", &noise(1, 3000));
        place.put("Work/open.txt", &noise(2, 3000));
        place.put("Fun/f.txt", &noise(3, 3000));
        for i in 0..201u64 {
            place.put(&format!("Work/{i:03}.txt"), &noise(10 + i, 150));
        }
        let steps = ["files_rename", "files_rename_many", "files_move"];
        let fail = steps.map(|s| format!("{s}_sync:1+")).join(",") + ",look_after:1+";
        let (server, config) = serve_root(
            &place,
            "hidden_prefixes=['Work/Private']",
            &safety_extra(""),
            &[("TIDYDRIVE_FAILSTEP", fail)],
        );
        let owner = server.login();
        server.scan(&owner);
        let tara = server.person(&owner, "Tara", "viewer", &[]);
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        let (_, r) = act(&server, &owner, body);
        if let Some(id) = r["job"].as_i64() {
            server.wait_for(&owner, &format!("/api/files/jobs/{id}"), |j| {
                matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
            });
        }
        assert!(
            place.root().join(new).join("s.txt").exists(),
            "{action}: {r}"
        );
        // The pass, and then a whole scan, have the folder at its new place in the index.
        let there = || -> i64 {
            conn.query_row(
                "SELECT count(*) FROM files f JOIN dirs d ON d.id=f.dir_id JOIN dirs up ON up.id=d.parent_id
                  WHERE f.name=CAST('s.txt' AS BLOB)
                    AND CASE WHEN up.name=CAST('' AS BLOB) THEN '' ELSE CAST(up.name AS TEXT)||'/' END
                        ||CAST(d.name AS TEXT)=?1",
                [new],
                |r| r.get(0),
            )
            .unwrap()
        };
        let end = std::time::Instant::now() + std::time::Duration::from_secs(90);
        while there() == 0 {
            assert!(std::time::Instant::now() < end, "{action}: no pass came");
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        for after in ["the pass", "a whole scan"] {
            let got = server.get("/api/search?q=s.txt", &tara);
            assert_eq!(got.code, 200);
            assert!(
                !String::from_utf8_lossy(&got.body).contains("s.txt"),
                "{action}: shown after {after}"
            );
            server.scan_when_free(&owner);
        }
        assert_eq!(there(), 1, "{action}");
        let now = tidydrive::db::hidden_now(&conn, &config.root.hidden_prefixes).unwrap();
        assert!(now.iter().any(|h| h == new), "{action}: {now:?}");
    }
}

/// A power cut at any moment of a rename or move of a hidden folder leaves it hidden wherever it
/// is then (ruling CT). The disk keeps the folder's new name, the journal and the History; of
/// the index it keeps what was synced last, and nothing after it: that is put in its place here
/// before the next start.
#[test]
fn a_power_cut_in_a_rename_or_move_never_shows_a_hidden_folder() {
    for (body, new) in taken_places() {
        let step = match body["action"].as_str() {
            Some("move") => "files_move",
            _ => "files_rename",
        };
        for (cut, moved) in [
            ("its new place is written", false),
            ("the rename", true),
            ("the answer", true),
        ] {
            let what = format!("{} to {new}, cut after {cut}", body["action"]);
            let place = Place::new();
            place.put("Work/Private/s.txt", &noise(1, 3000));
            place.put("Work/open.txt", &noise(2, 3000));
            place.put("Fun/f.txt", &noise(3, 3000));
            let port = free_port();
            let top = "hidden_prefixes=['Work/Private']";
            let (path, _) = config_file(&place, "data", port, "", &safety_extra(""));
            let text = std::fs::read_to_string(&path).unwrap();
            std::fs::write(&path, text.replace("[root]\n", &format!("[root]\n{top}\n"))).unwrap();
            let config = tidydrive::config::Config::load(&path).unwrap();
            let kept = place.dir.path().join("on-the-disk");
            std::fs::create_dir(&kept).unwrap();
            let point = match cut {
                "its new place is written" => format!("{step}:1"),
                "the rename" => format!("{step}_done:1"),
                _ => "none:1".into(),
            };
            let env = [
                ("TIDYDRIVE_POWER_COPY", kept.to_str().unwrap().to_string()),
                ("TIDYDRIVE_FAILPOINT", point),
            ];
            let up = |env: &[(&str, String)]| {
                let server = launch(&path, port, env);
                let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
                while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
                    assert!(std::time::Instant::now() < end, "{what}: no start");
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                server
            };
            let server = up(&env);
            let owner = server.login();
            server.scan(&owner);
            let tara = server.person(&owner, "Tara", "viewer", &[]);
            let answered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                act(&server, &owner, body.clone()).0
            }));
            assert_eq!(answered.is_ok(), cut == "the answer", "{what}");
            drop(server);
            assert_eq!(place.root().join(new).exists(), moved, "{what}");
            // The power is back: the index is what was on the disk.
            let db = config.db_path();
            let _ = std::fs::remove_file(format!("{}-shm", db.display()));
            for end in ["", "-wal"] {
                std::fs::copy(
                    kept.join(format!("index{end}")),
                    format!("{}{end}", db.display()),
                )
                .unwrap();
            }
            let server = up(&[]);
            let owner = server.login();
            let find = |who: &str| {
                let got = server.get("/api/search?q=s.txt", who);
                assert_eq!(got.code, 200, "{what}");
                String::from_utf8_lossy(&got.body).contains("s.txt")
            };
            assert!(!find(&tara), "{what}: shown at the start");
            // The pass, or the whole scan that comes by itself, and one more whole scan.
            let end = std::time::Instant::now() + std::time::Duration::from_secs(90);
            let conn = tidydrive::db::open(&db).unwrap();
            while tidydrive::safe::reindex::scan_wanted(&conn).unwrap() {
                assert!(!find(&tara), "{what}: shown while the index is put right");
                assert!(std::time::Instant::now() < end, "{what}: not put right");
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            assert!(!find(&tara), "{what}: shown after the pass");
            server.scan_when_free(&owner);
            assert!(!find(&tara), "{what}: shown after a whole scan");
            let there: i64 = conn
                .query_row(
                    "SELECT count(*) FROM files WHERE name=CAST('s.txt' AS BLOB) AND status='ok'
                        AND generation=(SELECT max(generation) FROM runs WHERE state='done')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(there, 1, "{what}: it is in the index");
            let now = tidydrive::db::hidden_now(&conn, &config.root.hidden_prefixes).unwrap();
            let at = if moved { new } else { "Work/Private" };
            assert!(now.iter().any(|h| h == at), "{what}: {now:?}");
        }
    }
}

/// Ruling CT: an action at a hidden folder that the index did not follow asks for a whole scan
/// soon, which comes by itself; at any other folder the night is soon enough.
#[test]
fn an_action_at_a_hidden_folder_the_index_did_not_follow_asks_for_a_whole_scan_soon() {
    let mut ways: Vec<(Value, bool)> = taken_places().into_iter().map(|(b, _)| (b, true)).collect();
    ways.push((
        json!({"action": "rename", "things": [rel("Fun")], "name": hex_of(b"Play")}),
        false,
    ));
    for (body, hidden) in ways {
        let place = Place::new();
        place.put("Work/Private/s.txt", &noise(1, 3000));
        place.put("Fun/f.txt", &noise(3, 3000));
        let (server, config) = serve_root(
            &place,
            "hidden_prefixes=['Work/Private']",
            &safety_extra(""),
            &[("TIDYDRIVE_FAILSTEP", "index_follow:1".into())],
        );
        let owner = server.login();
        server.scan(&owner);
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        // The reason goes when the scan has ended: kept here to be read.
        conn.execute_batch(
            "CREATE TABLE seen_owed(soon INTEGER);
             CREATE TRIGGER keep_owed AFTER INSERT ON whole_owed
             BEGIN INSERT INTO seen_owed VALUES(new.soon); END;",
        )
        .unwrap();
        let what = body.to_string();
        act(&server, &owner, body);
        let soon: i64 = conn
            .query_row("SELECT coalesce(max(soon),-1) FROM seen_owed", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(soon, i64::from(hidden), "{what}");
        if hidden {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(90);
            let scans = || -> i64 {
                conn.query_row(
                    "SELECT count(*) FROM runs WHERE state='done' AND scope IS NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
            };
            while scans() < 2 {
                assert!(std::time::Instant::now() < end, "{what}: no whole scan");
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }
}

/// When the new place cannot be written down as hidden, nothing is renamed or moved; and a
/// rename the disk refuses leaves no place hidden that no hidden folder went to.
#[test]
fn a_hidden_folder_is_not_renamed_when_its_new_place_cannot_be_written_down() {
    for (body, new) in taken_places() {
        let place = Place::new();
        place.put("Work/Private/s.txt", &noise(1, 3000));
        place.put("Fun/f.txt", &noise(3, 3000));
        let (server, config) = serve_root(
            &place,
            "hidden_prefixes=['Work/Private']",
            &safety_extra(""),
            &[("TIDYDRIVE_FAILSTEP", "hide_first:1".into())],
        );
        let owner = server.login();
        server.scan(&owner);
        let (code, r) = act(&server, &owner, body);
        assert_ne!(code, 200, "{r}");
        assert!(r.to_string().contains("could not write down"), "{new}: {r}");
        assert!(place.root().join("Work/Private/s.txt").exists());
        assert!(!place.root().join(new).exists());
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        let now = tidydrive::db::hidden_now(&conn, &config.root.hidden_prefixes).unwrap();
        assert_eq!(now, ["Work/Private"]);
    }
}

/// `hide_first` and `hide_undone` alone: the place comes and goes, an Undo to the folder's own
/// name adds nothing, and a place left behind is not written twice for one scan.
#[test]
fn a_place_written_first_is_taken_out_when_the_disk_step_did_not_happen() {
    let place = Place::new();
    place.put("Work/Private/s.txt", &noise(1, 3000));
    let mut config = place.config("");
    config.root.hidden_prefixes = vec!["Work/Private".into()];
    let conn = place.scan(&config);
    let now = || tidydrive::db::hidden_now(&conn, &config.root.hidden_prefixes).unwrap();
    use tidydrive::safe::reindex::{hide_first, hide_undone};
    let first = hide_first(&conn, &config, b"Work", b"Job").unwrap();
    assert_eq!(now(), ["Work/Private", "Job/Private"]);
    hide_undone(&conn, first, true);
    assert_eq!(now(), ["Work/Private"]);
    // Seen at its old name: the very folder, not another one of that name, nor a link to it.
    let root = tidydrive::safe::disk::Folder::open_path(&place.root()).unwrap();
    let is = root.stat(b"Work").map(|st| (st.dev, st.ino)).unwrap();
    assert!(root.holds(b"Work", is));
    std::fs::rename(place.root().join("Work"), place.root().join("Gone")).unwrap();
    assert!(!root.holds(b"Work", is), "nothing there");
    std::os::unix::fs::symlink("Gone", place.root().join("Work")).unwrap();
    assert!(!root.holds(b"Work", is), "a link to it");
    std::fs::remove_file(place.root().join("Work")).unwrap();
    std::fs::create_dir(place.root().join("Work")).unwrap();
    assert!(!root.holds(b"Work", is), "another folder");
    // Nothing of a hidden folder in it.
    hide_first(&conn, &config, b"Fun", b"Play").unwrap();
    assert_eq!(now(), ["Work/Private"]);
    hide_first(&conn, &config, b"Work", b"Job").unwrap();
    hide_first(&conn, &config, b"Job", b"Work").unwrap();
    assert_eq!(now(), ["Work/Private", "Job/Private"]);
    for _ in 0..3 {
        tidydrive::db::leave_hidden(&conn, "Old/Private").unwrap();
    }
    assert_eq!(tidydrive::db::hidden_left(&conn).unwrap(), ["Old/Private"]);
}

/// The other half of the two disk errors: the rename or move of a hidden folder was NOT done and
/// the disk did not say so, or the program was cut before it. The new place is hidden till the
/// folder is seen where it was; then it is let go, at the next start or whole scan, so a folder
/// made there later is not hidden for good (ruling CV 4). Where it was stays hidden.
#[test]
fn a_new_place_a_hidden_folder_never_went_to_is_let_go() {
    for (body, new) in taken_places() {
        for way in ["a whole scan", "a start", "a cut and a start"] {
            let what = format!("{} to {new}, {way}", body["action"]);
            let place = Place::new();
            place.put("Work/Private/s.txt", &noise(1, 3000));
            place.put("Work/open.txt", &noise(2, 3000));
            place.put("Fun/f.txt", &noise(3, 3000));
            let port = free_port();
            let top = "hidden_prefixes=['Work/Private']";
            let (path, _) = config_file(&place, "data", port, "", &safety_extra(""));
            let text = std::fs::read_to_string(&path).unwrap();
            std::fs::write(&path, text.replace("[root]\n", &format!("[root]\n{top}\n"))).unwrap();
            let config = tidydrive::config::Config::load(&path).unwrap();
            let up = |env: &[(&str, String)]| {
                let server = launch(&path, port, env);
                let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
                while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
                    assert!(std::time::Instant::now() < end, "{what}: no start");
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                server
            };
            let step = match body["action"].as_str() {
                Some("move") => "files_move",
                _ => "files_rename",
            };
            let cut = way == "a cut and a start";
            let env = if cut {
                ("TIDYDRIVE_FAILPOINT", format!("{step}:1"))
            } else {
                ("TIDYDRIVE_FAILSTEP", format!("{step}_not:1,look_after:1+"))
            };
            let mut server = up(&[env]);
            let mut owner = server.login();
            server.scan(&owner);
            let tara = server.person(&owner, "Tara", "viewer", &[]);
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                act(&server, &owner, body.clone()).0
            }));
            assert!(place.root().join("Work/Private/s.txt").exists(), "{what}");
            let conn = tidydrive::db::open(&config.db_path()).unwrap();
            let hidden = || tidydrive::db::hidden_now(&conn, &config.root.hidden_prefixes).unwrap();
            assert_eq!(hidden(), ["Work/Private", new], "{what}: hidden at first");
            if way != "a whole scan" {
                drop(server);
                server = up(&[]);
                owner = server.login();
            } else {
                server.scan_when_free(&owner);
            }
            assert_eq!(hidden(), ["Work/Private"], "{what}");
            // A folder of that name made later is as any other; the hidden one stays hidden.
            place.put(&format!("{new}/later.txt"), &noise(7, 3000));
            server.scan_when_free(&owner);
            let find = |name: &str| {
                let got = server.get(&format!("/api/search?q={name}"), &tara);
                assert_eq!(got.code, 200, "{what}");
                String::from_utf8_lossy(&got.body).contains(name)
            };
            assert!(find("later.txt"), "{what}");
            assert!(!find("s.txt"), "{what}");
        }
    }
}

/// The new place is let go only when nothing at all is there: when another hidden folder was
/// taken to it in the meantime, it stays hidden (ruling CV 4, the safe side).
#[test]
fn a_new_place_another_hidden_folder_went_to_stays_hidden() {
    let place = Place::new();
    place.put("Work/Private/s.txt", &noise(1, 3000));
    place.put("Fun/Foo/other.txt", &noise(2, 3000));
    place.put("Fun/f.txt", &noise(3, 3000));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Work/Private','Fun/Foo']",
        &safety_extra(""),
        &[(
            "TIDYDRIVE_FAILSTEP",
            "files_rename_not:1,look_after:1+".into(),
        )],
    );
    let owner = server.login();
    server.scan(&owner);
    let tara = server.person(&owner, "Tara", "viewer", &[]);
    act(
        &server,
        &owner,
        json!({"action": "rename", "things": [rel("Work/Private")], "name": hex_of(b"Foo")}),
    );
    let (_, r) = act(
        &server,
        &owner,
        json!({"action": "move", "things": [rel("Fun/Foo")], "to": rel("Work")}),
    );
    assert!(place.root().join("Work/Foo/other.txt").exists(), "{r}");
    for _ in 0..2 {
        server.scan_when_free(&owner);
        let got = server.get("/api/search?q=other.txt", &tara);
        assert!(!String::from_utf8_lossy(&got.body).contains("other.txt"));
    }
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let now = tidydrive::db::hidden_now(&conn, &config.root.hidden_prefixes).unwrap();
    assert!(now.contains(&"Work/Foo".to_string()), "{now:?}");
}
