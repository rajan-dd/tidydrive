//! The Folders screen: the roll-up marks, choosing a Main folder and taking it back, and who
//! sees what.

mod common;
#[path = "common/server.rs"]
mod running;

use common::*;
use running::*;
use serde_json::{Value, json};

fn child<'v>(tree: &'v Value, name: &str) -> &'v Value {
    tree["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {tree}"))
}

fn mark(tree: &Value, name: &str) -> String {
    child(tree, name)["roll"]["mark"]
        .as_str()
        .unwrap()
        .to_string()
}

pub fn plant_folders(place: &Place) {
    for i in 0..5u64 {
        place.put(&format!("Main/Docs/{i}.pdf"), &noise(500 + i, 3000));
        place.put(&format!("Backup 2019/Docs/{i}.pdf"), &noise(500 + i, 3000));
    }
    place.put("Main/extra.bin", &noise(600, 2000));
    place.put("Backup 2019/Misc/extra copy.bin", &noise(600, 2000));
    place.put("Backup 2019/Misc/only one.txt", &noise(601, 2100));
    place.put("Backup 2019/Misc/only two.txt", &noise(602, 2200));
    // A hidden file counts like any other.
    place.put("Backup 2019/Docs/.thumbs", &noise(510, 3000));
    place.put("Accounts/a.xlsx", &noise(700, 1500));
    place.put("Accounts/b.xlsx", &noise(701, 1600));
    place.put("Old/p.jpg", &noise(800, 2500));
    place.put("Pics/p.jpg", &noise(800, 2500));
    place.put("Main/linked.bin", &noise(900, 2600));
    place.link("Main/linked.bin", "Linked/linked.bin");
    place.put("Empty files/zero.txt", b"");
}

#[test]
fn marks_roll_up_and_a_main_folder_changes_them_live() {
    let place = Place::new();
    plant_folders(&place);
    let (server, _config) = serve(&place, "data", "", "");
    let owner = server.login();
    server.scan(&owner);

    let top = server.get("/api/tree/0", &owner).json();
    // No Main folder yet: copies are only copies, nothing is a whole copy.
    assert_eq!(mark(&top, "Accounts"), "only");
    assert_eq!(mark(&top, "Old"), "copies");
    assert_eq!(mark(&top, "Backup 2019"), "partly");
    assert_eq!(
        child(&top, "Backup 2019")["roll"]["only"],
        3,
        "two in Misc, one hidden file"
    );
    // Two names of one file are one copy.
    assert_eq!(mark(&top, "Linked"), "only");
    assert_eq!(mark(&top, "Empty files"), "empty");

    // What making Main a Main folder would change, before anything is said.
    let main_id = child(&top, "Main")["id"].as_i64().unwrap();
    let preview = server.post(
        "/api/main/preview",
        &owner,
        &json!({"dir": main_id, "main": true}).to_string(),
    );
    assert_eq!(
        preview.code,
        200,
        "{}",
        String::from_utf8_lossy(&preview.body)
    );
    let preview = preview.json();
    let names: Vec<&str> = preview["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["said"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"Main"), "{preview}");
    assert!(
        names.iter().any(|n| n.starts_with("Backup 2019")),
        "{preview}"
    );
    // A preview changes nothing. (Main has a file whose only other name is a hard link.)
    assert_eq!(
        mark(&server.get("/api/tree/0", &owner).json(), "Main"),
        "partly"
    );

    let set = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": main_id, "main": true}).to_string(),
    );
    assert_eq!(set.code, 200, "{}", String::from_utf8_lossy(&set.body));
    let set = set.json();
    assert_eq!(set["was"], "none");
    let top = server.get("/api/tree/0", &owner).json();
    assert_eq!(mark(&top, "Main"), "main");
    // Still partly: two files exist only here. Its Docs folder is a whole copy, hidden file included.
    assert_eq!(mark(&top, "Backup 2019"), "partly");
    let b = server
        .get(
            &format!("/api/tree/{}", child(&top, "Backup 2019")["id"]),
            &owner,
        )
        .json();
    assert_eq!(
        mark(&b, "Docs"),
        "partly",
        "the hidden file has no copy in Main: {b}"
    );
    assert_eq!(child(&b, "Misc")["roll"]["inMain"], 1);
    // A hard link in a Main folder is not a copy of the file it is; the folder has a mark of its
    // own for that (backlog 17).
    assert_eq!(mark(&top, "Linked"), "whole_named");
    assert_eq!(child(&top, "Linked")["roll"]["inMain"], 0);
    // The History says it, and that nothing moved.
    let hist = server.get("/api/history", &owner).json();
    assert!(
        hist["lines"][0]["text"]
            .as_str()
            .unwrap()
            .contains("made Main a Main folder. Nothing moved."),
        "{hist}"
    );

    // Undo gives back exactly what was there: no label at all.
    let undo = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": main_id, "main": false, "back_to": "none"}).to_string(),
    );
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    let top = server.get("/api/tree/0", &owner).json();
    assert_eq!(mark(&top, "Main"), "partly");
    assert!(child(&top, "Main")["own"].is_null());
}

