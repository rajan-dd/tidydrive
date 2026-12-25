//! Planning AX 3(a) (safety review of group 2, SHOULD 3(a)): a rename can answer an error after
//! it was done, when the folder sync after it fails. The thing is then at its new name and not
//! at its old one: that is the rename done, and it is written as done, with its records. One
//! helper (`disk::rename_new_known`) for the instant move, the instant rename and Rename many;
//! the move job has its own test in move_job_web.rs. A copy's naming is known too, but such a copy
//! is not finished (ruling CY 2, which narrowed AX 3(b)): unsaved.rs, drive_jobs.rs. Made-up names
//! only (file 13).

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

fn planted() -> Place {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 100));
    place.put("Photos/b.jpg", &noise(2, 100));
    place.put("Photos/Trip/c.jpg", &noise(3, 100));
    place.put("Keep/notes.txt", &noise(5, 100));
    place
}

fn act(server: &Server, owner: &str, body: Value) -> Value {
    let plan = server.post("/api/files/plan", owner, &body.to_string());
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let ran = server.post(
        "/api/files/run",
        owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    ran.json()
}

fn last_line(config: &tidydrive::config::Config) -> (String, String, usize) {
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let (kind, text, detail): (String, String, String) = conn
        .query_row(
            "SELECT kind,text,detail FROM history ORDER BY seq DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    let d: Value = serde_json::from_str(&detail).unwrap();
    (kind, text, d["items"].as_array().map_or(0, Vec::len))
}

fn served(step: &str) -> (Place, Server, tidydrive::config::Config, String) {
    let place = planted();
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILSTEP", format!("{step}_sync:1"))],
    );
    let owner = server.login();
    server.scan(&owner);
    (place, server, config, owner)
}

#[test]
fn an_instant_move_whose_sync_fails_after_the_rename_is_a_move() {
    let (place, server, config, owner) = served("files_move");
    let r = act(
        &server,
        &owner,
        json!({"action": "move", "things": [rel("Photos/a.jpg")], "to": rel("Keep")}),
    );
    assert_eq!(r["ok"], true, "{r}");
    assert!(place.root().join("Keep/a.jpg").exists());
    let (kind, text, items) = last_line(&config);
    assert_eq!(kind, "moved_to", "{text}");
    assert_eq!(items, 1, "{text}");
}

#[test]
fn an_instant_rename_whose_sync_fails_after_the_rename_is_a_rename() {
    let (place, server, config, owner) = served("files_rename");
    let r = act(
        &server,
        &owner,
        json!({"action": "rename", "things": [rel("Photos/a.jpg")], "name": hex_of(b"z.jpg")}),
    );
    assert_eq!(r["ok"], true, "{r}");
    assert!(place.root().join("Photos/z.jpg").exists());
    let (kind, text, items) = last_line(&config);
    assert_eq!(kind, "renamed_to", "{text}");
    assert_eq!(items, 1, "{text}");
}

#[test]
fn rename_many_whose_sync_fails_after_a_rename_renames_them_all() {
    let (place, server, config, owner) = served("files_rename_many");
    let r = act(
        &server,
        &owner,
        json!({"action": "rename_many", "things": [rel("Photos/a.jpg"), rel("Photos/b.jpg")],
               "names": [hex_of(b"x.jpg"), hex_of(b"y.jpg")]}),
    );
    assert_eq!(r["ok"], true, "{r}");
    assert!(place.root().join("Photos/x.jpg").exists());
    assert!(place.root().join("Photos/y.jpg").exists());
    let (_, text, items) = last_line(&config);
    assert_eq!(items, 2, "{text}");
}

#[test]
fn a_copy_whose_sync_fails_after_its_naming_is_told_and_not_counted() {
    let (place, server, config, owner) = served("files_copy_name");
    let r = act(
        &server,
        &owner,
        json!({"action": "copy", "things": [rel("Photos/Trip")], "to": rel("Keep")}),
    );
    let id = r["job"].as_i64().expect("a copy job");
    let j = server.wait_for(&owner, &format!("/api/files/jobs/{id}"), |j| {
        matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
    });
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(j["doneFiles"], 0, "{j}");
    assert_eq!(j["unsaved"], 1, "{j}");
    assert!(place.root().join("Keep/Trip/c.jpg").exists());
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let text: String = conn
        .query_row(
            "SELECT text FROM history WHERE kind='copied_to' ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    // Nothing is said to be copied, and not "no file" either: the file is there, in doubt.
    assert!(text.contains("started a copy from"), "{text}");
    assert!(!text.contains("copied"), "{text}");
    assert!(
        text.contains("1 file may not be saved on Archive: Keep/Trip/c.jpg"),
        "{text}"
    );
}
