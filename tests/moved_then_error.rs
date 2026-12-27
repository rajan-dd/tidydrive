//! A thing that is in a Safe Bin counts as moved, also when the error comes after its rename (a
//! folder that cannot be saved, a manifest that takes no more lines): the words, the figures,
//! History and Undo all say that it went. Made-up names only (file 13).

#[path = "common/bench.rs"]
mod bench_kit;
mod common;
#[path = "common/drives.rs"]
mod drive_kit;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

fn in_archive(rel: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(rel.as_bytes())})
}

/// Deletes these things by Plan and press, and gives the answer.
fn delete(server: &Server, owner: &str, things: Vec<Value>) -> Value {
    let ask = json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string();
    let plan = server.post("/api/cleanup/plan", owner, &ask);
    assert_eq!(plan.code, 200, "{}", text(&plan));
    let plan = plan.json();
    let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string();
    let r = server.post("/api/cleanup/run", owner, &run);
    assert_eq!(r.code, 200, "{}", text(&r));
    r.json()
}

fn moved_line(server: &Server, owner: &str) -> Value {
    let all = server.get("/api/history", owner).json()["lines"].clone();
    let mut all = all.as_array().unwrap().iter();
    all.find(|l| l["kind"] == "moved")
        .expect("a moved line")
        .clone()
}

fn archive(step: &str) -> (Place, Server, String) {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 1000));
    place.put("Photos/b.jpg", &noise(2, 1000));
    place.put("Photos/c.jpg", &noise(3, 1000));
    let env = [("TIDYDRIVE_FAILSTEP", step.to_string())];
    let (server, _config) = serve_env(&place, "data", "", &safety_extra(""), &env);
    let owner = server.login();
    server.scan(&owner);
    (place, server, owner)
}

#[test]
fn a_delete_whose_error_came_after_the_move_says_that_it_moved() {
    for step in ["rename_sync:1", "bin_moved_line:1"] {
        let (place, server, owner) = archive(step);
        let job = delete(&server, &owner, vec![in_archive("Photos/a.jpg")]);
        assert!(!exists(&place, "Photos/a.jpg"), "{step}: it is in the bin");
        let line = moved_line(&server, &owner);
        let said = line["text"].as_str().unwrap();
        assert!(said.contains("moved 1 file"), "{step}: {said}");
        assert!(!said.contains("Nothing was moved"), "{step}: {said}");
        assert!(!said.contains("the rename failed"), "{step}: {said}");
        assert_eq!(line["detail"]["files"], 1, "{line}");
        assert_eq!(line["detail"]["items"][0]["path"], "Photos/a.jpg", "{line}");
        assert!(job.to_string().contains(said), "{step}: {job}");
    }
}

/// What went counts, and what came after it stayed.
#[test]
fn the_things_after_it_stay_and_are_counted() {
    let (place, server, owner) = archive("rename_sync:2");
    let all = ["a", "b", "c"].map(|n| in_archive(&format!("Photos/{n}.jpg")));
    delete(&server, &owner, all.to_vec());
    let left = ["a", "b", "c"].map(|n| exists(&place, &format!("Photos/{n}.jpg")));
    assert_eq!(left.iter().filter(|x| **x).count(), 1);
    let line = moved_line(&server, &owner);
    let said = line["text"].as_str().unwrap();
    assert!(said.contains("moved 2 files"), "{said}");
    assert!(said.contains("1 thing stayed where it was"), "{said}");
    // It can all be put back.
    let batch = line["batch"].as_str().unwrap();
    for n in 0..2 {
        let body = json!({"batch": batch, "n": n}).to_string();
        let r = server.post("/api/safebin/put-back", &owner, &body);
        assert_eq!(r.code, 200, "{}", text(&r));
    }
    assert!(
        ["a", "b", "c"]
            .iter()
            .all(|n| exists(&place, &format!("Photos/{n}.jpg")))
    );
}

/// The Undo of a copy whose one thing went is done, not "in part".
#[test]
fn an_undo_whose_error_came_after_the_move_is_the_whole_undo() {
    let (place, server, owner) = archive("rename_sync:1");
    let ask = json!({"action": "new_file", "to": in_archive("Photos"), "name": hex_of(b"n.txt")});
    let plan = server
        .post("/api/files/plan", &owner, &ask.to_string())
        .json();
    let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true}).to_string();
    let r = server.post("/api/files/run", &owner, &run);
    assert_eq!(r.code, 200, "{}", text(&r));
    let all = server.get("/api/history", &owner).json();
    let seq = all["lines"][0]["seq"].clone();
    let r = server.post("/api/files/undo", &owner, &json!({"seq": seq}).to_string());
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(!exists(&place, "Photos/n.txt"));
    assert!(text(&r).contains("Undone: "), "{}", text(&r));
    let line = moved_line(&server, &owner);
    assert_eq!(line["detail"]["undo"], true, "{line}");
}

/// A merge says that the Safe Bin move was begun, and its Undo brings back what went.
#[test]
fn a_merge_whose_error_came_after_a_move_says_so_and_can_be_undone() {
    let place = Place::new();
    place.put("Keep/x.txt", &noise(1, 1000));
    for i in 0..3 {
        place.put(&format!("Other/f{i}.bin"), &noise(100 + i, 2000));
    }
    let env = [("TIDYDRIVE_FAILSTEP", "rename_sync:2".to_string())];
    let (server, _config) = serve_root(&place, "", &safety_extra(""), &env);
    let owner = server.login();
    server.scan(&owner);
    let top = server.get("/api/tree/0", &owner).json();
    let id_of = |name: &str| {
        let mut dirs = top["children"].as_array().unwrap().iter();
        let d = dirs.find(|d| d["name"] == name);
        d.unwrap_or_else(|| panic!("{top}"))["id"].clone()
    };
    let keep = id_of("Keep");
    let set = json!({"dir": keep, "main": true}).to_string();
    assert_eq!(server.post("/api/main/set", &owner, &set).code, 200);
    let ask =
        json!({"kind": "merge", "dir": keep, "other": id_of("Other"), "name": "Both", "days": 30});
    let plan = server
        .post("/api/copy/plan", &owner, &ask.to_string())
        .json();
    let run = json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string();
    let r = server.post("/api/copy/run", &owner, &run);
    assert_eq!(r.code, 200, "{}", text(&r));
    let id = plan["id"].as_i64().unwrap();
    let job = server.wait_for(&owner, &format!("/api/copy/jobs/{id}"), |j| {
        matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
    });
    let left = (0..3)
        .filter(|i| exists(&place, &format!("Other/f{i}.bin")))
        .count();
    assert_eq!(left, 1, "{job}");
    let said = job["message"].as_str().unwrap();
    assert!(!said.contains("Nothing was removed"), "{said}");
    assert!(
        said.contains("2 files of Other went there before that"),
        "{said}"
    );
    let r = server.post("/api/copy/undo", &owner, &json!({"id": id}).to_string());
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!((0..3).all(|i| exists(&place, &format!("Other/f{i}.bin"))));
}