#[test]
fn a_whole_copy_is_never_rounded_and_says_where_it_is_kept() {
    let place = Place::new();
    for i in 0..4u64 {
        place.put(&format!("Photos/2019/{i}.jpg"), &noise(40 + i, 3000));
        place.put(&format!("Backup/Photos 2019/{i}.jpg"), &noise(40 + i, 3000));
    }
    place.put("Photos/2019/more.jpg", &noise(49, 3000));
    let (server, _config) = serve(&place, "data", "", "");
    let owner = server.login();
    server.scan(&owner);
    let top = server.get("/api/tree/0", &owner).json();
    let photos = child(&top, "Photos")["id"].as_i64().unwrap();
    assert_eq!(
        server
            .post(
                "/api/main/set",
                &owner,
                &json!({"dir": photos, "main": true}).to_string()
            )
            .code,
        200
    );
    let top = server.get("/api/tree/0", &owner).json();
    assert_eq!(mark(&top, "Backup"), "whole");
    assert_eq!(child(&top, "Backup")["roll"]["wholeOf"], "Photos");
    let backup = child(&top, "Backup")["id"].as_i64().unwrap();
    let inner = server.get(&format!("/api/tree/{backup}"), &owner).json();
    let copy = child(&inner, "Photos 2019");
    assert_eq!(copy["roll"]["mark"], "whole");
    assert_eq!(copy["roll"]["partOfCopy"], true);
    let proof = server
        .get(&format!("/api/tree/{}/proof", copy["id"]), &owner)
        .json();
    assert_eq!(proof["counterpart"]["said"], "Photos › 2019", "{proof}");
    assert_eq!(proof["counterpart"]["identical"], 4);
    assert_eq!(proof["counterpart"]["onlyThere"], 1);
    assert_eq!(proof["topOfCopy"]["said"], "Backup");
    assert_eq!(proof["canMove"], true);
    // The rows say where each file is kept.
    let rows = server
        .get(&format!("/api/tree/{}/rows", copy["id"]), &owner)
        .json();
    assert_eq!(rows["rows"][0]["state"], "main");
    assert_eq!(rows["rows"][0]["where"], "Photos › 2019");

    // One more file only here: no longer a whole copy, not even "nearly".
    place.put("Backup/Photos 2019/new.jpg", &noise(77, 3000));
    std::fs::File::options()
        .write(true)
        .open(place.root().join("Backup/Photos 2019/new.jpg"))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_400_000_000))
        .unwrap();
    server.scan(&owner);
    let top = server.get("/api/tree/0", &owner).json();
    assert_eq!(mark(&top, "Backup"), "partly");
}

/// (Backlog 18, deploy 2: a delete takes its rows out of the index at once; here that step fails,
/// as after a very big delete, so the rows stay until the pass and say where their files are.)
#[test]
fn a_whole_folder_goes_to_the_safe_bin_with_one_plan_and_comes_back() {
    // The rows stay until the pass, as after a very big delete; and as after any other one,
    // whose rows go with it.
    for normal in [false, true] {
        goes_and_comes_back(normal);
    }
}

