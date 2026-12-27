//! The routes of the file actions of Stage 3a (04 E, 06 tests 7 to 10) against the owner and
//! viewers (family: `family_files.rs`), table-driven; the page's two calls (Plan, then run) and Undo
//! from History with `undo: {seq, can, why}`; and the pass 10 seconds after the last
//! instant change of the Archive. Made-up names only (file 13).

mod common;
#[path = "common/index.rs"]
mod index;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tidydrive::web_safe::{family_may_use, viewer_may_use};

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn runs(config: &tidydrive::config::Config) -> (i64, i64) {
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    conn.query_row("SELECT count(*), sum(state='done') FROM runs", [], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
    .unwrap()
}

#[test]
fn viewers_change_nothing_and_undo_is_offered_in_history() {
    let place = Place::new();
    place.put("Kids/Asha/a.jpg", &noise(1, 100));
    place.put("Keep/notes.txt", &noise(2, 100));
    let now_file = place.dir.path().join("now");
    let t0 = tidydrive::db::now();
    std::fs::write(&now_file, t0.to_string()).unwrap();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAKE_NOW_FILE", now_file.display().to_string())],
    );
    let owner = server.login();
    server.scan(&owner);
    server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let viewer_all = server.person(&owner, "Tara", "viewer", &[]);
    let viewer_some = server.person(&owner, "Neha", "viewer", &["Kids"]);

    // The lists: every route is family's too since T10, for their own folders (their tests:
    // `family_files.rs`), and none a viewer's (03 section 10).
    for route in tidydrive::web_ops::ROUTES {
        assert!(family_may_use(&route.replace("{id}", "1")), "{route}");
        for everything in [true, false] {
            assert!(!viewer_may_use(route, false, everything), "{route}");
            assert!(!viewer_may_use(route, true, everything), "{route}");
        }
    }
    let new_folder =
        json!({"action": "new_folder", "to": rel("Kids/Asha"), "name": hex_of(b"Album")})
            .to_string();
    for (who, cookie) in [
        ("viewer of everything", &viewer_all),
        ("viewer of some", &viewer_some),
    ] {
        for (route, body) in [
            ("/api/files/plan", new_folder.as_str()),
            ("/api/files/run", r#"{"id": 1}"#),
            ("/api/files/undo", r#"{"seq": 1}"#),
        ] {
            let got = server.post(route, cookie, body);
            assert_eq!(
                got.code,
                403,
                "{who} {route}: {}",
                String::from_utf8_lossy(&got.body)
            );
        }
    }
    assert!(!place.root().join("Kids/Asha/Album").exists());
    // A Plan of an action this version does not take is refused in words. (Before T5 the
    // case was "upload"; every action of the list is taken now, so an action word that is not
    // one is asked, and an upload with no files is refused in words too.)
    let other = server.post(
        "/api/files/plan",
        &owner,
        &json!({"action": "zip", "to": rel("Kids")}).to_string(),
    );
    assert_eq!(other.code, 400);
    assert!(
        other.json()["error"]
            .as_str()
            .is_some_and(|w| !w.is_empty())
    );
    let empty = server.post(
        "/api/files/plan",
        &owner,
        &json!({"action": "upload", "to": rel("Kids")}).to_string(),
    );
    assert_eq!(empty.code, 409, "{}", String::from_utf8_lossy(&empty.body));
    assert_eq!(empty.json()["error"], "Choose the files to upload.");

    // The owner: Plan, then run, as the page does. The Folders screen was open before.
    let before = runs(&config);
    assert_eq!(server.get("/api/tree/0", &owner).code, 200);
    let asha_dir: i64 = {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        let root: i64 = conn
            .query_row("SELECT id FROM roots", [], |r| r.get(0))
            .unwrap();
        tidydrive::db::dir_at(&conn, root, b"Kids/Asha")
            .unwrap()
            .unwrap()
    };
    assert_eq!(
        server.get(&format!("/api/tree/{asha_dir}"), &owner).code,
        200
    );
    let plan = server.post("/api/files/plan", &owner, &new_folder);
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    assert_eq!(plan["instant"], true);
    assert_eq!(plan["needsDialog"], false);
    let ran = server.post(
        "/api/files/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    let ran = ran.json();
    assert_eq!(ran["text"], "Made the folder 'Album'.");
    let seq = ran["seq"].as_i64().unwrap();
    assert!(place.root().join("Kids/Asha/Album").is_dir());
    // On the Folders screen at once: the tree of its folder has it, with no scan.
    let tree = server.get(&format!("/api/tree/{asha_dir}"), &owner).json();
    assert!(
        tree["children"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "Album"),
        "{tree}"
    );
    // The same Plan twice: refused.
    let again = server.post(
        "/api/files/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(again.code, 409);

    // History: the line offers Undo; the person who may not undo gets the reason.
    let lines = server.get("/api/history", &owner).json();
    let line = lines["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["seq"] == seq)
        .unwrap()
        .clone();
    assert_eq!(line["kind"], "made");
    assert_eq!(line["undo"], json!({"seq": seq, "can": true, "why": ""}));
    // An earlier kind of line has no Undo field.
    assert!(
        lines["lines"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["kind"] != "made")
            .all(|l| l.get("undo").is_none())
    );

    // The pass over the changed folders: not at once, but 10 seconds after the last instant
    // change, and it is no scan (backlog 18, ruling CO a).
    let owed = || {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        tidydrive::safe::reindex::scan_wanted(&conn).unwrap()
    };
    std::thread::sleep(Duration::from_millis(1500));
    assert!(owed(), "no pass before the ten seconds are over");
    std::fs::write(&now_file, (t0 + 11).to_string()).unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while owed() {
        assert!(Instant::now() < end, "the pass did not come");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(runs(&config), before, "no scan for an own action");
    // Undo, then the line says so.
    let undo = server.post("/api/files/undo", &owner, &json!({"seq": seq}).to_string());
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(!place.root().join("Kids/Asha/Album").exists());
    let lines = server.get("/api/history", &owner).json();
    let line = lines["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["seq"] == seq)
        .unwrap()
        .clone();
    assert_eq!(
        line["undo"],
        json!({"seq": seq, "can": false, "why": "This was undone already."})
    );
    let twice = server.post("/api/files/undo", &owner, &json!({"seq": seq}).to_string());
    assert_eq!(twice.code, 409);
}

/// 3a must-fix c: `/api/selection` counts nothing below a hidden prefix for anyone but the
/// owner, a viewer of everything included: not a ticked file there by its id, not a ticked
/// folder there, and a copy kept there does not make a ticked file "still has a copy kept"
/// (that would tell what the hidden folder holds). Family and viewers of some folders may not
/// use the route, but get a count and a size only (tests/selection_counts.rs); the owner's
/// counts are as before.
#[test]
fn the_selection_counts_nothing_below_a_hidden_prefix_for_a_non_owner() {
    let place = Place::new();
    place.put("Owner/Private/b.jpg", &noise(1, 100));
    place.put("Owner/Private/Album/0.jpg", &noise(2, 100));
    place.put("Owner/Private/a.jpg", &noise(3, 100));
    place.put("Kids/a.jpg", &noise(3, 100));
    place.put("Kids/Asha/x.jpg", &noise(4, 100));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Private']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let viewer_all = server.person(&owner, "Tara", "viewer", &[]);
    let viewer_some = server.person(&owner, "Neha", "viewer", &["Kids"]);
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let file = |dir: &str, name: &str| -> i64 {
        let root: i64 = conn
            .query_row("SELECT id FROM roots", [], |r| r.get(0))
            .unwrap();
        let d = tidydrive::db::dir_at(&conn, root, dir.as_bytes())
            .unwrap()
            .unwrap();
        conn.query_row(
            "SELECT id FROM files WHERE dir_id=?1 AND CAST(name AS TEXT)=?2",
            rusqlite::params![d, name],
            |r| r.get(0),
        )
        .unwrap()
    };
    let dir = |path: &str| -> i64 {
        let root: i64 = conn
            .query_row("SELECT id FROM roots", [], |r| r.get(0))
            .unwrap();
        tidydrive::db::dir_at(&conn, root, path.as_bytes())
            .unwrap()
            .unwrap()
    };
    let hidden =
        json!({"files": [file("Owner/Private", "b.jpg")], "dirs": [dir("Owner/Private/Album")]})
            .to_string();
    let kept = json!({"files": [file("Kids", "a.jpg")]}).to_string();
    let got = server.post("/api/selection", &viewer_all, &hidden);
    assert_eq!(got.code, 200, "{}", String::from_utf8_lossy(&got.body));
    let got = got.json();
    assert_eq!(
        (got["files"].as_i64(), got["folders"].as_i64()),
        (Some(0), Some(0)),
        "{got}"
    );
    // Its only other copy is below the hidden prefix: not a kept copy for the viewer.
    let got = server.post("/api/selection", &viewer_all, &kept).json();
    assert_eq!(got["files"], 1, "{got}");
    assert_eq!(got["without"], 1, "{got}");
    // The owner: the same answers as before this fix.
    let got = server.post("/api/selection", &owner, &kept).json();
    assert_eq!(got["without"], 0, "{got}");
    // Family and a viewer of some folders: no word of copies, protected files or what would
    // be freed.
    for cookie in [&family, &viewer_some] {
        let got = server.post("/api/selection", cookie, &kept);
        assert_eq!(got.code, 200);
        assert!(got.json().get("without").is_none() && got.json().get("frees").is_none());
    }
}

/// Safety MUST 2, design D1 (06-17): the program stops dead before the second rename of a move
/// (failpoint) and again inside an Undo. At the next start the journal becomes the History line
/// of what was done; what moved can be undone, and an Undo cut part-way can be finished.
#[test]
fn a_move_and_an_undo_cut_by_a_stop_of_the_program_are_in_history_after_the_start() {
    let place = Place::new();
    place.put("Old/a.jpg", &noise(1, 100));
    place.put("Old/0.jpg", &noise(2, 100));
    place.put("Keep/notes.txt", &noise(3, 100));
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILPOINT", "files_move:2".into())],
    );
    let path = place.dir.path().join("data.toml");
    let port = server.port;
    let owner = server.login();
    server.scan(&owner);
    let rel = |p: &str| json!({"place": "archive", "rel": hex_of(p.as_bytes())});
    let act = |server: &Server, cookie: &str, req: Value| {
        let plan = server.post("/api/files/plan", cookie, &req.to_string());
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        let plan = plan.json();
        server.post(
            "/api/files/run",
            cookie,
            &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
        )
    };
    let wait_dead = |server: &mut Server| {
        let end = Instant::now() + Duration::from_secs(20);
        while server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the failpoint was not reached");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let mut server = server;
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        act(
            &server,
            &owner,
            json!({"action": "move", "things": [rel("Old/a.jpg"), rel("Old/0.jpg")], "to": rel("Keep")}),
        )
    }));
    wait_dead(&mut server);
    assert!(place.root().join("Keep/a.jpg").exists() && place.root().join("Old/0.jpg").exists());
    // The next start. Its failpoint stops it at the fifth rename of this start: the Undo of
    // the cut move (1), a move of two (2, 3), the Undo of that move: one back (4), then (5).
    let relaunch = |env: &[(&str, String)]| {
        let server = launch(&path, port, env);
        let up = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < up);
            std::thread::sleep(Duration::from_millis(50));
        }
        server
    };
    server = relaunch(&[("TIDYDRIVE_FAILPOINT", "files_move:5".into())]);
    let owner = server.login();
    let line_of = |server: &Server, cookie: &str, kind: &str| -> Value {
        server.get("/api/history", cookie).json()["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["kind"] == kind)
            .unwrap_or_else(|| panic!("no {kind} line"))
            .clone()
    };
    let moved = line_of(&server, &owner, "moved_to");
    assert!(
        moved["text"]
            .as_str()
            .unwrap()
            .contains("then it stopped: the program stopped"),
        "{moved}"
    );
    assert_eq!(
        moved["detail"]["items"].as_array().unwrap().len(),
        1,
        "{moved}"
    );
    assert_eq!(moved["undo"]["can"], true, "{moved}");
    let undo = server.post(
        "/api/files/undo",
        &owner,
        &json!({"seq": moved["seq"]}).to_string(),
    );
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(place.root().join("Old/a.jpg").exists());
    let two = act(
        &server,
        &owner,
        json!({"action": "move", "things": [rel("Old/a.jpg"), rel("Old/0.jpg")], "to": rel("Keep")}),
    );
    assert_eq!(two.code, 200, "{}", String::from_utf8_lossy(&two.body));
    let seq = two.json()["seq"].as_i64().unwrap();
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        server.post("/api/files/undo", &owner, &json!({"seq": seq}).to_string())
    }));
    wait_dead(&mut server);
    // The third start: the cut Undo is in History, and the rest of the move can be undone.
    server = relaunch(&[]);
    let owner = server.login();
    let undone = line_of(&server, &owner, "undone");
    assert_eq!(undone["detail"]["of"], seq, "{undone}");
    assert_eq!(undone["detail"]["whole"], false, "{undone}");
    let undo = server.post("/api/files/undo", &owner, &json!({"seq": seq}).to_string());
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(place.root().join("Old/a.jpg").exists() && place.root().join("Old/0.jpg").exists());
    drop(config);
}

