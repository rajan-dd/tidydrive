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

#[test]
fn owner_and_family_through_the_server() {
    let place = Place::new();
    for i in 0..3 {
        place.put(&format!("Home/{i}.bin"), &noise(3000 + i, 4000));
        place.put(&format!("Kids/Asha/{i}.bin"), &noise(3000 + i, 4000));
        place.put(&format!("Work/{i}.bin"), &noise(3100 + i, 4000));
        place.put(&format!("Work copy/{i}.bin"), &noise(3100 + i, 4000));
    }
    place.put("Kids/Asha/only.bin", &noise(3200, 4000));
    place.put("Work/only here.bin", &noise(3201, 4000));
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
    // In her own folder she may clean up and put back.
    let mine = pairs(&place, &owner, &server, "Kids/Asha/1.bin");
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