fn goes_and_comes_back(normal: bool) {
    let place = Place::new();
    for i in 0..4u64 {
        place.put(&format!("Photos/2019/{i}.jpg"), &noise(40 + i, 3000));
        place.put(&format!("Backup/Photos 2019/{i}.jpg"), &noise(40 + i, 3000));
    }
    place.put("Backup/Photos 2019/empty.txt", b"");
    let (server, _config) = serve_env(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[(
            "TIDYDRIVE_FAILSTEP",
            if normal { "none:1" } else { "bin_rows:1+" }.into(),
        )],
    );
    let owner = server.login();
    server.scan(&owner);
    let top = server.get("/api/tree/0", &owner).json();
    let photos = child(&top, "Photos")["id"].as_i64().unwrap();
    let backup = child(&top, "Backup")["id"].as_i64().unwrap();

    // Not a whole copy yet: the Plan says no, and nothing moves.
    let r = server.post(
        "/api/cleanup/plan",
        &owner,
        &json!({"ask": {"kind": "folder", "dir": backup}, "days": 30}).to_string(),
    );
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    assert!(
        r.json()["error"]
            .as_str()
            .unwrap()
            .contains("not a whole copy")
    );

    assert_eq!(
        server
            .post(
                "/api/main/set",
                &owner,
                &json!({"dir": photos, "main": true}).to_string()
            )
            .code,
        200
    );
    let plan = server.post(
        "/api/cleanup/plan",
        &owner,
        &json!({"ask": {"kind": "folder", "dir": backup}, "days": 30}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    assert_eq!(plan["files"], 4);
    assert_eq!(plan["button"], "Move Backup to the Safe Bin · 4 files");
    assert_eq!(plan["typed"], true, "a first move asks for MOVE");
    assert_eq!(plan["typedWhy"], "It is one of your first three moves.");
    assert_eq!(plan["keptIn"][0], "Photos");
    assert!(
        plan["leftOut"][0]
            .as_str()
            .unwrap()
            .contains("1 empty file")
    );

    // Without the typed word, nothing moves.
    let r = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(r.code, 409);
    assert!(place.root().join("Backup/Photos 2019/0.jpg").exists());
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let run = run.json();
    assert_eq!(run["moved_files"], 4);
    for i in 0..4 {
        assert!(
            !place
                .root()
                .join(format!("Backup/Photos 2019/{i}.jpg"))
                .exists()
        );
        assert!(place.root().join(format!("Photos/2019/{i}.jpg")).exists());
    }

    // The row stays, says where its files are, and offers Put back. When its rows went with the
    // delete it holds only the empty file, and the Safe Bin page offers it.
    let top = server.get("/api/tree/0", &owner).json();
    assert_eq!(
        mark(&top, "Backup"),
        if normal { "empty" } else { "binned" }
    );
    let proof = server
        .get(&format!("/api/tree/{backup}/proof"), &owner)
        .json();
    let bin = server.get("/api/safebin", &owner).json();
    if normal {
        assert!(proof["bin"].is_null(), "{proof}");
    } else {
        assert_eq!(proof["bin"][0]["files"], 4);
        assert_eq!(proof["bin"][0]["batch"], bin["items"][0]["batch"]);
    }
    let batch = bin["items"][0]["batch"].as_str().unwrap().to_string();
    let back = server.post(
        "/api/safebin/put-back",
        &owner,
        &json!({"batch": batch}).to_string(),
    );
    assert_eq!(back.code, 200, "{}", String::from_utf8_lossy(&back.body));
    for i in 0..4 {
        assert_eq!(
            std::fs::read(place.root().join(format!("Backup/Photos 2019/{i}.jpg"))).unwrap(),
            noise(40 + i, 3000)
        );
    }
    assert_eq!(
        mark(&server.get("/api/tree/0", &owner).json(), "Backup"),
        "whole"
    );
}

/// Panel round: a folder that the Sure Plan moves as one item offers to put back all of its
/// files, not "1 file".
/// (Backlog 18, deploy 2: a delete takes its rows out of the index at once; here that step fails,
/// as after a very big delete, so the rows stay until the pass and say where their files are.)
#[test]
fn a_folder_binned_as_one_item_counts_its_files_for_put_back() {
    // The rows stay until the pass, as after a very big delete; and as after any other one,
    // whose rows go with it.
    for normal in [false, true] {
        binned_as_one(normal);
    }
}

fn binned_as_one(normal: bool) {
    let place = Place::new();
    for i in 0..4u64 {
        place.put(&format!("Photos/2019/{i}.jpg"), &noise(60 + i, 3000));
        place.put(&format!("Backup/Photos 2019/{i}.jpg"), &noise(60 + i, 3000));
    }
    let (server, _config) = serve_env(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[(
            "TIDYDRIVE_FAILSTEP",
            if normal { "none:1" } else { "bin_rows:1+" }.into(),
        )],
    );
    let owner = server.login();
    server.scan(&owner);
    let top = server.get("/api/tree/0", &owner).json();
    let photos = child(&top, "Photos")["id"].as_i64().unwrap();
    let r = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": photos, "main": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let plan = server
        .post(
            "/api/cleanup/plan",
            &owner,
            &json!({"ask": {"kind": "sure"}, "days": 30}).to_string(),
        )
        .json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let bin = server.get("/api/safebin", &owner).json();
    assert_eq!(bin["items"].as_array().unwrap().len(), 1, "{bin}");
    assert_eq!(bin["items"][0]["kind"], "folder", "{bin}");
    let backup = child(&top, "Backup")["id"].as_i64().unwrap();
    let proof = server
        .get(&format!("/api/tree/{backup}/proof"), &owner)
        .json();
    if normal {
        assert!(proof["bin"].is_null(), "{proof}");
        assert_eq!(bin["items"][0]["files"], 4, "{bin}");
    } else {
        assert_eq!(proof["bin"][0]["files"], 4, "{proof}");
    }
}

/// Every route the server has, read from its own source, so that a new one is never missed.
fn all_routes() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        // `.route(` then the path, with any space or line break between (rustfmt may break a
        // long route onto its own lines): every route is found, however it is written.
        for (at, _) in text.match_indices(".route(") {
            let Some(part) = text[at + ".route(".len()..].trim_start().strip_prefix('"') else {
                continue;
            };
            let (route, rest) = part.split_once('"').unwrap();
            let head: String = rest.chars().take(200).collect();
            for method in ["get", "post"] {
                if head.contains(&format!("{method}(")) {
                    out.push((method.to_string(), route.replace("{", "").replace("}", "")));
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

#[test]
fn a_viewer_can_look_at_everything_and_change_nothing() {
    let place = Place::new();
    plant_folders(&place);
    let (server, config) = serve(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        tidydrive::auth::set_person(
            &conn,
            "Helper",
            tidydrive::auth::Role::Viewer,
            &[],
            Some("a viewer's password"),
        )
        .unwrap();
    }
    let owner = server.login();
    server.scan(&owner);
    let reply = server.post(
        "/api/login",
        "",
        &json!({"name": "Helper", "password": "a viewer's password"}).to_string(),
    );
    assert_eq!(reply.code, 200, "{}", String::from_utf8_lossy(&reply.body));
    let viewer = reply
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    let me = server.get("/api/me", &viewer).json();
    assert_eq!(me["role"], "viewer");
    assert_eq!(me["everything"], true);
    // It sees the whole tree and the proof.
    let top = server.get("/api/tree/0", &viewer).json();
    assert_eq!(mark(&top, "Accounts"), "only");
    let main_id = child(&top, "Main")["id"].as_i64().unwrap();
    assert_eq!(
        server
            .get(&format!("/api/tree/{main_id}/proof"), &viewer)
            .code,
        200
    );

    // Every route that changes something answers "no", whatever is sent.
    let allowed = [
        "/api/logout",
        "/api/main/preview",
        "/api/selection",
        // Asking for a zip (group 3 T5) only counts what the viewer may see; it changes
        // nothing (tests/zip.rs: what a viewer gets, and nothing more).
        "/api/zip",
        "/api/login",
        // Open to anyone with a one-time link, logged in or not; they change only that person.
        "/api/invite/name",
        "/api/invite/use",
    ];
    let routes = all_routes();
    assert!(routes.len() > 40, "{routes:?}");
    let mut walked = 0;
    for (method, route) in &routes {
        let path = route
            .replace("dir", "1")
            .replace("batch", "x")
            .replace("name", "x")
            .replace("/n", "/1")
            .replace("id", "1")
            .replace("test", "1");
        if method == "post" && !allowed.contains(&route.as_str()) {
            let r = server.post(&path, &viewer, "{}");
            assert_eq!(
                r.code,
                403,
                "POST {route} answered {}: {}",
                r.code,
                String::from_utf8_lossy(&r.body)
            );
            walked += 1;
        }
        if method == "get" && (route.starts_with("/api/exports/") || route.contains("/browse")) {
            assert_eq!(server.get(&path, &viewer).code, 403, "GET {route}");
        }
    }
    assert!(walked > 20, "{walked}");
    // Its own session still works after all that, and nothing was labelled or moved.
    assert_eq!(server.get("/api/me", &viewer).code, 200);
    assert_eq!(
        mark(&server.get("/api/tree/0", &owner).json(), "Main"),
        "partly"
    );
    let set = server.post(
        "/api/main/set",
        &viewer,
        &json!({"dir": main_id, "main": true}).to_string(),
    );
    assert_eq!(set.code, 403);
    assert!(
        String::from_utf8_lossy(&set.body)
            .contains("You can look, but not change anything. Ask Sam.")
    );
}

/// Hunt-ui 11: Folders counts empty files apart, so its file count can match Two panels and the
/// Overview, which count every file the scan listed.
#[test]
fn folders_count_empty_files_apart() {
    let place = Place::new();
    plant_folders(&place);
    place.put("Accounts/empty.txt", b"");
    let (server, _config) = serve(&place, "data", "", "");
    let owner = server.login();
    server.scan(&owner);
    let top = server.get("/api/tree/0", &owner).json();
    let roll = &child(&top, "Empty files")["roll"];
    assert_eq!(
        (roll["files"].as_i64(), roll["empty"].as_i64()),
        (Some(0), Some(1)),
        "{roll}"
    );
    let accounts = child(&top, "Accounts");
    let roll = &accounts["roll"];
    assert_eq!(
        (roll["files"].as_i64(), roll["empty"].as_i64()),
        (Some(2), Some(1)),
        "{roll}"
    );
    let panel = server
        .get(
            &format!("/api/panel/{}?offset=0&limit=50", accounts["id"]),
            &owner,
        )
        .json();
    assert_eq!(panel["total"], 3, "{panel}");
}

/// While a finding is off the pages (`groups_off`, after a large change), its files are not
/// checked yet: the tree does not mark their folder as holding only copies that are alone.
#[test]
fn a_finding_that_is_off_the_pages_makes_no_folder_an_only_copy() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(3, 5000));
    place.put("Trip 2019/a.jpg", &noise(3, 5000));
    place.put("Keep/own.jpg", &noise(4, 5000));
    let (server, config) = serve(&place, "data", "", "");
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let top = tidydrive::db::dir_at(&conn, root, b"").unwrap().unwrap();
    let only = |name: &str| {
        let tree = server.get(&format!("/api/folders/{top}"), &owner).json();
        child(&tree, name)["only"].clone()
    };
    assert_eq!(only("Photos"), false);
    assert_eq!(only("Keep"), true, "own.jpg is nowhere else");
    conn.execute_batch("INSERT INTO groups_off(id) SELECT id FROM groups")
        .unwrap();
    assert_eq!(only("Photos"), false, "a.jpg has a copy in Trip 2019");
    assert_eq!(only("Keep"), true, "own.jpg is in no finding");
}

#[test]
fn counts_of_one_are_worded_for_one() {
    let place = Place::new();
    place.put("Main/a.bin", &noise(1, 3000));
    place.put("Partly/a.bin", &noise(1, 3000));
    place.put("Partly/b.bin", &noise(2, 3100));
    place.put("Whole/a.bin", &noise(1, 3000));
    let (server, _config) = serve(&place, "data", "", "");
    let owner = server.login();
    server.scan(&owner);
    let top = server.get("/api/tree/0", &owner).json();
    let main = child(&top, "Main")["id"].as_i64().unwrap();
    let body = json!({"dir": main, "main": true}).to_string();
    assert_eq!(server.post("/api/main/set", &owner, &body).code, 200);
    let top = server.get("/api/tree/0", &owner).json();
    let words = |name: &str| {
        let id = child(&top, name)["id"].as_i64().unwrap();
        server.get(&format!("/api/tree/{id}/proof"), &owner).json()["words"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(
        words("Partly"),
        "1 file is only here. The other 1 is also kept elsewhere."
    );
    assert_eq!(
        words("Whole"),
        "The 1 file here is identical to a file in a Main folder, checked by content."
    );
    let partly = child(&top, "Partly")["id"].as_i64().unwrap();
    let r = server.post(
        "/api/cleanup/plan",
        &owner,
        &json!({"ask": {"kind": "folder", "dir": partly}, "days": 30}).to_string(),
    );
    assert_eq!(r.code, 409);
    let error = r.json()["error"].as_str().unwrap().to_string();
    assert!(error.contains("1 file has no copy in"), "{error}");

    // Copying what is missing: one file to copy, one already there.
    let body = json!({"kind": "gather", "dir": partly, "other": main}).to_string();
    let r = server.post("/api/copy/plan", &owner, &body);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let lines = r.json()["lines"].to_string();
    assert!(
        lines.contains("from Partly has no copy in a Main folder yet. It is copied into Main › From Partly, in the same folder as now."),
        "{lines}"
    );
    assert!(
        lines.contains("1 file is in a Main folder already and is not copied again."),
        "{lines}"
    );
}
