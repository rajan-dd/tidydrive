//! The Safe Bin through the real server: the owner's clean-up and put back, the Plan id rule
//! (KC-16) over the API, and what a family member may and may not do (PB-11, KC-11, RT-09,
//! RP-08, drill 12).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod running;

use common::*;
use fix::*;
use running::*;
use serde_json::json;

fn family_login(server: &Server, name: &str, password: &str) -> String {
    let reply = server.post(
        "/api/login",
        "",
        &json!({"name": name, "password": password}).to_string(),
    );
    assert_eq!(reply.code, 200, "{}", String::from_utf8_lossy(&reply.body));
    reply
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

fn pairs(place: &Place, cookie: &str, server: &Server, path_part: &str) -> Vec<(i64, i64)> {
    let _ = place;
    let findings = server.get("/api/findings?kind=file&min=0", cookie).json();
    let mut out = Vec::new();
    for f in findings["rows"].as_array().unwrap() {
        let one = server
            .get(&format!("/api/finding/{}", f["id"]), cookie)
            .json();
        for c in one["list"].as_array().unwrap() {
            if c["path"].as_str().unwrap().contains(path_part) {
                out.push((f["id"].as_i64().unwrap(), c["item"].as_i64().unwrap()));
            }
        }
    }
    out
}

/// (Backlog 18, deploy 2: a delete takes its rows out of the index at once; here that step fails,
/// as after a very big delete, so the rows stay until the pass and say where their files are.)
#[test]
fn owner_and_family_through_the_server() {
    // The rows stay until the pass, as after a very big delete; and as after any other one,
    // whose rows go with it.
    for normal in [false, true] {
        owner_and_family(normal);
    }
}

fn owner_and_family(normal: bool) {
    let place = Place::new();
    for i in 0..3 {
        place.put(&format!("Home/{i}.bin"), &noise(3000 + i, 4000));
        place.put(&format!("Kids/Asha/{i}.bin"), &noise(3000 + i, 4000));
        place.put(&format!("Work/{i}.bin"), &noise(3100 + i, 4000));
        place.put(&format!("Work copy/{i}.bin"), &noise(3100 + i, 4000));
    }
    place.put("Kids/Asha/only.bin", &noise(3200, 4000));
    place.put("Work/only here.bin", &noise(3201, 4000));
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[(
            "TIDYDRIVE_FAILSTEP",
            if normal { "none:1" } else { "bin_rows:1+" }.into(),
        )],
    );
    {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        tidydrive::auth::set_family(
            &conn,
            "Asha",
            &["Kids/Asha".to_string()],
            "asha's own password",
        )
        .unwrap();
    }
    let owner = server.login();
    server.scan(&owner);
    let before = tree(&place);

    // KC-16 over the API: a made-up id, or paths, move nothing.
    let r = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": "0123456789abcdef0123456789abcdef", "confirm": ""}).to_string(),
    );
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    assert!(
        r.json()["error"]
            .as_str()
            .unwrap()
            .contains("not a Plan TidyDrive made")
    );
    let r = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"paths": ["Work copy/0.bin"]}).to_string(),
    );
    assert!(r.code >= 400 && r.code < 500);
    let r = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": "Work copy/0.bin"}).to_string(),
    );
    assert_eq!(r.code, 409);
    tree_check(&place, &before, &[]);

    // The owner cleans up one copy with the Plan, then puts it back.
    let work = pairs(&place, &owner, &server, "Work copy/0.bin");
    assert_eq!(work.len(), 1, "{work:?}");
    let plan = server.post(
        "/api/cleanup/plan",
        &owner,
        &json!({"ask": {"kind": "members", "members": work}, "days": 30}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    assert_eq!(plan["button"], "Move 1 file to the Safe Bin");
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let batch = run.json()["batch"].as_str().unwrap().to_string();
    let bin = server.get("/api/safebin", &owner).json();
    assert_eq!(bin["line"]["items"], 1);
    assert_eq!(bin["items"][0]["path"], "Work copy/0.bin");
    // The finding says which of its copies waits in the Safe Bin, and only that one.
    let one = server
        .get(&format!("/api/finding/{}", work[0].0), &owner)
        .json();
    // (With its rows gone it is no copy of the finding any more: one copy is left, or none.)
    let list = one["list"].as_array().cloned().unwrap_or_default();
    if normal {
        assert!(!one.to_string().contains("Work copy/0.bin"), "{one}");
    } else {
        assert!(list.len() > 1, "{one}");
    }
    for c in &list {
        let binned = c["path"] == "Work copy/0.bin";
        assert_eq!(c["bin"].is_object(), binned, "{c}");
        if binned {
            assert_eq!(c["bin"]["batch"], batch.as_str());
            assert_eq!(c["bin"]["onlyCopy"], false);
        }
    }
    let hist = server.get("/api/history", &owner).json();
    assert!(
        hist["lines"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("Sam moved 1 file"),
        "{hist}"
    );
    let kept = server
        .get(&format!("/api/history/kept/{batch}/0"), &owner)
        .json();
    assert_eq!(kept["path"], "Work/0.bin");
    tree_check(&place, &before, &[]);

    // A family member.
    let asha = family_login(&server, "Asha", "asha's own password");
    let me = server.get("/api/me", &asha).json();
    assert_eq!(
        (me["owner"].as_bool(), me["name"].as_str()),
        (Some(false), Some("Asha"))
    );
    for path in [
        "/api/home",
        "/api/findings",
        "/api/restore-points",
        "/api/plan",
        "/api/advanced/runs",
    ] {
        let r = server.get(path, &asha);
        assert_eq!(r.code, 403, "{path}");
        assert!(
            r.json()["error"].as_str().unwrap().contains("Ask Sam"),
            "{path}"
        );
    }
    let r = server.post(
        "/api/restore-points/tidydrive-20260101-000000/remove",
        &asha,
        &json!({"typed": "remove restore point"}).to_string(),
    );
    assert_eq!(r.code, 403);
    // Not by rules, not an only copy, not someone else's folder.
    let r = server.post(
        "/api/cleanup/plan",
        &asha,
        &json!({"ask": {"kind": "sure"}}).to_string(),
    );
    assert_eq!(r.code, 403, "{}", String::from_utf8_lossy(&r.body));
    let only = {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        let root = tidydrive::scan::root_id(&conn, &config).unwrap();
        let dir = tidydrive::db::dir_at(&conn, root, b"Kids/Asha")
            .unwrap()
            .unwrap();
        conn.query_row(
            "SELECT id FROM files WHERE dir_id=?1 AND name=?2",
            rusqlite::params![dir, b"only.bin".to_vec()],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    let r = server.post(
        "/api/cleanup/plan",
        &asha,
        &json!({"ask": {"kind": "only_copy", "item_kind": "file", "item": only}}).to_string(),
    );
    assert_eq!(r.code, 403);
    assert!(r.json()["error"].as_str().unwrap().contains("Ask Sam"));
    let others = pairs(&place, &owner, &server, "Work copy/1.bin");
    let r = server.post(
        "/api/cleanup/plan",
        &asha,
        &json!({"ask": {"kind": "members", "members": others}}).to_string(),
    );
    assert_eq!(r.code, 403);
    // The owner's bin item is not hers to see or put back.
    assert_eq!(
        server.get("/api/safebin", &asha).json()["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let r = server.post(
        "/api/safebin/put-back",
        &asha,
        &json!({"batch": batch, "n": 0}).to_string(),
    );
    assert_eq!(r.code, 403, "{}", String::from_utf8_lossy(&r.body));
    let r = server.post(
        "/api/safebin/delete-now",
        &asha,
        &json!({"batch": batch, "n": 0, "typed": "delete for good"}).to_string(),
    );
    assert_eq!(r.code, 403);
    // In her own folder she may clean up and put back, once a copy she can see stays.
    let mine = pairs(&place, &owner, &server, "Kids/Asha/1.bin");
    let ask = json!({"ask": {"kind": "members", "members": mine}}).to_string();
    assert_eq!(server.post("/api/cleanup/plan", &asha, &ask).code, 403);
    let shared = server.post("/api/people/shared", &owner, r#"{"folders": ["Home"]}"#);
    assert_eq!(shared.code, 200);
    let plan = server.post(
        "/api/cleanup/plan",
        &asha,
        &json!({"ask": {"kind": "members", "members": mine}}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let run = server.post(
        "/api/cleanup/run",
        &asha,
        &json!({"plan": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let her_batch = run.json()["batch"].as_str().unwrap().to_string();
    assert_eq!(
        server.get("/api/safebin", &asha).json()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let r = server.post(
        "/api/safebin/put-back",
        &asha,
        &json!({"batch": her_batch}).to_string(),
    );
    assert_eq!(r.code, 200);
    tree_check(&place, &before, &[]);

    // The owner deletes for good only with the words typed.
    let words = server
        .get(&format!("/api/safebin/delete-words/{batch}/0"), &owner)
        .json();
    assert_eq!(words["words"], "delete for good");
    let r = server.post(
        "/api/safebin/delete-now",
        &owner,
        &json!({"batch": batch, "n": 0, "typed": "ok"}).to_string(),
    );
    assert_eq!(r.code, 409);
    let r = server.post(
        "/api/safebin/put-back",
        &owner,
        &json!({"batch": batch}).to_string(),
    );
    assert_eq!(r.code, 200);
    tree_check(&place, &before, &[]);
    let log = std::fs::read_to_string(&server.log).unwrap();
    assert!(!log.contains("panicked"), "{log}");
}

fn dir_id(config: &tidydrive::config::Config, path: &str) -> i64 {
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root = tidydrive::scan::root_id(&conn, config).unwrap();
    tidydrive::db::dir_at(&conn, root, path.as_bytes())
        .unwrap()
        .unwrap()
}

/// A place with the owner's "Owner/Album" and a near copy in Asha's folder; Asha is family,
/// Neha a viewer of Asha's folder only.
fn album_twins() -> (Place, Server, tidydrive::config::Config, String) {
    album_twins_with(&[])
}

fn album_twins_with(env: &[(&str, String)]) -> (Place, Server, tidydrive::config::Config, String) {
    let place = Place::new();
    for i in 0..4 {
        place.put(&format!("Owner/Album/{i}.jpg"), &noise(4000 + i, 3000));
        place.put(
            &format!("Kids/Asha/Album copy/{i}.jpg"),
            &noise(4000 + i, 3000),
        );
    }
    place.put("Kids/Asha/own.txt", &noise(4100, 3000));
    place.put("Kids/Asha/holiday.jpg", &noise(4200, 3000));
    place.put("Owner/Private/holiday copy.jpg", &noise(4200, 3000));
    place.put("Owner/Private/salary.xlsx", &noise(4300, 3000));
    place.put("Owner/Old/salary.xlsx", &noise(4300, 3000));
    let (server, config) = serve_env(&place, "data", "", &safety_extra(""), env);
    {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        tidydrive::auth::set_family(
            &conn,
            "Asha",
            &["Kids/Asha".to_string()],
            "asha's own password",
        )
        .unwrap();
        tidydrive::auth::set_person(
            &conn,
            "Neha",
            tidydrive::auth::Role::Viewer,
            &["Kids/Asha".to_string()],
            Some("neha's own password"),
        )
        .unwrap();
    }
    let owner = server.login();
    server.scan(&owner);
    let r = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": dir_id(&config, "Owner/Album"), "main": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    (place, server, config, owner)
}

fn mains(server: &Server, owner: &str) -> Vec<String> {
    server
        .get("/api/copy/mains", owner)
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["path"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn family_cannot_take_main_away_from_a_folder_outside_theirs() {
    let (_place, server, config, owner) = album_twins();
    assert_eq!(mains(&server, &owner), ["Owner/Album"]);
    let asha = family_login(&server, "Asha", "asha's own password");
    let copy = dir_id(&config, "Kids/Asha/Album copy");
    let r = server.post(
        "/api/main/set",
        &asha,
        &json!({"dir": copy, "main": true}).to_string(),
    );
    let body = String::from_utf8_lossy(&r.body).into_owned();
    assert_eq!(r.code, 409, "{body}");
    assert!(!body.contains("Owner"), "{body}");
    assert_eq!(
        mains(&server, &owner),
        ["Owner/Album"],
        "the owner's Main folder stays"
    );
    // The owner may still choose the other one, and is told which folder stops being Main.
    let r = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": copy, "main": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.json()["twin"], "Owner/Album");
    assert_eq!(mains(&server, &owner), ["Kids/Asha/Album copy"]);
}

#[test]
fn main_folder_preview_names_no_folder_outside_the_persons_own() {
    let (_place, server, config, owner) = album_twins();
    let copy = dir_id(&config, "Kids/Asha/Album copy");
    let ask = json!({"dir": copy, "main": true}).to_string();
    let r = server.post("/api/main/preview", &owner, &ask);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.json()["twin"], "Owner/Album", "the owner sees it all");
    let asha = family_login(&server, "Asha", "asha's own password");
    let neha = family_login(&server, "Neha", "neha's own password");
    for (who, cookie) in [("Asha", &asha), ("Neha", &neha)] {
        let r = server.post("/api/main/preview", cookie, &ask);
        let body = String::from_utf8_lossy(&r.body).into_owned();
        assert!(!body.contains("Owner"), "{who}: {body}");
    }
    assert_eq!(mains(&server, &owner), ["Owner/Album"]);
}

#[test]
fn family_plans_and_safe_bin_name_no_kept_copy_outside_their_folders() {
    let (place, server, config, owner) = album_twins();
    let r = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": dir_id(&config, "Owner/Private"), "main": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let mine = pairs(&place, &owner, &server, "Kids/Asha/holiday.jpg");
    assert_eq!(mine.len(), 1, "{mine:?}");
    let ask = json!({"ask": {"kind": "members", "members": mine}}).to_string();
    let r = server.post("/api/cleanup/plan", &owner, &ask);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(
        r.json()["items"][0]["keep"],
        "Owner/Private/holiday copy.jpg",
        "the owner sees it all"
    );
    let asha = family_login(&server, "Asha", "asha's own password");
    // Its only other copy is out of her sight: hers is not taken by her, and she is not told why.
    let plan = server.post("/api/cleanup/plan", &asha, &ask);
    let body = String::from_utf8_lossy(&plan.body).into_owned();
    assert_eq!(plan.code, 403, "{body}");
    assert!(!body.contains("Owner"), "{body}");
    // The owner takes it.
    let plan = server.post("/api/cleanup/plan", &owner, &ask).json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let bin = server.get("/api/safebin", &asha);
    let body = String::from_utf8_lossy(&bin.body).into_owned();
    assert!(body.contains("Kids/Asha/holiday.jpg"), "{body}");
    assert!(!body.contains("Owner"), "{body}");
    let bin = server.get("/api/safebin", &owner).json();
    assert_eq!(bin["items"][0]["keeper"], "Owner/Private/holiday copy.jpg");
}

#[test]
fn refusals_to_family_name_no_path_outside_their_folders() {
    let (place, server, config, owner) = album_twins();
    let theirs = pairs(&place, &owner, &server, "Owner/Private/holiday copy.jpg");
    assert_eq!(theirs.len(), 1, "{theirs:?}");
    let private = dir_id(&config, "Owner/Private");
    let album = dir_id(&config, "Owner/Album");
    let asha = family_login(&server, "Asha", "asha's own password");
    let mine = dir_id(&config, "Kids/Asha");
    let mut leaks = Vec::new();
    for (route, ask) in [
        (
            "/api/cleanup/plan",
            json!({"ask": {"kind": "folder", "dir": private}}),
        ),
        (
            "/api/cleanup/plan",
            json!({"ask": {"kind": "members", "members": theirs}}),
        ),
        (
            "/api/copy/plan",
            json!({"kind": "gather", "dir": private, "other": album}),
        ),
        (
            "/api/copy/plan",
            json!({"kind": "gather", "dir": mine, "other": album}),
        ),
        (
            "/api/copy/plan",
            json!({"kind": "merge", "dir": album, "other": private}),
        ),
    ] {
        let r = server.post(route, &asha, &ask.to_string());
        let body = String::from_utf8_lossy(&r.body).into_owned();
        // Copy and Merge answer a folder outside her view as a folder not in the list: one
        // answer for a missing, hidden or another person's id (planning BC, BE).
        let (code, words) = if route == "/api/copy/plan" {
            (404, "This folder is not in the list any more.")
        } else {
            (403, "Ask Sam")
        };
        if r.code != code || !body.contains(words) || body.contains("Owner") {
            leaks.push(format!("{route} {ask}: [{}] {body}", r.code));
        }
    }
    let history = String::from_utf8_lossy(&server.get("/api/history", &asha).body).into_owned();
    if history.contains("Owner") {
        leaks.push(format!("her History: {history}"));
    }
    assert!(leaks.is_empty(), "{}", leaks.join("\n"));
}

#[test]
fn family_put_back_of_a_mixed_batch_names_nothing_outside_their_folders() {
    let (place, server, config, owner) = album_twins();
    let r = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": dir_id(&config, "Owner/Private"), "main": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let mut both = pairs(&place, &owner, &server, "Kids/Asha/holiday.jpg");
    both.extend(pairs(&place, &owner, &server, "Owner/Old/salary.xlsx"));
    assert_eq!(both.len(), 2, "{both:?}");
    let plan = server.post(
        "/api/cleanup/plan",
        &owner,
        &json!({"ask": {"kind": "members", "members": both}}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let batch = run.json()["batch"].as_str().unwrap().to_string();

    let asha = family_login(&server, "Asha", "asha's own password");
    let r = server.post(
        "/api/safebin/put-back",
        &asha,
        &json!({"batch": batch}).to_string(),
    );
    let body = String::from_utf8_lossy(&r.body).into_owned();
    assert_eq!(r.code, 200, "{body}");
    let mut leaks = Vec::new();
    if body.contains("Owner") {
        leaks.push(format!("put back: {body}"));
    }
    let history = String::from_utf8_lossy(&server.get("/api/history", &asha).body).into_owned();
    if history.contains("Owner") {
        leaks.push(format!("her History: {history}"));
    }
    let back = r.json();
    assert_eq!(back["back"][0]["path"], "Kids/Asha/holiday.jpg", "{back}");
    assert!(exists(&place, "Kids/Asha/holiday.jpg"));
    assert!(
        !exists(&place, "Owner/Old/salary.xlsx"),
        "the owner's item stays in the Safe Bin"
    );
    // Once the owner has put back theirs, a second try does not name it by its state either.
    let r = server.post(
        "/api/safebin/put-back",
        &owner,
        &json!({"batch": batch}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert!(exists(&place, "Owner/Old/salary.xlsx"));
    let r = server.post(
        "/api/safebin/put-back",
        &asha,
        &json!({"batch": batch}).to_string(),
    );
    let body = String::from_utf8_lossy(&r.body).into_owned();
    if body.contains("Owner") {
        leaks.push(format!("second put back: {body}"));
    }
    assert!(leaks.is_empty(), "{}", leaks.join("\n"));
    // Her own answer counts the others' items without naming them.
    assert!(
        back["not_back"][0].as_str().unwrap().contains("1 item"),
        "{back}"
    );
}

#[test]
fn family_cannot_copy_from_a_folder_they_may_not_see() {
    let (place, server, config, owner) = album_twins();
    place.put("Owner/Old/diary.txt", &noise(4400, 3000));
    server.scan(&owner);
    let r = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": dir_id(&config, "Kids/Asha"), "main": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let asha = family_login(&server, "Asha", "asha's own password");
    let ask = json!({"kind": "gather", "dir": dir_id(&config, "Owner/Old"), "other": dir_id(&config, "Kids/Asha")});
    let r = server.post("/api/copy/plan", &asha, &ask.to_string());
    let body = String::from_utf8_lossy(&r.body).into_owned();
    // One answer for a folder outside her view (planning BC, BE).
    assert_eq!(r.code, 404, "{body}");
    assert!(
        body.contains("This folder is not in the list any more."),
        "{body}"
    );
    assert!(!body.contains("Owner"), "{body}");
    let r = server.post("/api/copy/plan", &owner, &ask.to_string());
    assert_eq!(
        r.code,
        200,
        "the owner may: {}",
        String::from_utf8_lossy(&r.body)
    );
}

#[test]
fn history_shows_a_person_only_their_own_lines() {
    let (_place, server, config, owner) = album_twins();
    let mut wrong = Vec::new();
    // The program's own name is not a person's name: it would see every line TidyDrive wrote.
    for name in ["TidyDrive", "tidydrive"] {
        let r = server.post(
            "/api/people/save",
            &owner,
            &json!({"name": name, "role": "viewer"}).to_string(),
        );
        if r.code != 400 {
            wrong.push(format!("{name} was taken as a name: [{}]", r.code));
        }
    }
    // The first Asha leaves a line, is removed, and a new Asha comes later.
    let asha = family_login(&server, "Asha", "asha's own password");
    let r = server.post(
        "/api/cleanup/plan",
        &asha,
        &json!({"ask": {"kind": "sure"}}).to_string(),
    );
    assert_eq!(r.code, 403);
    let old = String::from_utf8_lossy(&server.get("/api/history", &asha).body).into_owned();
    assert!(old.contains("A Plan by Asha was refused"), "{old}");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        let id: i64 = conn
            .query_row("SELECT id FROM people WHERE name='Asha'", [], |r| r.get(0))
            .unwrap();
        assert!(tidydrive::auth::remove_person(&conn, id).unwrap());
        tidydrive::auth::set_family(&conn, "Asha", &["Kids/Asha".to_string()], "a new password")
            .unwrap();
    }
    let new = family_login(&server, "Asha", "a new password");
    let lines = String::from_utf8_lossy(&server.get("/api/history", &new).body).into_owned();
    if lines.contains("A Plan by Asha was refused") {
        wrong.push(format!("the new Asha sees the old one's History: {lines}"));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Hunt-ui 1: after a move, the Plan and the Overview figure leave out what is in the Safe Bin
/// already, at once, not only after the next scan.
/// (Backlog 18, deploy 2: a delete takes its rows out of the index at once; here that step fails,
/// as after a very big delete, so the rows stay until the pass and say where their files are.)
#[test]
fn plan_and_overview_leave_out_what_is_in_the_safe_bin() {
    // The rows stay until the pass, as after a very big delete; and as after any other one,
    // whose rows go with it.
    for normal in [false, true] {
        left_out(normal);
    }
}

fn left_out(normal: bool) {
    let place = Place::new();
    for i in 0..3 {
        place.put(&format!("Work/{i}.bin"), &noise(4100 + i, 4000));
        place.put(&format!("Work copy/{i}.bin"), &noise(4100 + i, 4000));
        place.put(&format!("Old/{i}.bin"), &noise(4200 + i, 5000));
        place.put(&format!("Mixed/{i}.bin"), &noise(4200 + i, 5000));
        place.put(&format!("Mixed/own {i}.bin"), &noise(4300 + i, 5000));
    }
    place.put("Work/only here.bin", &noise(4400, 4000));
    let (server, _config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[(
            "TIDYDRIVE_FAILSTEP",
            if normal { "none:1" } else { "bin_rows:1+" }.into(),
        )],
    );
    let owner = server.login();
    server.scan(&owner);
    let plan = server.get("/api/plan?probably=1", &owner).json();
    let (files, bytes) = (
        plan["files"].as_i64().unwrap(),
        plan["bytes"].as_i64().unwrap(),
    );
    assert!(files >= 4, "{plan}");
    let space = server.get("/api/home", &owner).json()["space"]
        .as_i64()
        .unwrap();
    assert!(space >= bytes, "{space} {bytes}");

    // One copy goes: the Plan and the figure drop by that one file at once.
    let one = pairs(&place, &owner, &server, "Work copy/0.bin");
    assert_eq!(one.len(), 1, "{one:?}");
    let made = server
        .post(
            "/api/cleanup/plan",
            &owner,
            &json!({"ask": {"kind": "members", "members": one}, "days": 30}).to_string(),
        )
        .json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": made["id"], "confirm": made["button"]}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let plan = server.get("/api/plan?probably=1", &owner).json();
    assert_eq!(plan["files"].as_i64().unwrap(), files - 1, "{plan}");
    assert_eq!(plan["bytes"].as_i64().unwrap(), bytes - 4000, "{plan}");
    let now = server.get("/api/home", &owner).json()["space"]
        .as_i64()
        .unwrap();
    assert_eq!(now, space - 4000);

    // Everything else goes: nothing is offered a second time.
    let made = server
        .post(
            "/api/cleanup/plan",
            &owner,
            &json!({"ask": {"kind": "probably"}, "days": 30}).to_string(),
        )
        .json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": made["id"], "confirm": made["button"]}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    for probably in ["", "1"] {
        let plan = server
            .get(&format!("/api/plan?probably={probably}"), &owner)
            .json();
        assert_eq!(
            (plan["files"].as_i64(), plan["total"].as_i64()),
            (Some(0), Some(0)),
            "{plan}"
        );
        // Panel item 3: the empty Plan can say why: what it held is in the Safe Bin already.
        // With the rows gone nothing is left to say it by.
        assert_eq!(plan["binned"].as_i64().unwrap_or(0) > 0, !normal, "{plan}");
    }
    assert_eq!(server.get("/api/home", &owner).json()["space"], 0);
}

/// Panel 3b: after the next full scan the binned files are out of the index, so `binned` is 0.
/// The empty Plan must still know that Main folders exist, so it does not say "Choose Main
/// folders" to someone who has.
#[test]
fn an_empty_plan_after_the_next_scan_knows_main_folders_exist() {
    let place = Place::new();
    for i in 0..3 {
        place.put(&format!("Work/{i}.bin"), &noise(4700 + i, 4000));
        place.put(&format!("Work copy/{i}.bin"), &noise(4700 + i, 4000));
    }
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    assert_eq!(server.get("/api/plan", &owner).json()["mains"], 0);
    let r = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": dir_id(&config, "Work"), "main": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let made = server
        .post(
            "/api/cleanup/plan",
            &owner,
            &json!({"ask": {"kind": "sure"}, "days": 30}).to_string(),
        )
        .json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": made["id"], "confirm": made["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    server.scan_when_free(&owner);
    let plan = server.get("/api/plan", &owner).json();
    assert_eq!(plan["total"], 0, "{plan}");
    assert_eq!(
        plan["binned"], 0,
        "the next scan no longer lists them: {plan}"
    );
    assert_eq!(plan["mains"], 1, "{plan}");
}

/// Hunt-ui 7: a History line offers Put back only while something of its batch waits in the
/// Safe Bin.
#[test]
fn history_offers_put_back_only_while_the_batch_waits() {
    let place = Place::new();
    for i in 0..2 {
        place.put(&format!("Work/{i}.bin"), &noise(4500 + i, 3000));
        place.put(&format!("Work copy/{i}.bin"), &noise(4500 + i, 3000));
    }
    place.put("Work/only here.bin", &noise(4600, 3000));
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let picked = pairs(&place, &owner, &server, "Work copy/");
    assert_eq!(picked.len(), 2, "{picked:?}");
    let made = server
        .post(
            "/api/cleanup/plan",
            &owner,
            &json!({"ask": {"kind": "members", "members": picked}, "days": 30}).to_string(),
        )
        .json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": made["id"], "confirm": made["button"]}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let batch = run.json()["batch"].as_str().unwrap().to_string();
    let open = |server: &Server| {
        let hist = server.get("/api/history", &owner).json();
        let line = hist["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["kind"] == "moved")
            .cloned()
            .unwrap();
        line["open"].clone()
    };
    assert_eq!(open(&server), true);
    // One item back: the other still waits.
    let r = server.post(
        "/api/safebin/put-back",
        &owner,
        &json!({"batch": batch, "n": 0}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(open(&server), true);
    let r = server.post(
        "/api/safebin/put-back",
        &owner,
        &json!({"batch": batch}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(open(&server), false);
}

/// Panel finding (stage 0): the words for two names of one file (a hard link) named the other
/// name even when it lies outside the family member's folders, in the answer and in History.
#[test]
fn a_hard_link_outside_family_folders_is_never_named_to_them() {
    let place = Place::new();
    place.put("Kids/Asha/holiday.jpg", &noise(4200, 3000));
    place.put("Kids/Asha/holiday again.jpg", &noise(4200, 3000));
    std::fs::create_dir_all(place.root().join("Owner/Private")).unwrap();
    std::fs::hard_link(
        place.root().join("Kids/Asha/holiday.jpg"),
        place.root().join("Owner/Private/holiday secret.jpg"),
    )
    .unwrap();
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        tidydrive::auth::set_family(
            &conn,
            "Asha",
            &["Kids/Asha".to_string()],
            "asha's own password",
        )
        .unwrap();
    }
    let owner = server.login();
    server.scan(&owner);
    let both = pairs(&place, &owner, &server, "Kids/Asha/holiday");
    assert_eq!(both.len(), 2, "{both:?}");
    let ask = json!({"ask": {"kind": "members", "members": both}}).to_string();

    let asha = family_login(&server, "Asha", "asha's own password");
    let r = server.post("/api/cleanup/plan", &asha, &ask);
    let body = String::from_utf8_lossy(&r.body).into_owned();
    assert!(
        body.contains("two names of the same file"),
        "[{}] {body}",
        r.code
    );
    assert!(!body.contains("Owner"), "{body}");
    assert!(body.contains("outside your folders"), "{body}");
    let history = String::from_utf8_lossy(&server.get("/api/history", &asha).body).into_owned();
    assert!(!history.contains("Owner"), "{history}");

    let r = server.post("/api/cleanup/plan", &owner, &ask);
    let body = String::from_utf8_lossy(&r.body).into_owned();
    assert!(
        body.contains("Owner/Private/holiday secret.jpg"),
        "the owner sees it all: {body}"
    );
}

/// Panel finding (stage 0): the gather source check lived in the web route only. The engine
/// itself refuses a family member a source outside their own and the shared folders.
#[test]
fn the_engine_refuses_family_a_gather_from_a_folder_they_may_not_see() {
    let (place, server, config, owner) = album_twins();
    place.put("Owner/Old/diary.txt", &noise(4400, 3000));
    server.scan(&owner);
    let r = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": dir_id(&config, "Kids/Asha"), "main": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let (engine, _clock) = engine(&config);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let (old, mine) = (dir_id(&config, "Owner/Old"), dir_id(&config, "Kids/Asha"));
    let refused = engine
        .plan_gather(&conn, &family(&["Kids/Asha"]), old, mine)
        .expect_err("family may not copy from Owner/Old");
    let words = format!("{refused:#}");
    assert!(!words.contains("Owner"), "{words}");
    engine
        .plan_gather(&conn, &tidydrive::safe::Who::Owner, old, mine)
        .expect("the owner may");
}

/// Stage 1 panel (security 1): the proof of a folder on the way to someone's own lists only the
/// Safe Bin batches, files and bytes inside what that person may see, never other people's.
/// (Backlog 18, deploy 2: a delete takes its rows out of the index at once; here that step fails,
/// as after a very big delete, so the rows stay until the pass and say where their files are.)
#[test]
fn the_proof_of_a_folder_lists_only_safe_bin_items_the_person_may_see() {
    // The rows stay until the pass, as after a very big delete; and as after any other one,
    // whose rows go with it.
    for normal in [false, true] {
        proof_lists(normal);
    }
}

fn proof_lists(normal: bool) {
    let (place, server, config, owner) = album_twins_with(&[(
        "TIDYDRIVE_FAILSTEP",
        if normal { "none:1" } else { "bin_rows:1+" }.into(),
    )]);
    place.put("Kids/Ravi/diary/salary.xlsx", &noise(4300, 3000));
    place.put("Kids/Ravi/diary/b.xlsx", &noise(4100, 3000));
    server.scan(&owner);
    for main in ["Owner/Private", "Kids/Asha"] {
        let r = server.post(
            "/api/main/set",
            &owner,
            &json!({"dir": dir_id(&config, main), "main": true}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    }
    // The owner bins a folder of their own below Kids, as one item of 2 files.
    let plan = server.post(
        "/api/cleanup/plan",
        &owner,
        &json!({"ask": {"kind": "folder", "dir": dir_id(&config, "Kids/Ravi/diary")}, "days": 30})
            .to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    // The owner bins Asha's copy (its kept one is out of her sight).
    let mine = pairs(&place, &owner, &server, "Kids/Asha/holiday.jpg");
    let ask = json!({"ask": {"kind": "members", "members": mine}}).to_string();
    let asha = family_login(&server, "Asha", "asha's own password");
    let plan = server.post("/api/cleanup/plan", &owner, &ask).json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let neha = family_login(&server, "Neha", "neha's own password");
    let kids = dir_id(&config, "Kids");
    let bin_of = |cookie: &str| {
        let p = server.get(&format!("/api/tree/{kids}/proof"), cookie);
        assert_eq!(p.code, 200, "{}", String::from_utf8_lossy(&p.body));
        let v = p.json();
        let rows = v["bin"].as_array().cloned().unwrap_or_default();
        let files: i64 = rows.iter().map(|r| r["files"].as_i64().unwrap()).sum();
        let bytes: i64 = rows.iter().map(|r| r["bytes"].as_i64().unwrap()).sum();
        (rows.len(), files, bytes)
    };
    if normal {
        // Its rows went with the delete, and the proof goes by the rows: it names nothing, and
        // the Safe Bin page has what each may see.
        for who in [&owner, &asha, &neha] {
            assert_eq!(bin_of(who), (0, 0, 0));
        }
        return;
    }
    assert_eq!(bin_of(&owner), (2, 3, 9000), "the owner sees every batch");
    assert_eq!(bin_of(&asha), (1, 1, 3000), "Asha sees only her own");
    assert_eq!(
        bin_of(&neha),
        (1, 1, 3000),
        "a viewer of Kids/Asha sees only that"
    );
}

/// Stage 1 panel round 2 (UI 1): "Put back N files" on the proof of one folder puts back only
/// what of the batch is in that folder, the N it shows; the rest of the move stays in the Safe Bin.
/// (Backlog 18, deploy 2: a delete takes its rows out of the index at once; here that step fails,
/// as after a very big delete, so the rows stay until the pass and say where their files are.)
#[test]
fn put_back_from_a_folder_proof_returns_only_that_folder() {
    // The rows stay until the pass, as after a very big delete; and as after any other one,
    // whose rows go with it.
    for normal in [false, true] {
        only_that_folder(normal);
    }
}

fn only_that_folder(normal: bool) {
    let (place, server, config, owner) = album_twins_with(&[(
        "TIDYDRIVE_FAILSTEP",
        if normal { "none:1" } else { "bin_rows:1+" }.into(),
    )]);
    // Two folders that each hold something of their own, so their copies are found file by file.
    for (folder, seed) in [("More", 4600), ("Other", 4700)] {
        for i in 0..2 {
            place.put(
                &format!("Kids/Asha/{folder}/{i}.jpg"),
                &noise(4000 + i, 3000),
            );
        }
        place.put(&format!("Kids/Asha/{folder}/own.txt"), &noise(seed, 3000));
    }
    server.scan(&owner);
    let mut members = pairs(&place, &owner, &server, "Kids/Asha/More/");
    members.extend(pairs(&place, &owner, &server, "Kids/Asha/Other/"));
    assert_eq!(members.len(), 4, "{members:?}");
    let plan = server
        .post(
            "/api/cleanup/plan",
            &owner,
            &json!({"ask": {"kind": "members", "members": members}}).to_string(),
        )
        .json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let more = dir_id(&config, "Kids/Asha/More");
    let proof = server
        .get(&format!("/api/tree/{more}/proof"), &owner)
        .json();
    let all = server.get("/api/safebin", &owner).json();
    let bin = if normal {
        assert!(proof["bin"].is_null(), "{proof}");
        &all["items"]
    } else {
        assert_eq!(proof["bin"][0]["files"], 2, "{proof}");
        &proof["bin"]
    };
    let bin = bin.as_array().unwrap();
    assert!(normal || bin.len() == 1, "{proof}");
    let back = server.post(
        "/api/safebin/put-back",
        &owner,
        &json!({"batch": bin[0]["batch"], "dir": more}).to_string(),
    );
    assert_eq!(back.code, 200, "{}", String::from_utf8_lossy(&back.body));
    let text = back.json()["text"].as_str().unwrap().to_string();
    assert!(text.starts_with("Put back 2 files."), "{text}");
    for i in 0..2 {
        assert!(
            place
                .root()
                .join(format!("Kids/Asha/More/{i}.jpg"))
                .exists()
        );
        assert!(
            !place
                .root()
                .join(format!("Kids/Asha/Other/{i}.jpg"))
                .exists(),
            "the rest of the move stays in the Safe Bin"
        );
    }
    // A family member: a folder not shown to her answers as one that is not there, with
    // nothing written to History; a folder on the way to her own works.
    let asha = family_login(&server, "Asha", "asha's own password");
    let history_before = server.get("/api/history", &owner).body.len();
    for hidden in ["Owner", "Owner/Old", "Owner/Private"] {
        let r = server.post(
            "/api/safebin/put-back",
            &asha,
            &json!({"batch": bin[0]["batch"], "dir": dir_id(&config, hidden)}).to_string(),
        );
        assert_eq!(
            r.code,
            404,
            "{hidden}: {}",
            String::from_utf8_lossy(&r.body)
        );
        assert!(
            String::from_utf8_lossy(&r.body).contains("This folder is not in the list any more."),
            "{hidden}"
        );
    }
    assert_eq!(
        server.get("/api/history", &owner).body.len(),
        history_before
    );
    let r = server.post(
        "/api/safebin/put-back",
        &asha,
        &json!({"batch": bin[0]["batch"], "dir": dir_id(&config, "Kids")}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    for i in 0..2 {
        assert!(
            place
                .root()
                .join(format!("Kids/Asha/Other/{i}.jpg"))
                .exists()
        );
    }
    // A folder of another root, or one not in the index, is refused.
    let r = server.post(
        "/api/safebin/put-back",
        &owner,
        &json!({"batch": bin[0]["batch"], "dir": 999_999}).to_string(),
    );
    assert_eq!(r.code, 404, "{}", String::from_utf8_lossy(&r.body));
}

/// Stage 2a ruling 2: the safety line counts what each person may see. The owner and a viewer
/// of everything get the whole Safe Bin; a family member and a viewer of some folders get only
/// the items inside their folders, by the rule the proof of a folder uses.
#[test]
fn the_safety_line_counts_what_each_person_may_see() {
    let (place, server, config, owner) = album_twins();
    place.put("Kids/Ravi/diary/salary.xlsx", &noise(4300, 3000));
    place.put("Kids/Ravi/diary/b.xlsx", &noise(4100, 3000));
    {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        tidydrive::auth::set_person(
            &conn,
            "Joel",
            tidydrive::auth::Role::Viewer,
            &[],
            Some("joel's own password"),
        )
        .unwrap();
    }
    server.scan(&owner);
    for main in ["Owner/Private", "Kids/Asha"] {
        let r = server.post(
            "/api/main/set",
            &owner,
            &json!({"dir": dir_id(&config, main), "main": true}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    }
    // The owner bins 2 files outside Asha's folders.
    let plan = server
        .post(
            "/api/cleanup/plan",
            &owner,
            &json!({"ask": {"kind": "folder", "dir": dir_id(&config, "Kids/Ravi/diary")}, "days": 30})
                .to_string(),
        )
        .json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    // The owner bins Asha's copy (its kept one is out of her sight): 1 file of 3,000 bytes.
    let mine = pairs(&place, &owner, &server, "Kids/Asha/holiday.jpg");
    let asha = family_login(&server, "Asha", "asha's own password");
    let plan = server
        .post(
            "/api/cleanup/plan",
            &owner,
            &json!({"ask": {"kind": "members", "members": mine}}).to_string(),
        )
        .json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let neha = family_login(&server, "Neha", "neha's own password");
    let joel = family_login(&server, "Joel", "joel's own password");
    let line = |cookie: &str| {
        let a = server.get("/api/safety-line", cookie);
        assert_eq!(a.code, 200, "{}", String::from_utf8_lossy(&a.body));
        let a = a.json();
        let b = server.get("/api/safebin", cookie).json()["line"].clone();
        assert_eq!(a, b, "both answers give the same line");
        (
            a["items"].as_i64().unwrap(),
            a["files"].as_i64().unwrap(),
            a["bytes"].as_i64().unwrap(),
            a["on_disk_items"].as_i64().unwrap(),
            a["next_purge"].is_null(),
        )
    };
    assert_eq!(
        line(&owner),
        (3, 3, 9000, 3, false),
        "the owner sees everything"
    );
    assert_eq!(
        line(&joel),
        (3, 3, 9000, 3, false),
        "a viewer of everything too"
    );
    assert_eq!(
        line(&asha),
        (1, 1, 3000, 1, false),
        "Asha sees only her own"
    );
    assert_eq!(
        line(&neha),
        (1, 1, 3000, 1, false),
        "a viewer of Kids/Asha only that"
    );
}

/// Stage 1 carry (security r2 #2): the proof's Safe Bin list for a shared folder and for a
/// viewer of everything. Everyone who may see the shared folder sees its batch; the viewer of
/// everything sees every batch, as the owner does. Pins `Seen::inside` here, not `may_touch`.
/// (Backlog 18, deploy 2: a delete takes its rows out of the index at once; here that step fails,
/// as after a very big delete, so the rows stay until the pass and say where their files are.)
#[test]
fn the_proof_lists_shared_folder_batches_to_everyone_and_all_batches_to_a_viewer_of_everything() {
    // The rows stay until the pass, as after a very big delete; and as after any other one,
    // whose rows go with it.
    for normal in [false, true] {
        shared_batches(normal);
    }
}

fn shared_batches(normal: bool) {
    let (place, server, config, owner) = album_twins_with(&[(
        "TIDYDRIVE_FAILSTEP",
        if normal { "none:1" } else { "bin_rows:1+" }.into(),
    )]);
    place.put("Shared/s.jpg", &noise(4000, 3000));
    place.put("Kids/Ravi/diary/salary.xlsx", &noise(4300, 3000));
    {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        tidydrive::db::set_setting(&conn, "shared_folders", r#"["Shared"]"#).unwrap();
        tidydrive::auth::set_person(
            &conn,
            "Joel",
            tidydrive::auth::Role::Viewer,
            &[],
            Some("joel's own password"),
        )
        .unwrap();
    }
    server.scan(&owner);
    let r = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": dir_id(&config, "Owner/Private"), "main": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let mut members = pairs(&place, &owner, &server, "Shared/s.jpg");
    members.extend(pairs(
        &place,
        &owner,
        &server,
        "Kids/Ravi/diary/salary.xlsx",
    ));
    assert_eq!(members.len(), 2, "{members:?}");
    let plan = server
        .post(
            "/api/cleanup/plan",
            &owner,
            &json!({"ask": {"kind": "members", "members": members}}).to_string(),
        )
        .json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let asha = family_login(&server, "Asha", "asha's own password");
    let neha = family_login(&server, "Neha", "neha's own password");
    let joel = family_login(&server, "Joel", "joel's own password");
    let files_in = |cookie: &str, folder: &str| -> i64 {
        let d = dir_id(&config, folder);
        let p = server.get(&format!("/api/tree/{d}/proof"), cookie);
        if p.code == 404 {
            return -1;
        }
        assert_eq!(p.code, 200, "{}", String::from_utf8_lossy(&p.body));
        p.json()["bin"]
            .as_array()
            .map(|rows| rows.iter().map(|r| r["files"].as_i64().unwrap()).sum())
            .unwrap_or(0)
    };
    // When its rows went with the delete, the proof names nothing to anyone.
    let shown = if normal { 0 } else { 1 };
    for (who, cookie) in [
        ("owner", &owner),
        ("Asha", &asha),
        ("Neha", &neha),
        ("Joel", &joel),
    ] {
        assert_eq!(
            files_in(cookie, "Shared"),
            shown,
            "{who}: the shared folder's batch"
        );
    }
    assert_eq!(
        files_in(&owner, "Kids"),
        shown,
        "the owner sees the batch below Kids"
    );
    assert_eq!(
        files_in(&joel, "Kids"),
        shown,
        "so does a viewer of everything"
    );
    assert_eq!(files_in(&asha, "Kids"), 0, "Asha does not see Ravi's");
    assert_eq!(files_in(&neha, "Kids"), 0, "nor does a viewer of Kids/Asha");
}

/// Planning ruling 2a-I: Safe Bin rows go by what the person may see, the rule of the line
/// above them, so the rows always add up to the line; acting goes by the person's own folders,
/// and viewers never act.
#[test]
fn safe_bin_rows_add_up_to_the_line_and_only_own_rows_can_be_acted_on() {
    let (place, server, config, owner) = album_twins();
    place.put("Shared/s.jpg", &noise(4000, 3000));
    place.put("Kids/Ravi/diary/salary.xlsx", &noise(4300, 3000));
    {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        tidydrive::db::set_setting(&conn, "shared_folders", r#"["Shared"]"#).unwrap();
        tidydrive::auth::set_person(
            &conn,
            "Joel",
            tidydrive::auth::Role::Viewer,
            &[],
            Some("joel's own password"),
        )
        .unwrap();
    }
    server.scan(&owner);
    for main in ["Owner/Private", "Kids/Asha"] {
        let r = server.post(
            "/api/main/set",
            &owner,
            &json!({"dir": dir_id(&config, main), "main": true}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    }
    // The owner bins one file in the shared folder and one of Ravi's.
    let mut members = pairs(&place, &owner, &server, "Shared/s.jpg");
    members.extend(pairs(
        &place,
        &owner,
        &server,
        "Kids/Ravi/diary/salary.xlsx",
    ));
    let plan = server
        .post(
            "/api/cleanup/plan",
            &owner,
            &json!({"ask": {"kind": "members", "members": members}}).to_string(),
        )
        .json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    // The owner bins Asha's copy (its kept one is out of her sight).
    let mine = pairs(&place, &owner, &server, "Kids/Asha/holiday.jpg");
    let asha = family_login(&server, "Asha", "asha's own password");
    let plan = server
        .post(
            "/api/cleanup/plan",
            &owner,
            &json!({"ask": {"kind": "members", "members": mine}}).to_string(),
        )
        .json();
    let run = server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let neha = family_login(&server, "Neha", "neha's own password");
    let joel = family_login(&server, "Joel", "joel's own password");
    // (rows, rows one may act on, sorted paths) and the rows add up to the line.
    let rows = |cookie: &str| {
        let page = server.get("/api/safebin?only=in_bin", cookie);
        assert_eq!(page.code, 200, "{}", String::from_utf8_lossy(&page.body));
        let page = page.json();
        let items = page["items"].as_array().unwrap().clone();
        let line = &page["line"];
        let files: i64 = items.iter().map(|i| i["files"].as_i64().unwrap()).sum();
        let bytes: i64 = items.iter().map(|i| i["bytes"].as_i64().unwrap()).sum();
        assert_eq!(
            items.len() as i64,
            line["items"].as_i64().unwrap(),
            "{page}"
        );
        assert_eq!(files, line["files"].as_i64().unwrap(), "{page}");
        assert_eq!(bytes, line["bytes"].as_i64().unwrap(), "{page}");
        let mut paths: Vec<String> = items
            .iter()
            .map(|i| i["path"].as_str().unwrap().to_string())
            .collect();
        paths.sort();
        let acts: Vec<String> = items
            .iter()
            .filter(|i| i["canAct"] == true)
            .map(|i| i["path"].as_str().unwrap().to_string())
            .collect();
        (paths, acts)
    };
    let all = vec![
        "Kids/Asha/holiday.jpg".to_string(),
        "Kids/Ravi/diary/salary.xlsx".to_string(),
        "Shared/s.jpg".to_string(),
    ];
    let (seen, acts) = rows(&owner);
    assert_eq!(
        (seen, acts.len()),
        (all.clone(), 3),
        "the owner sees and acts on all"
    );
    let (seen, acts) = rows(&joel);
    assert_eq!(
        (seen, acts.len()),
        (all.clone(), 0),
        "a viewer of everything only looks"
    );
    let theirs = vec![
        "Kids/Asha/holiday.jpg".to_string(),
        "Shared/s.jpg".to_string(),
    ];
    let (seen, acts) = rows(&asha);
    assert_eq!(
        seen, theirs,
        "Asha sees her own and the shared one, not Ravi's"
    );
    assert_eq!(acts, ["Kids/Asha/holiday.jpg"], "Asha acts only on her own");
    let (seen, acts) = rows(&neha);
    assert_eq!(
        (seen, acts.len()),
        (theirs, 0),
        "a viewer of some folders only looks"
    );
    // The server refuses an act on a row that is only shown.
    let shared_row = server.get("/api/safebin?only=in_bin", &asha).json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["path"] == "Shared/s.jpg")
        .unwrap()
        .clone();
    let r = server.post(
        "/api/safebin/put-back",
        &asha,
        &json!({"batch": shared_row["batch"], "n": shared_row["n"]}).to_string(),
    );
    assert!(
        r.code >= 400,
        "{} {}",
        r.code,
        String::from_utf8_lossy(&r.body)
    );
    assert!(!place.root().join("Shared/s.jpg").exists());
}
