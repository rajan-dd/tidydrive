//! Hide Safe Bin folders on Two panels: `/api/panel/{dir}?hideBin=1` leaves out a folder whose
//! mark is "binned" (everything that was in it waits in the Safe Bin, as the Folders page says
//! it) and a file that waits there; without the flag the answer is as before. Inside a folder
//! that is itself in the Safe Bin nothing is left out. It narrows, never widens: the owner and
//! a viewer of everything get the same rows, and family and a viewer of some folders are
//! refused the route with the flag exactly as without it. It reads only. Made-up names only
//! (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};

fn names(panel: &Value) -> Vec<String> {
    let mut out: Vec<String> = panel["rows"]
        .as_array()
        .unwrap_or_else(|| panic!("no rows in {panel}"))
        .iter()
        .map(|r| r["name"].as_str().unwrap().to_string())
        .collect();
    out.sort();
    out
}

fn id_of(panel: &Value, name: &str) -> i64 {
    panel["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {panel}"))["id"]
        .as_i64()
        .unwrap()
}

/// Moves these Archive paths to the Safe Bin through the app's own Delete, as the owner.
fn to_bin(server: &Server, owner: &str, paths: &[&str]) {
    let things: Vec<Value> = paths
        .iter()
        .map(|p| json!({"place": "archive", "rel": hex_of(p.as_bytes())}))
        .collect();
    let plan = server.post(
        "/api/cleanup/plan",
        owner,
        &json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let mut run = json!({"plan": plan["id"], "confirm": plan["button"]});
    if plan["typed"] == true {
        run["typed"] = json!("MOVE");
    }
    let ran = server.post("/api/cleanup/run", owner, &run.to_string());
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
}

/// (Backlog 18, deploy 2: a delete takes its rows out of the index at once; here that step fails,
/// as after a very big delete, so the rows stay until the pass and say where their files are.)
#[test]
fn hide_bin_leaves_out_what_waits_in_the_safe_bin_and_nothing_else() {
    // The rows stay until the pass, as after a very big delete; and as after any other one,
    // whose rows go with it.
    for normal in [false, true] {
        leaves_out(normal);
    }
}

fn leaves_out(normal: bool) {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Photos/b.jpg", &noise(2, 3000));
    place.put("Photos/Trip 2019/0.jpg", &noise(3, 3000));
    place.put("Photos/Old/0.jpg", &noise(4, 3000));
    place.put("Photos/Old/1.jpg", &noise(5, 3000));
    // A folder that goes file by file: its mark becomes "binned" all the same.
    place.put("Photos/Spare/2.jpg", &noise(6, 3000));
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
    let top = server.get("/api/panel/0", &owner).json();
    let photos = id_of(&top, "Photos");
    let url = |flag: &str| format!("/api/panel/{photos}{flag}");

    let before = server.get(&url(""), &owner);
    assert_eq!(before.code, 200);
    let before = before.json();
    assert_eq!(
        names(&before),
        ["Old", "Spare", "Trip 2019", "a.jpg", "b.jpg"]
    );

    to_bin(
        &server,
        &owner,
        &["Photos/Old", "Photos/a.jpg", "Photos/Spare/2.jpg"],
    );

    // Without the flag: every row, as before, and no new key in the answer. (What went with the
    // delete is no row any more; the folder emptied file by file is an empty one now.)
    let plain = server.get(&url(""), &owner).json();
    let all: &[&str] = if normal {
        &["Spare", "Trip 2019", "b.jpg"]
    } else {
        &["Old", "Spare", "Trip 2019", "a.jpg", "b.jpg"]
    };
    assert_eq!(names(&plain), all);
    assert_eq!(plain["total"], all.len());
    assert!(plain.get("binHidden").is_none(), "{plain}");
    let zero = server.get(&url("?hideBin=0"), &owner).json();
    assert_eq!(zero, plain, "hideBin=0 is the same as no flag");

    // With it: the binned folder, the folder emptied file by file and the binned file go.
    let hidden = server.get(&url("?hideBin=1"), &owner).json();
    if normal {
        assert_eq!(
            names(&hidden),
            all,
            "an empty folder is not in the Safe Bin"
        );
        assert_eq!(hidden["binHidden"], json!({"folders": 0, "files": 0}));
    } else {
        assert_eq!(names(&hidden), ["Trip 2019", "b.jpg"], "{hidden}");
        assert_eq!(hidden["total"], 2);
        assert_eq!(hidden["binHidden"], json!({"folders": 2, "files": 1}));

        // Inside a folder that is itself in the Safe Bin, nothing is left out.
        let old = id_of(&plain, "Old");
        let inside = server
            .get(&format!("/api/panel/{old}?hideBin=1"), &owner)
            .json();
        assert_eq!(names(&inside), ["0.jpg", "1.jpg"], "{inside}");
        assert_eq!(inside["binHidden"], json!({"folders": 0, "files": 0}));
    }

    // Every role: the same rows as the owner, or the same refusal as without the flag.
    let tara = server.person(&owner, "Tara", "viewer", &[]);
    let asha = server.person(&owner, "Asha", "family", &["Photos"]);
    let neha = server.person(&owner, "Neha", "viewer", &["Photos"]);
    let seen = server.get(&url("?hideBin=1"), &tara);
    assert_eq!(seen.code, 200);
    assert_eq!(
        seen.json(),
        hidden,
        "a viewer of everything sees what the owner sees"
    );
    assert_eq!(server.get(&url(""), &tara).json(), plain);
    for (who, cookie) in [("family", &asha), ("viewer of some", &neha)] {
        let without = server.get(&url(""), cookie);
        let with = server.get(&url("?hideBin=1"), cookie);
        assert_ne!(without.code, 200, "{who}: the panel route is not theirs");
        assert_eq!(
            with.code, without.code,
            "{who}: the flag gives no new reach"
        );
        assert_eq!(with.body, without.body, "{who}");
    }

    // It only reads: what is on the disk and in the Safe Bin is as it was.
    assert!(place.root().join("Photos/b.jpg").exists());
    assert!(!place.root().join("Photos/a.jpg").exists());
    assert_eq!(server.get(&url(""), &owner).json(), plain);
}

/// T11, G4s S4: a folder made new where a binned one was is shown at once, although the row of
/// the old one is still in the index and nothing in TidyDrive changed since the last look.
#[test]
fn a_folder_made_new_at_a_binned_path_is_shown_again_at_once() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Photos/Trip 2019/0.jpg", &noise(3, 3000));
    // The rows stay until the pass, as after a very big delete.
    let steps = [
        ("TIDYDRIVE_FAILSTEP", "bin_rows:1+".to_string()),
        ("TIDYDRIVE_SLOW", "pass_folder:10000".to_string()),
    ];
    let (server, _config) = serve_env(&place, "data", "", &safety_extra(""), &steps);
    let owner = server.login();
    server.scan(&owner);
    let top = server.get("/api/panel/0", &owner).json();
    let url = format!("/api/panel/{}?hideBin=1", id_of(&top, "Photos"));
    to_bin(&server, &owner, &["Photos/Trip 2019"]);
    assert_eq!(names(&server.get(&url, &owner).json()), ["a.jpg"]);
    place.put("Photos/Trip 2019/new.jpg", &noise(9, 3000));
    let now = server.get(&url, &owner).json();
    assert_eq!(names(&now), ["Trip 2019", "a.jpg"], "{now}");
}

