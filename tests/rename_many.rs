//! T1b, Rename many (file 17 section 7, "T4 and T1b"): one action in the engine, checked whole
//! before the first rename, all or nothing as far as the disk allows, one History line and one
//! Undo; a chain (1 to 2, 2 to 3) is done in an order that never needs a name still taken; a ring
//! (a to b, b to a) is refused in plain words; no temporary names; a rename that fails part-way is
//! written down and what was done can be undone. Made-up names only (file 13).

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

fn place() -> Place {
    let place = Place::new();
    place.put("Album/a.jpg", &noise(1, 1000));
    place.put("Album/b.jpg", &noise(2, 1100));
    place.put("Album/c.jpg", &noise(3, 1200));
    place.put("Album/1.jpg", &noise(4, 1300));
    place.put("Album/2.jpg", &noise(5, 1400));
    place.put("Album/Day/0.jpg", &noise(6, 1500));
    place.put("Other/x.jpg", &noise(7, 1600));
    place
}

fn up(env: &[(&str, String)]) -> (Place, Server, String) {
    let place = place();
    let (server, _config) = serve_env(&place, "data", "", &safety_extra(""), env);
    let owner = server.login();
    server.scan(&owner);
    (place, server, owner)
}

/// The Plan of renaming `pairs` (old path, new name), as the page asks it.
fn plan(server: &Server, cookie: &str, pairs: &[(&str, &str)]) -> Value {
    let req = json!({
        "action": "rename_many",
        "things": pairs.iter().map(|(p, _)| rel(p)).collect::<Vec<_>>(),
        "names": pairs.iter().map(|(_, n)| hex_of(n.as_bytes())).collect::<Vec<_>>(),
    });
    let got = server.post("/api/files/plan", cookie, &req.to_string());
    assert_eq!(got.code, 200, "{}", String::from_utf8_lossy(&got.body));
    got.json()
}

fn run(server: &Server, cookie: &str, plan: &Value) -> Reply {
    server.post(
        "/api/files/run",
        cookie,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    )
}