/// Security review 3a NIT 5: a body too big for a run or an Undo is said in its own words, not
/// as too many ticks (that is the Plan's).
#[test]
fn a_body_too_big_is_said_in_the_words_of_its_route() {
    let place = Place::new();
    place.put("Keep/notes.txt", &noise(3, 100));
    let (server, _config) = serve_env(&place, "data", "", &safety_extra(""), &[]);
    let owner = server.login();
    let big = format!("{{\"id\": 1, \"confirm\": \"{}\"}}", "a".repeat(300_000));
    for route in ["/api/files/run", "/api/files/undo"] {
        let got = server.post(route, &owner, &big);
        assert_eq!(got.code, 400, "{route}");
        assert!(
            String::from_utf8_lossy(&got.body).contains("This request is too big."),
            "{route}: {}",
            String::from_utf8_lossy(&got.body)
        );
    }
}

/// Design review 3a round 2, R2-1 (06-17): the program stops dead right after the rename on
/// the disk, before its `did` line and before the records follow (failpoint `files_did:1`). At
/// the next start the History line is written AND every record kept by path follows: the
/// protect and leave-alone marks, the Safe Bin keeper and item place (in the index and in the
/// manifest), and the index row keeps its id through the next scan. Undo then works.
#[test]
fn a_rename_cut_after_the_disk_step_is_followed_by_every_record_after_the_start() {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", b"aaaa");
    place.put("Photos/Trip 2019/Album/0.jpg", b"bbbbb");
    place.put("Old/a.jpg", b"aaaa");
    place.put("Old/0.jpg", b"bbbbb");
    place.put("Keep/notes.txt", &noise(3, 100));
    // In the Safe Bin before: an extra whose kept copy is in the folder renamed below, and a
    // thing that was in that folder.
    let planted = plant_binned(
        &place,
        &[b"Old/a.jpg", b"Photos/Trip 2019/Album/0.jpg"],
        &[Some(b"Photos/Trip 2019/a.jpg"), Some(b"Old/0.jpg")],
        30,
        T0,
    );
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILPOINT", "files_did:1".into())],
    );
    let path = place.dir.path().join("data.toml");
    let port = server.port;
    let owner = server.login();
    server.scan(&owner);
    let db = || tidydrive::db::open(&config.db_path()).unwrap();
    {
        let conn = db();
        conn.execute(
            "INSERT INTO leave_marks(mark_key,path,label,set_by,created) VALUES('l1',?1,'their own','owner',1)",
            [b"Photos/Trip 2019/Album".to_vec()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO protect_marks(mark_key,kind,path,set_by,created) VALUES('k1','copy',?1,'owner',1)",
            [b"Photos/Trip 2019/a.jpg".to_vec()],
        )
        .unwrap();
    }
    let ids_before = index::index_rows(&db());
    let folder_id = ids_before[&b"Photos/Trip 2019".to_vec()].id;
    let file_id = ids_before[&b"Photos/Trip 2019/a.jpg".to_vec()].id;
    let plan = server
        .post(
            "/api/files/plan",
            &owner,
            &json!({"action": "rename", "things": [rel("Photos/Trip 2019")], "name": hex_of(b"Trip 2020")})
                .to_string(),
        )
        .json();
    let mut server = server;
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        server.post(
            "/api/files/run",
            &owner,
            &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
        )
    }));
    let end = Instant::now() + Duration::from_secs(20);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(place.root().join("Photos/Trip 2020/a.jpg").is_file());
    assert!(!place.root().join("Photos/Trip 2019").exists());
    // The next start.
    let server = launch(&path, port, &[]);
    let up = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < up);
        std::thread::sleep(Duration::from_millis(50));
    }
    let owner = server.login();
    let one = |sql: &str| -> Vec<u8> { db().query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(
        one("SELECT path FROM leave_marks"),
        b"Photos/Trip 2020/Album"
    );
    assert_eq!(
        one("SELECT path FROM protect_marks"),
        b"Photos/Trip 2020/a.jpg"
    );
    assert_eq!(
        one("SELECT keeper FROM bin_items WHERE n=0"),
        b"Photos/Trip 2020/a.jpg"
    );
    let bin =
        tidydrive::safe::disk::Folder::open_path(&place.root().join(".tidydrive-safebin")).unwrap();
    let bd = tidydrive::safe::back::BatchDir::open(&bin, &planted.batch)
        .unwrap()
        .unwrap();
    assert_eq!(
        bd.batch.items[&0].item.keeper_bytes().unwrap(),
        b"Photos/Trip 2020/a.jpg"
    );
    assert_eq!(
        bd.batch.items[&1].item.path_bytes(),
        b"Photos/Trip 2020/Album/0.jpg"
    );
    // The History line, and the ids kept through a full scan.
    let lines = server.get("/api/history", &owner).json()["lines"].clone();
    let renamed = lines
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["kind"] == "renamed_to")
        .unwrap_or_else(|| panic!("no renamed_to line: {lines}"))
        .clone();
    assert_eq!(renamed["undo"]["can"], true, "{renamed}");
    let runs_before: i64 = db()
        .query_row("SELECT count(*) FROM runs", [], |r| r.get(0))
        .unwrap();
    let _ = server.post("/api/scan/start", &owner, "{}");
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let (n, open): (i64, i64) = db()
            .query_row(
                "SELECT count(*), coalesce(sum(state<>'done'),0) FROM runs",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        if n > runs_before && open == 0 {
            break;
        }
        assert!(Instant::now() < end, "the scan did not end");
        std::thread::sleep(Duration::from_millis(100));
    }
    let ids_after = index::index_rows(&db());
    assert_eq!(ids_after[&b"Photos/Trip 2020".to_vec()].id, folder_id);
    assert_eq!(ids_after[&b"Photos/Trip 2020/a.jpg".to_vec()].id, file_id);
    // Undo gives the old name back, and the records follow it back.
    let undo = server.post(
        "/api/files/undo",
        &owner,
        &json!({"seq": renamed["seq"]}).to_string(),
    );
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(place.root().join("Photos/Trip 2019/a.jpg").is_file());
    assert_eq!(
        one("SELECT path FROM protect_marks"),
        b"Photos/Trip 2019/a.jpg"
    );
}