/// The disk is looked at for each binned path once, not on every page: the answer is kept while
/// the Safe Bin and the folders its things came from are as they were. A folder made new where a
/// binned one was changes its folder, so it is shown at once all the same.
#[test]
fn the_look_at_each_binned_path_is_kept_until_something_comes_there() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Photos/Trip 2019/0.jpg", &noise(3, 3000));
    place.put("Photos/Album/1.jpg", &noise(4, 3000));
    let steps = [
        ("TIDYDRIVE_FAILSTEP", "bin_rows:1+".to_string()),
        (
            "TIDYDRIVE_SLOW",
            "pass_folder:10000,bin_look:1500".to_string(),
        ),
    ];
    let (server, _config) = serve_env(&place, "data", "", &safety_extra(""), &steps);
    let owner = server.login();
    server.scan(&owner);
    let top = server.get("/api/panel/0", &owner).json();
    let url = format!("/api/panel/{}?hideBin=1", id_of(&top, "Photos"));
    to_bin(&server, &owner, &["Photos/Trip 2019"]);
    // The folder it came from is at rest.
    std::thread::sleep(std::time::Duration::from_millis(2200));
    let page = || {
        let from = std::time::Instant::now();
        let shown = names(&server.get(&url, &owner).json());
        (shown, from.elapsed().as_millis())
    };
    assert_eq!(page().0, ["Album", "a.jpg"]);
    let (shown, took) = page();
    assert_eq!(shown, ["Album", "a.jpg"]);
    assert!(took < 1500, "each page looks at the disk again: {took} ms");
    // Another thing goes to the Safe Bin: seen at once.
    to_bin(&server, &owner, &["Photos/Album"]);
    assert_eq!(page().0, ["a.jpg"]);
    std::thread::sleep(std::time::Duration::from_millis(2200));
    assert_eq!(page().0, ["a.jpg"]);
    assert!(page().1 < 1500);
    place.put("Photos/Trip 2019/new.jpg", &noise(9, 3000));
    assert_eq!(page().0, ["Trip 2019", "a.jpg"]);
}

