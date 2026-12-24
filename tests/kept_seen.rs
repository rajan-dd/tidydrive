//! "Show me the kept one" (/api/history/kept) says a path only as the person may see it
//! (`Seen::path_words`), as the Safe Bin page does, and refuses an item below a hidden folder
//! for anyone but the owner (security review of group 2, SHOULD 5; planning AZ). Made-up names
//! only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::json;

#[test]
fn the_kept_copy_is_named_only_where_the_person_may_see_it() {
    let place = Place::new();
    place.put("Kids/Asha/k.jpg", &noise(1, 900));
    place.put("Photos/k.jpg", &noise(1, 900));
    place.put("Kids/Asha/d.jpg", &noise(2, 900));
    place.put("Kids/Asha/Diary/d.jpg", &noise(2, 900));
    place.put("Kids/Asha/Diary/x.jpg", &noise(3, 900));
    place.put("Kids/Asha/Box/x.jpg", &noise(3, 900));
    place.put("Kids/Asha/o.jpg", &noise(4, 900));
    place.put("Kids/Asha/Old/o.jpg", &noise(4, 900));
    let planted = plant_binned(
        &place,
        &[
            b"Kids/Asha/k.jpg",
            b"Kids/Asha/d.jpg",
            b"Kids/Asha/Diary/x.jpg",
            b"Kids/Asha/o.jpg",
        ],
        &[
            Some(b"Photos/k.jpg"),
            Some(b"Kids/Asha/Diary/d.jpg"),
            Some(b"Kids/Asha/Box/x.jpg"),
            Some(b"Kids/Asha/Old/o.jpg"),
        ],
        30,
        T0,
    );
    let (server, _config) = serve_root(
        &place,
        "hidden_prefixes=['Kids/Asha/Diary']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let url = |n: u32| format!("/api/history/kept/{}/{n}", planted.batch);

    // A keeper outside her folders, and one below a hidden folder inside them: not named.
    for (n, secret) in [(0, "Photos"), (1, "Diary")] {
        let got = server.get(&url(n), &asha);
        assert_eq!(got.code, 200, "{}", String::from_utf8_lossy(&got.body));
        let body = String::from_utf8_lossy(&got.body).into_owned();
        assert!(!body.contains(secret), "{body}");
        assert!(body.contains("outside your folders"), "{body}");
        assert_eq!(got.json()["path"], serde_json::Value::Null, "{body}");
    }
    // An item that came from below a hidden folder is not hers to open.
    let got = server.get(&url(2), &asha);
    assert_eq!(got.code, 403, "{}", String::from_utf8_lossy(&got.body));
    assert!(!String::from_utf8_lossy(&got.body).contains("Box"));
    // Inside her folders it is named as before.
    let got = server.get(&url(3), &asha).json();
    assert_eq!(got["path"], "Kids/Asha/Old/o.jpg", "{got}");
    // The owner gets every path.
    let got = server.get(&url(0), &owner).json();
    assert_eq!(got["path"], "Photos/k.jpg", "{got}");
    let got = server.get(&url(1), &owner).json();
    assert_eq!(got["path"], "Kids/Asha/Diary/d.jpg", "{got}");
}

/// Planning BB (code review of the hotfix, SHOULD 4): the other states say a path only as the
/// person may see it too: "moved" (a file with the same content found elsewhere) and "gone"
/// (the keeper is not there any more).
#[test]
fn the_moved_and_gone_states_name_no_path_outside_the_persons_folders() {
    let place = Place::new();
    place.put("Kids/Asha/m.jpg", &noise(11, 900));
    place.put("Photos/m.jpg", &noise(11, 900));
    place.put("Work/m2.jpg", &noise(11, 900));
    place.put("Kids/Asha/g.jpg", &noise(12, 901));
    place.put("Photos/g.jpg", &noise(12, 901));
    place.put("Kids/Asha/n.jpg", &noise(13, 902));
    place.put("Kids/Asha/Old/n.jpg", &noise(13, 902));
    place.put("Kids/Asha/Box/n2.jpg", &noise(13, 902));
    let planted = plant_binned(
        &place,
        &[b"Kids/Asha/m.jpg", b"Kids/Asha/g.jpg", b"Kids/Asha/n.jpg"],
        &[
            Some(b"Photos/m.jpg"),
            Some(b"Photos/g.jpg"),
            Some(b"Kids/Asha/Old/n.jpg"),
        ],
        30,
        T0,
    );
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    // The keepers go away after the scan.
    for k in ["Photos/m.jpg", "Photos/g.jpg", "Kids/Asha/Old/n.jpg"] {
        std::fs::remove_file(place.root().join(k)).unwrap();
    }
    let url = |n: u32| format!("/api/history/kept/{}/{n}", planted.batch);
    let get = |n: u32, who: &str| -> serde_json::Value {
        let r = server.get(&url(n), who);
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
        r.json()
    };
    // Moved, to a place outside her folders: not named.
    let m = get(0, &asha);
    assert_eq!(m["state"], "moved", "{m}");
    assert_eq!(m["path"], serde_json::Value::Null, "{m}");
    assert!(!m.to_string().contains("Work"), "{m}");
    assert!(
        m["text"].as_str().unwrap().contains("outside your folders"),
        "{m}"
    );
    // Gone, from outside her folders: not named.
    let g = get(1, &asha);
    assert_eq!(g["state"], "gone", "{g}");
    assert!(!g.to_string().contains("Photos"), "{g}");
    // Moved, inside her folders: named.
    let n = get(2, &asha);
    assert_eq!(n["state"], "moved", "{n}");
    assert_eq!(n["path"], "Kids/Asha/Box/n2.jpg", "{n}");
    // The owner gets every path.
    assert_eq!(get(0, &owner)["path"], "Work/m2.jpg");
    assert!(
        get(1, &owner)["text"]
            .as_str()
            .unwrap()
            .contains("Photos/g.jpg")
    );
}

/// Coordinator's ruling CQ 4: the place is where the records say the kept copy is now, which can
/// be newer than the last scan (it was renamed since). So the page names no scan for it, says
/// that a file is there, and says that it did not read it.
#[test]
fn the_kept_copys_words_name_no_scan_that_did_not_see_it() {
    let place = Place::new();
    place.put("Old/k.jpg", &noise(1, 900));
    place.put("Photos/k.jpg", &noise(1, 900));
    place.put("Old/m.jpg", &noise(2, 900));
    place.put("Photos/m.jpg", &noise(2, 900));
    let planted = plant_binned(
        &place,
        &[b"Old/k.jpg", b"Old/m.jpg"],
        &[Some(b"Photos/k.jpg"), Some(b"Photos/m.jpg")],
        30,
        T0,
    );
    let (server, _config) = serve_root(&place, "", &safety_extra(""), &[]);
    let owner = server.login();
    server.scan(&owner);
    let ask = json!({"action": "rename", "things": [{"place": "archive", "rel": hex_of(b"Photos/k.jpg")}],
        "name": hex_of(b"k2.jpg")});
    let plan = server
        .post("/api/files/plan", &owner, &ask.to_string())
        .json();
    let ran = server.post(
        "/api/files/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "shown": true}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    // By hand: the kept copy of the second one is not where the records say; a copy is found.
    std::fs::rename(
        place.root().join("Photos/m.jpg"),
        place.root().join("Photos/m2.jpg"),
    )
    .unwrap();
    server.scan_when_free(&owner);
    let said = |n: u32| {
        server
            .get(&format!("/api/history/kept/{}/{n}", planted.batch), &owner)
            .json()["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(
        said(0),
        "The kept copy should be at Photos/k2.jpg. A file is there; its content was not read for this page."
    );
    assert_eq!(
        said(1),
        "A copy should be at Photos/m2.jpg. A file is there; its content was not read for this page."
    );
}