/// Safety review 3a round 2, R2-4: a new folder whose making was cut by a stop of the program,
/// and a rename cut the same way, are said in true words at the next start (not "made part of
/// it: it was made").
#[test]
fn a_new_folder_and_a_rename_cut_by_a_stop_are_said_in_true_words() {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", b"aaaa");
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILPOINT", "files_did:1".into())],
    );
    let path = place.dir.path().join("data.toml");
    let port = server.port;
    let owner = server.login();
    server.scan(&owner);
    let mut server = server;
    let cut = |server: &mut Server, cookie: &str, req: Value| {
        let plan = server
            .post("/api/files/plan", cookie, &req.to_string())
            .json();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            server.post(
                "/api/files/run",
                cookie,
                &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
            )
        }));
        let end = Instant::now() + Duration::from_secs(20);
        while server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the failpoint was not reached");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let relaunch = |env: &[(&str, String)]| {
        let server = launch(&path, port, env);
        let up = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < up);
            std::thread::sleep(Duration::from_millis(50));
        }
        server
    };
    let text_of = |server: &Server, cookie: &str, kind: &str| -> String {
        server.get("/api/history", cookie).json()["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["kind"] == kind)
            .unwrap_or_else(|| panic!("no {kind} line"))["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    cut(
        &mut server,
        &owner,
        json!({"action": "new_folder", "to": rel("Photos"), "name": hex_of(b"Spare")}),
    );
    server = relaunch(&[("TIDYDRIVE_FAILPOINT", "files_did:1".into())]);
    let owner = server.login();
    assert_eq!(
        text_of(&server, &owner, "made"),
        "Sam made the folder 'Spare' in Photos; then it stopped: the program stopped. It can be undone."
    );
    cut(
        &mut server,
        &owner,
        json!({"action": "rename", "things": [rel("Photos/Trip 2019")], "name": hex_of(b"Old")}),
    );
    server = relaunch(&[]);
    let owner = server.login();
    assert_eq!(
        text_of(&server, &owner, "renamed_to"),
        "Sam renamed 'Trip 2019' to 'Old' in Photos; then it stopped: the program stopped. It can be undone."
    );
    drop(config);
}

/// Safety review 3a round 2, R2-2 (design R2-4): the look at a thing right after its rename
/// fails (the test build's TIDYDRIVE_FAILSTEP, as if it were taken away over the share in that
/// instant). The rename was done, so it is in History and can be undone, and the index follows.
#[test]
fn a_rename_whose_look_after_fails_is_still_written_down_and_can_be_undone() {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", b"aaaa");
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILSTEP", "files_stat:1".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let plan = server
        .post(
            "/api/files/plan",
            &owner,
            &json!({"action": "rename", "things": [rel("Photos/Trip 2019")], "name": hex_of(b"Old")})
                .to_string(),
        )
        .json();
    let ran = server.post(
        "/api/files/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    assert!(place.root().join("Photos/Old/a.jpg").is_file());
    let lines = server.get("/api/history", &owner).json()["lines"].clone();
    let line = lines
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["kind"] == "renamed_to")
        .unwrap_or_else(|| panic!("the rename is not in History: {lines}"))
        .clone();
    assert_eq!(
        line["detail"]["items"].as_array().unwrap().len(),
        1,
        "{line}"
    );
    assert_eq!(line["undo"]["can"], true, "{line}");
    let rows = index::index_rows(&tidydrive::db::open(&config.db_path()).unwrap());
    assert!(rows.contains_key(b"Photos/Old/a.jpg".as_slice()));
    let undo = server.post(
        "/api/files/undo",
        &owner,
        &json!({"seq": line["seq"]}).to_string(),
    );
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(place.root().join("Photos/Trip 2019/a.jpg").is_file());
}

/// Planning ruling (3a hand-in, question 3): no answer names a path its reader may not see.
/// History lines of the new kinds (made, renamed_to, moved_to, undone, and the Safe Bin line of
/// an Undo of something made) name paths in their text and in `detail.items`. The owner acts
/// below a hidden prefix, takes a thing out of it, and acts in a folder outside everyone's own;
/// family, a viewer of some folders and a viewer of everything get none of those lines, in
/// text or in detail (`history_page` keeps only a non-owner's own lines).
#[test]
fn history_lines_of_file_actions_name_no_path_a_non_owner_may_not_see() {
    let place = Place::new();
    place.put("Owner/Private/a.jpg", &noise(1, 100));
    place.put("Keep/notes.txt", &noise(2, 100));
    place.put("Kids/Asha/x.jpg", &noise(3, 100));
    place.put("Work/0.jpg", &noise(4, 100));
    let (server, _config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Private']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let viewer_some = server.person(&owner, "Neha", "viewer", &["Kids"]);
    let viewer_all = server.person(&owner, "Tara", "viewer", &[]);
    let act = |body: Value| -> i64 {
        let plan = server.post("/api/files/plan", &owner, &body.to_string());
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        let plan = plan.json();
        // As the dialog does: its lines were shown before the press (planning BA, UI MUST 1:
        // a Plan with a hidden-folder line is refused without that).
        let ran = server.post(
            "/api/files/run",
            &owner,
            &json!({"id": plan["id"], "confirm": plan["button"], "shown": true}).to_string(),
        );
        assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
        ran.json()["seq"].as_i64().unwrap()
    };
    let undo = |seq: i64| {
        let got = server.post("/api/files/undo", &owner, &json!({"seq": seq}).to_string());
        assert_eq!(got.code, 200, "{}", String::from_utf8_lossy(&got.body));
    };
    // (b) Below the hidden prefix: made, its Undo (the Safe Bin line), a rename and its Undo,
    // then a thing taken out of it.
    let made = act(
        json!({"action": "new_folder", "to": rel("Owner/Private"), "name": hex_of(b"Trip 2019")}),
    );
    undo(made);
    let renamed = act(
        json!({"action": "rename", "things": [rel("Owner/Private/a.jpg")], "name": hex_of(b"n.jpg")}),
    );
    undo(renamed);
    act(json!({"action": "move", "things": [rel("Owner/Private/a.jpg")], "to": rel("Keep")}));
    // (a) Outside the folders of family and of the viewer of some folders.
    act(json!({"action": "new_folder", "to": rel("Work"), "name": hex_of(b"Spare")}));

    // The owner has every kind, so the check below is about lines that exist.
    let all = server.get("/api/history", &owner).json();
    let kinds: Vec<String> = all["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["kind"].as_str().unwrap().to_string())
        .collect();
    for kind in ["made", "renamed_to", "undone", "moved_to", "moved"] {
        assert!(kinds.iter().any(|k| k == kind), "no {kind} line: {kinds:?}");
    }
    let undo_bin = all["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["kind"] == "moved" && l["detail"]["undo"] == true)
        .unwrap_or_else(|| panic!("no Safe Bin line of the Undo: {all}"));
    assert!(undo_bin.to_string().contains("Trip 2019"), "{undo_bin}");

    // Words and paths none of the three may read, as text and as the hex of detail.items.
    let secret: Vec<String> = [
        "Private",
        "Trip 2019",
        "n.jpg",
        "Spare",
        "Owner/Private/a.jpg",
    ]
    .iter()
    .flat_map(|s| [s.to_string(), hex_of(s.as_bytes())])
    .chain([hex_of(b"Owner/Private"), hex_of(b"Work/Spare")])
    .collect();
    for (name, cookie) in [
        ("Asha", &family),
        ("Neha", &viewer_some),
        ("Tara", &viewer_all),
    ] {
        let got = server.get("/api/history", cookie);
        assert_eq!(got.code, 200, "{name}");
        let body = String::from_utf8_lossy(&got.body).to_string();
        let json: Value = serde_json::from_str(&body).unwrap();
        for l in json["lines"].as_array().unwrap() {
            assert_eq!(l["who"], name, "{name} got a line of someone else: {l}");
        }
        for s in &secret {
            assert!(!body.contains(s.as_str()), "{name} can read {s:?}: {body}");
        }
    }
}