/// The names a screen hides with the switch on: on the panel, the rows that go with
/// `hideBin=1`; on the Folders screen, the rows it marks "binned" (a file's state, a folder's
/// mark), which `hidebin.ts` hides.
fn hidden_on_both(server: &Server, owner: &str, dir: i64) -> (Vec<String>, Vec<String>) {
    let plain = server.get(&format!("/api/panel/{dir}"), owner).json();
    let shown = names(
        &server
            .get(&format!("/api/panel/{dir}?hideBin=1"), owner)
            .json(),
    );
    let panel: Vec<String> = names(&plain)
        .into_iter()
        .filter(|n| !shown.contains(n))
        .collect();
    let rows = server.get(&format!("/api/tree/{dir}/rows"), owner).json();
    let mut folders: Vec<String> = rows["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["state"] == "binned" || r["roll"]["mark"] == "binned")
        .map(|r| r["name"].as_str().unwrap().to_string())
        .collect();
    folders.sort();
    (panel, folders)
}

/// Review round 2: both screens hide by one rule, today's. With hideBin=1 the panel hides
/// exactly what the Folders screen marks binned: a folder by its mark only (a folder binned
/// whole inside a Main folder keeps the mark "in a Main folder" and shows on both), a file by
/// its path. A NEW file made later at a binned file's path is a new file and is not hidden, on
/// either screen (planning BU item 1, tests/binned_path_taken.rs).
/// (Backlog 18, deploy 2: a delete takes its rows out of the index at once; here that step fails,
/// as after a very big delete, so the rows stay until the pass and say where their files are.)
#[test]
fn both_screens_hide_what_the_folders_screen_marks_binned() {
    // The rows stay until the pass, as after a very big delete; and as after any other one,
    // whose rows go with it.
    for normal in [false, true] {
        both_hide(normal);
    }
}

fn both_hide(normal: bool) {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Photos/b.jpg", &noise(2, 3000));
    place.put("Photos/Trip 2019/0.jpg", &noise(3, 3000));
    place.put("Photos/Old/0.jpg", &noise(4, 3000));
    place.put("Photos/Spare/2.jpg", &noise(6, 3000));
    place.put("Keep/Album/1.jpg", &noise(7, 3000));
    place.put("Keep/notes.txt", &noise(8, 3000));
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
    let top = server.get("/api/panel/0", &owner).json();
    let (photos, keep) = (id_of(&top, "Photos"), id_of(&top, "Keep"));
    let main = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": keep, "main": true}).to_string(),
    );
    assert_eq!(main.code, 200, "{}", String::from_utf8_lossy(&main.body));
    to_bin(
        &server,
        &owner,
        &[
            "Photos/Old",
            "Photos/a.jpg",
            "Photos/Spare/2.jpg",
            "Keep/Album",
        ],
    );

    let (panel, folders) = hidden_on_both(&server, &owner, photos);
    let gone: &[&str] = if normal {
        &[]
    } else {
        &["Old", "Spare", "a.jpg"]
    };
    assert_eq!(panel, gone);
    assert_eq!(panel, folders, "the same rows on both screens");
    let (panel, folders) = hidden_on_both(&server, &owner, keep);
    assert!(
        panel.is_empty(),
        "a binned folder inside a Main folder shows: {panel:?}"
    );
    assert_eq!(panel, folders);

    // Ruling BU item 1: a new a.jpg where the binned one was is a new file, so neither screen
    // hides it (before T8 both did, and this test said so).
    place.put("Photos/a.jpg", &noise(11, 2000));
    server.scan_when_free(&owner);
    let (panel, folders) = hidden_on_both(&server, &owner, photos);
    // (Old and Spare are gone from the index by that scan, so nothing is left to hide.)
    assert!(panel.is_empty(), "{panel:?}");
    let shown = server.get(&format!("/api/panel/{photos}?hideBin=1"), &owner);
    assert!(names(&shown.json()).contains(&"a.jpg".to_string()));
    assert_eq!(
        panel, folders,
        "the same rows on both screens after the scan"
    );
}