fn lines(server: &Server, cookie: &str) -> Vec<Value> {
    server.get("/api/history", cookie).json()["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["kind"] == "renamed_to")
        .cloned()
        .collect()
}

fn content(place: &Place, path: &str) -> Vec<u8> {
    std::fs::read(place.root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// One action: three names, one History line, one Undo that puts every name back.
#[test]
fn rename_many_is_one_action_with_one_history_line_and_one_undo() {
    let (place, server, owner) = up(&[]);
    let p = plan(
        &server,
        &owner,
        &[
            ("Album/a.jpg", "Beach 1.jpg"),
            ("Album/b.jpg", "Beach 2.jpg"),
            ("Album/Day", "Day one"),
        ],
    );
    assert_eq!(p["problem"], "", "{p}");
    assert_eq!(p["button"], "Rename 3 things", "{p}");
    let ran = run(&server, &owner, &p);
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    assert_eq!(content(&place, "Album/Beach 1.jpg"), noise(1, 1000));
    assert_eq!(content(&place, "Album/Beach 2.jpg"), noise(2, 1100));
    assert_eq!(content(&place, "Album/Day one/0.jpg"), noise(6, 1500));
    let l = lines(&server, &owner);
    assert_eq!(l.len(), 1, "one History line: {l:?}");
    let text = l[0]["text"].as_str().unwrap();
    assert!(text.contains("renamed 3 things in Album"), "{text}");
    assert_eq!(l[0]["undo"]["can"], true, "{}", l[0]);
    let undo = server.post(
        "/api/files/undo",
        &owner,
        &json!({"seq": l[0]["undo"]["seq"]}).to_string(),
    );
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert_eq!(content(&place, "Album/a.jpg"), noise(1, 1000));
    assert_eq!(content(&place, "Album/b.jpg"), noise(2, 1100));
    assert_eq!(content(&place, "Album/Day/0.jpg"), noise(6, 1500));
    assert!(!place.root().join("Album/Beach 1.jpg").exists());
}

/// A chain (1 to 2, 2 to 3): done in an order that never needs a name still taken, with no
/// temporary name; every file keeps its content under its new name. Undo runs the chain back.
#[test]
fn a_chain_is_done_in_an_order_that_never_needs_a_name_still_taken() {
    let (place, server, owner) = up(&[]);
    let p = plan(
        &server,
        &owner,
        &[("Album/1.jpg", "2.jpg"), ("Album/2.jpg", "3.jpg")],
    );
    assert_eq!(p["problem"], "", "{p}");
    let ran = run(&server, &owner, &p);
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    assert_eq!(content(&place, "Album/2.jpg"), noise(4, 1300));
    assert_eq!(content(&place, "Album/3.jpg"), noise(5, 1400));
    assert!(!place.root().join("Album/1.jpg").exists());
    let names: Vec<String> = std::fs::read_dir(place.root().join("Album"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names.iter().all(|n| !n.starts_with(".tidydrive")),
        "no temporary name: {names:?}"
    );
    let l = lines(&server, &owner);
    let undo = server.post(
        "/api/files/undo",
        &owner,
        &json!({"seq": l[0]["undo"]["seq"]}).to_string(),
    );
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert_eq!(content(&place, "Album/1.jpg"), noise(4, 1300));
    assert_eq!(content(&place, "Album/2.jpg"), noise(5, 1400));
    assert!(!place.root().join("Album/3.jpg").exists());
}

/// A ring (a to b, b to a) needs a temporary name, which TidyDrive never uses: refused in plain
/// words, and nothing changes.
#[test]
fn a_ring_is_refused_in_plain_words() {
    let (place, server, owner) = up(&[]);
    let p = plan(
        &server,
        &owner,
        &[("Album/a.jpg", "b.jpg"), ("Album/b.jpg", "a.jpg")],
    );
    let problem = p["problem"].as_str().unwrap_or_default().to_string();
    assert!(problem.contains("go round in a ring"), "{p}");
    assert!(problem.contains("Nothing was changed"), "{p}");
    let ran = run(&server, &owner, &p);
    assert_ne!(ran.code, 200);
    assert_eq!(content(&place, "Album/a.jpg"), noise(1, 1000));
    assert_eq!(content(&place, "Album/b.jpg"), noise(2, 1100));
}

/// Checked whole before the first rename: a new name taken by a thing that is not renamed (in
/// any capitals), two things given one new name, or a name that cannot be used refuses the whole
/// action, and nothing changes.
#[test]
fn every_name_is_checked_before_the_first_rename() {
    let (place, server, owner) = up(&[]);
    for (pairs, words) in [
        (
            vec![("Album/a.jpg", "Beach.jpg"), ("Album/b.jpg", "C.JPG")],
            "is there already",
        ),
        (
            vec![("Album/a.jpg", "Same.jpg"), ("Album/b.jpg", "same.jpg")],
            "the same new name",
        ),
        (
            vec![("Album/a.jpg", "Beach.jpg"), ("Album/b.jpg", "a/b.jpg")],
            "slash",
        ),
    ] {
        let req = json!({
            "action": "rename_many",
            "things": pairs.iter().map(|(p, _)| rel(p)).collect::<Vec<_>>(),
            "names": pairs.iter().map(|(_, n)| hex_of(n.as_bytes())).collect::<Vec<_>>(),
        });
        let got = server.post("/api/files/plan", &owner, &req.to_string());
        let said = String::from_utf8_lossy(&got.body).into_owned();
        assert!(said.contains(words), "{words}: {said}");
        assert!(place.root().join("Album/a.jpg").is_file());
        assert!(!place.root().join("Album/Beach.jpg").exists());
    }
    // Things of more than one folder are refused too: the page renames in one folder.
    let req = json!({
        "action": "rename_many",
        "things": [rel("Album/a.jpg"), rel("Other/x.jpg")],
        "names": [hex_of(b"p.jpg"), hex_of(b"q.jpg")],
    });
    let got = server.post("/api/files/plan", &owner, &req.to_string());
    assert!(
        String::from_utf8_lossy(&got.body).contains("one folder"),
        "{}",
        String::from_utf8_lossy(&got.body)
    );
}

/// A rename that fails part-way (the test build plays the second rename failing): what was done
/// is written down in one History line that says so, and its Undo puts it back.
#[test]
fn a_rename_that_fails_part_way_is_written_down_and_can_be_undone() {
    let (place, server, owner) = up(&[("TIDYDRIVE_FAILSTEP", "files_rename_many:2".into())]);
    let p = plan(
        &server,
        &owner,
        &[
            ("Album/a.jpg", "Beach 1.jpg"),
            ("Album/b.jpg", "Beach 2.jpg"),
            ("Album/c.jpg", "Beach 3.jpg"),
        ],
    );
    let ran = run(&server, &owner, &p);
    assert_eq!(ran.code, 409, "{}", String::from_utf8_lossy(&ran.body));
    let said = String::from_utf8_lossy(&ran.body).into_owned();
    assert!(said.contains("1 of 3 things renamed"), "{said}");
    assert_eq!(content(&place, "Album/Beach 1.jpg"), noise(1, 1000));
    assert!(place.root().join("Album/b.jpg").is_file());
    assert!(place.root().join("Album/c.jpg").is_file());
    let l = lines(&server, &owner);
    assert_eq!(l.len(), 1, "{l:?}");
    assert_eq!(l[0]["undo"]["can"], true, "{}", l[0]);
    let undo = server.post(
        "/api/files/undo",
        &owner,
        &json!({"seq": l[0]["undo"]["seq"]}).to_string(),
    );
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert_eq!(content(&place, "Album/a.jpg"), noise(1, 1000));
    assert!(!place.root().join("Album/Beach 1.jpg").exists());
}
