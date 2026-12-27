//! A new file made at the path of a file that waits in the Safe Bin is a new file, not the binned
//! one (hotfix-ui item 1, carried to T8 as a MUST by planning BU). A path counts as in the Safe
//! Bin only while nothing stands at that path on the disk: the Folders page, Delete, Copy into a
//! Main folder and Merge must all see the new file, and none of them may say "None missing",
//! "whole copy" or "in the Safe Bin already" falsely. Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use std::time::Duration;

fn id_of(server: &Server, owner: &str, name: &str) -> i64 {
    server.get("/api/panel/0", owner).json()["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .unwrap_or_else(|| panic!("no {name}"))["id"]
        .as_i64()
        .unwrap()
}

fn wait_job(server: &Server, owner: &str, id: i64) -> Value {
    for _ in 0..600 {
        let j = server.get(&format!("/api/copy/jobs/{id}"), owner).json();
        if matches!(j["state"].as_str(), Some("done" | "failed")) {
            return j;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the job did not end");
}

fn bin_plan(server: &Server, owner: &str, paths: &[&str]) -> (u16, Value) {
    let things: Vec<Value> = paths
        .iter()
        .map(|p| json!({"place": "archive", "rel": hex_of(p.as_bytes())}))
        .collect();
    let plan = server.post(
        "/api/cleanup/plan",
        owner,
        &json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string(),
    );
    let code = plan.code;
    (
        code,
        serde_json::from_slice(&plan.body).unwrap_or(Value::Null),
    )
}

fn run_bin(server: &Server, owner: &str, plan: &Value) -> Value {
    let mut run = json!({"plan": plan["id"], "confirm": plan["button"]});
    if plan["typed"] == true {
        run["typed"] = json!("MOVE");
    }
    let r = server.post("/api/cleanup/run", owner, &run.to_string());
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()
}

/// Bins `path`, then puts a new, different file at the same path and scans.
fn bin_then_new(server: &Server, owner: &str, place: &Place, path: &str, new: &[u8]) {
    let (code, plan) = bin_plan(server, owner, &[path]);
    assert_eq!(code, 200, "{plan}");
    let out = run_bin(server, owner, &plan);
    assert_eq!(out["moved_files"], 1, "{out}");
    assert!(!place.root().join(path).exists());
    place.put(path, new);
    server.scan_when_free(owner);
}

#[test]
fn a_new_file_at_a_binned_path_is_seen_by_every_page_and_plan() {
    let new_a = noise(99, 2000);
    let place = Place::new();
    place.put("Photos/p.jpg", &noise(2, 3000));
    place.put("Keep/k.jpg", &noise(3, 3000));
    place.put("Old/a.jpg", &noise(1, 3000));
    place.put("Old/b.jpg", &noise(4, 3000));
    let (server, _config) = serve_env(&place, "data", "", &safety_extra(""), &[]);
    let owner = server.login();
    server.scan(&owner);
    let (photos, keep, old) = (
        id_of(&server, &owner, "Photos"),
        id_of(&server, &owner, "Keep"),
        id_of(&server, &owner, "Old"),
    );
    let main = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": keep, "main": true}).to_string(),
    );
    assert_eq!(main.code, 200);
    bin_then_new(&server, &owner, &place, "Old/a.jpg", &new_a);

    // The Folders page: the new a.jpg is a file in its place, not "binned".
    let rows = server.get(&format!("/api/tree/{old}/rows"), &owner).json();
    let a = rows["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "a.jpg")
        .unwrap_or_else(|| panic!("no a.jpg row: {rows}"))
        .clone();
    assert_ne!(a["state"], "binned", "{a}");
    assert_eq!(a["size"], 2000, "{a}");

    // Delete of the new file and of its folder: nothing is left out as "in the Safe Bin already".
    let (code, plan) = bin_plan(&server, &owner, &["Old/a.jpg"]);
    assert_eq!(code, 200, "{plan}");
    assert_eq!(plan["files"], 1, "{plan}");
    assert!(
        !plan.to_string().contains("in the Safe Bin already"),
        "{plan}"
    );
    let (code, plan) = bin_plan(&server, &owner, &["Old"]);
    assert_eq!(code, 200, "{plan}");
    assert_eq!(plan["files"], 2, "{plan}");
    assert!(
        !plan.to_string().contains("in the Safe Bin already"),
        "{plan}"
    );

    // Copy into a Main folder copies the new a.jpg too, so "whole copy" is true.
    let g = server.post(
        "/api/copy/plan",
        &owner,
        &json!({"kind": "gather", "dir": old, "other": keep}).to_string(),
    );
    assert_eq!(g.code, 200, "{}", String::from_utf8_lossy(&g.body));
    let gp = g.json();
    assert_eq!(gp["files"], 2, "{gp}");
    let r = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": gp["id"], "confirm": gp["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let j = wait_job(&server, &owner, gp["id"].as_i64().unwrap());
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(j["doneFiles"], 2, "{j}");
    let dest = gp["dest"].as_str().unwrap().replace(" › ", "/");
    assert_eq!(
        std::fs::read(place.root().join(&dest).join("a.jpg")).ok(),
        Some(new_a.clone()),
        "the new a.jpg was not copied into {dest}; the job said {}",
        j["message"]
    );
    server.scan_when_free(&owner);

    // Merge Old into Photos: the new a.jpg is copied; "None missing" is then true.
    let m = server.post(
        "/api/copy/plan",
        &owner,
        &json!({"kind": "merge", "dir": photos, "other": old, "days": 30}).to_string(),
    );
    assert_eq!(m.code, 200, "{}", String::from_utf8_lossy(&m.body));
    let mp = m.json();
    assert_eq!(mp["files"], 2, "{mp}");
    assert_eq!(mp["sourceFiles"], 2, "{mp}");
    let r = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": mp["id"], "confirm": mp["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let j = wait_job(&server, &owner, mp["id"].as_i64().unwrap());
    assert_eq!(j["state"], "done", "{j}");
    let root = place.root();
    assert_eq!(
        std::fs::read(root.join("Photos/a.jpg")).ok(),
        Some(new_a.clone()),
        "Merge said {} but the new a.jpg is not in Photos",
        j["message"]
    );
    assert!(
        !root.join("Old/a.jpg").exists(),
        "Merge said {} but left Old/a.jpg",
        j["message"]
    );
}

#[test]
fn a_new_file_at_a_binned_path_goes_to_the_safe_bin_when_deleted() {
    let new_c = noise(77, 1500);
    let place = Place::new();
    place.put("Trip/c.jpg", &noise(5, 2500));
    place.put("Trip/d.jpg", &noise(6, 2500));
    let (server, _config) = serve_env(&place, "data", "", &safety_extra(""), &[]);
    let owner = server.login();
    server.scan(&owner);
    bin_then_new(&server, &owner, &place, "Trip/c.jpg", &new_c);

    let (code, plan) = bin_plan(&server, &owner, &["Trip/c.jpg"]);
    assert_eq!(code, 200, "{plan}");
    let out = run_bin(&server, &owner, &plan);
    assert_eq!(out["moved_files"], 1, "{out}");
    assert!(
        !out.to_string().contains("in the Safe Bin already"),
        "{out}"
    );
    assert!(!place.root().join("Trip/c.jpg").exists(), "{out}");

    // Both the old and the new c.jpg wait in the Safe Bin, as two items.
    let bin = server.get("/api/safebin?only=in_bin", &owner).json();
    let sizes: Vec<i64> = bin["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["path"] == "Trip/c.jpg")
        .map(|i| i["size"].as_i64().unwrap())
        .collect();
    assert_eq!(sizes.len(), 2, "{bin}");
    assert!(sizes.contains(&1500) && sizes.contains(&2500), "{bin}");
}

#[test]
fn a_binned_path_with_nothing_at_it_still_counts_as_binned() {
    // The other side of the rule: while nothing stands at the path, the index's old row is
    // still the binned thing, and Plans leave it out as before. (A guard: it passes before and
    // after the fix.)
    let place = Place::new();
    place.put("Trip/c.jpg", &noise(5, 2500));
    place.put("Trip/d.jpg", &noise(6, 2500));
    let (server, _config) = serve_env(&place, "data", "", &safety_extra(""), &[]);
    let owner = server.login();
    server.scan(&owner);
    let (code, plan) = bin_plan(&server, &owner, &["Trip/c.jpg"]);
    assert_eq!(code, 200, "{plan}");
    run_bin(&server, &owner, &plan);
    let (code, plan) = bin_plan(&server, &owner, &["Trip"]);
    assert_eq!(code, 200, "{plan}");
    assert_eq!(plan["files"], 1, "{plan}");
    assert_eq!(plan["bytes"], 2500, "{plan}");
    let trip = id_of(&server, &owner, "Trip");
    let rows = server.get(&format!("/api/tree/{trip}/rows"), &owner).json();
    let c = rows["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "c.jpg")
        .cloned();
    assert!(c.as_ref().is_none_or(|c| c["state"] == "binned"), "{rows}");
}

/// The same for a folder: one made again at the path of a binned folder is a new one at once, by
/// every mark, also while the index still has the rows of the binned one (the step that takes
/// them out fails here, as after a very big delete), and after a small check, with no whole scan.
#[test]
fn a_folder_made_again_at_a_binned_path_is_not_binned() {
    for normal in [true, false] {
        let place = Place::new();
        place.put("Photos/p.jpg", &noise(2, 3000));
        place.put("Old/a.jpg", &noise(1, 3000));
        place.put("Old/Sub/b.jpg", &noise(4, 3000));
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
        let old = |r: Value| -> Option<Value> {
            r["children"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["name"] == "Old")
                .cloned()
        };
        let mark = |r: Value| old(r).map(|o| o["roll"]["mark"].as_str().unwrap().to_string());
        let (code, plan) = bin_plan(&server, &owner, &["Old"]);
        assert_eq!(code, 200, "{plan}");
        run_bin(&server, &owner, &plan);
        assert!(!place.root().join("Old").exists());
        let tree = || server.get("/api/tree/0", &owner).json();
        let before = mark(tree());
        assert!(
            before.is_none() || before.as_deref() == Some("binned"),
            "normal {normal}: {before:?}"
        );
        // Made again, with a new file in it: looked at before anything lists it.
        place.put("Old/new.jpg", &noise(9, 2500));
        let now = mark(tree());
        assert_ne!(now.as_deref(), Some("binned"), "normal {normal}, at once");
        let panel = server.get("/api/panel/0?hideBin=1", &owner).json();
        if now.is_some() {
            assert!(
                panel["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["name"] == "Old"),
                "{panel}"
            );
        }
        // "Check this folder", on the one above while the index has no row of it: no whole scan.
        let id = old(tree()).map_or(json!(0), |o| o["id"].clone());
        let asked = server.post(&format!("/api/tree/{id}/check"), &owner, "{}");
        assert_eq!(asked.code, 200, "{}", String::from_utf8_lossy(&asked.body));
        let seen = server.wait_for(&owner, "/api/tree/0", |r| {
            old(r.clone())
                .is_some_and(|o| o["roll"]["bytes"] == 2500 && o["roll"]["mark"] != "unchecked")
        });
        let row = old(seen).unwrap();
        assert_eq!(row["roll"]["mark"], "only", "normal {normal}: {row}");
        assert_eq!(row["roll"]["binned"], 0, "{row}");
        let rows = server
            .get(&format!("/api/tree/{}/rows", row["id"]), &owner)
            .json();
        assert_eq!(rows["rows"].as_array().unwrap().len(), 1, "{rows}");
        assert_eq!(rows["rows"][0]["state"], "only", "{rows}");
    }
}
