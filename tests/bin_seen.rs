//! Ruling 2a-I with the hidden-prefix ruling: one rule decides which Safe Bin items a person
//! may look at (`Seen::sees_binned`), and the Safe Bin page's rows, its line, the Safe Bin place
//! and the place picker's count all follow it, for every role. Hidden prefixes are the owner's
//! everywhere: in the Archive, in the Safe Bin and beside drive files, matched as the scanner
//! matches them (any letter case, any alphabet).

mod common;
#[path = "common/drives.rs"]
mod drive_kit;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use drive_kit::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

fn png(seed: u64) -> Vec<u8> {
    [PNG, &noise(seed, 500)].concat()
}

fn names(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap().to_string())
        .collect();
    out.sort();
    out
}

#[test]
fn every_role_sees_the_same_safe_bin_items_in_the_rows_the_line_and_the_place() {
    let place = Place::new();
    place.put("Kids/Asha/a.png", &png(1));
    place.put("Shared/s.png", &png(2));
    place.put("Owner/Private/o.png", &png(3));
    place.put("Kids/Ravi/r.png", &png(4));
    // Hidden prefixes of this config: one with a capital non-ASCII letter on the disk, and
    // one deeper down, inside a folder that goes to the Safe Bin whole.
    place.put("PRIVÉ/p.png", &png(5));
    place.put("Kids/Asha/Box/Diary/d.png", &png(6));
    place.put("Kids/Asha/Box/Diary/Trip 2019/t.png", &png(7));
    place.put("Kids/Asha/Box/x.png", &png(8));
    let mut n = 0;
    let mut bin = |paths: &[&[u8]]| {
        n += 1;
        plant_binned(&place, paths, &vec![None; paths.len()], 30, T0 + n).batch
    };
    let asha = bin(&[b"Kids/Asha/a.png"]);
    bin(&[b"Shared/s.png"]);
    bin(&[b"Owner/Private/o.png"]);
    bin(&[b"Kids/Ravi/r.png"]);
    let hidden = bin(&["PRIVÉ/p.png".as_bytes()]);
    let whole = bin(&[b"Kids/Asha/Box"]);
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    let socket = place.dir.path().join("drives.sock");
    let _helper = fake_drives(&socket, vec![test_part(&drive, "mounted-ro", "exfat")]);
    std::fs::create_dir_all(&drive).unwrap();
    let (server, _config) = serve_root(
        &place,
        "hidden_prefixes=['Privé', 'Kids/Asha/Box/Diary']",
        &format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            socket.display(),
            drives.display()
        ),
        &[("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())],
    );
    let owner = server.login();
    server.scan(&owner);
    let shared = server.post("/api/people/shared", &owner, r#"{"folders":["Shared"]}"#);
    assert_eq!(
        shared.code,
        200,
        "{}",
        String::from_utf8_lossy(&shared.body)
    );
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha", "PRIVÉ"]);
    let viewer_all = server.person(&owner, "Tara", "viewer", &[]);
    let viewer_some = server.person(&owner, "Neha", "viewer", &["Kids"]);

    // What each person sees of the Safe Bin's items, by their old paths.
    let want: Vec<(&str, &String, Vec<&str>)> = vec![
        (
            "owner",
            &owner,
            vec![
                "Kids/Asha/Box",
                "Kids/Asha/a.png",
                "Kids/Ravi/r.png",
                "Owner/Private/o.png",
                "PRIVÉ/p.png",
                "Shared/s.png",
            ],
        ),
        (
            "viewer of everything",
            &viewer_all,
            vec![
                "Kids/Asha/Box",
                "Kids/Asha/a.png",
                "Kids/Ravi/r.png",
                "Owner/Private/o.png",
                "Shared/s.png",
            ],
        ),
        (
            "viewer of some",
            &viewer_some,
            vec![
                "Kids/Asha/Box",
                "Kids/Asha/a.png",
                "Kids/Ravi/r.png",
                "Shared/s.png",
            ],
        ),
        (
            "family",
            &family,
            vec!["Kids/Asha/Box", "Kids/Asha/a.png", "Shared/s.png"],
        ),
    ];
    for (who, cookie, rows) in &want {
        let place_rows = server
            .get("/api/place/list?place=bin&limit=500", cookie)
            .json();
        assert_eq!(names(&place_rows), *rows, "{who}: the Safe Bin place");
        let total = place_rows["total"].as_i64().unwrap();
        let places = server.get("/api/places", cookie).json();
        let bin_place = places["places"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "bin")
            .unwrap()
            .clone();
        assert_eq!(bin_place["items"], total, "{who}: the place picker's count");
        let line = server.get("/api/safety-line", cookie).json();
        assert_eq!(line["items"], total, "{who}: the line: {line}");
        let page = server.get("/api/safebin?only=in_bin", cookie).json();
        assert_eq!(page["total"], total, "{who}: the Safe Bin page's rows");
        assert_eq!(
            page["line"]["items"], total,
            "{who}: the Safe Bin page's line"
        );
    }

    // The hidden item: no one but the owner opens it, whatever their folders hold.
    let hidden_view = format!("/api/view?place=bin&batch={hidden}&n=0");
    assert_eq!(server.get(&hidden_view, &owner).code, 200);
    for cookie in [&family, &viewer_all] {
        assert_eq!(server.get(&hidden_view, cookie).code, 403);
    }
    // A hidden folder inside a binned folder of their own is left out of its rows and its
    // tree, and cannot be opened by its path.
    assert_eq!(
        server
            .get(&format!("/api/view?place=bin&batch={asha}&n=0"), &family)
            .code,
        200
    );
    let box_q = format!("place=bin&batch={whole}&n=0&rel=");
    let listed = |cookie: &str| {
        names(
            &server
                .get(&format!("/api/place/list?{box_q}"), cookie)
                .json(),
        )
    };
    let tree = |cookie: &str| {
        server
            .get(&format!("/api/place/tree?{box_q}"), cookie)
            .json()["children"]
            .clone()
    };
    assert_eq!(listed(&owner), ["Diary", "x.png"]);
    assert_eq!(tree(&owner).as_array().unwrap().len(), 1);
    for cookie in [&family, &viewer_all, &viewer_some] {
        assert_eq!(listed(cookie), ["x.png"]);
        assert_eq!(tree(cookie), json!([]));
    }
    for rel in [&b"Diary"[..], b"Diary/Trip 2019", b"Diary/d.png"] {
        let q = format!("place=bin&batch={whole}&n=0&rel={}", hex_of(rel));
        for cookie in [&family, &viewer_all] {
            assert_eq!(
                server.get(&format!("/api/place/list?{q}"), cookie).code,
                403
            );
            assert_eq!(server.get(&format!("/api/view?{q}"), cookie).code, 403);
        }
    }
    assert_eq!(
        server
            .get(
                &format!(
                    "/api/view?place=bin&batch={whole}&n=0&rel={}",
                    hex_of(b"Diary/d.png")
                ),
                &owner
            )
            .code,
        200
    );

    // In the Archive the same: `PRIVÉ` is hidden by the prefix `Privé`, as the scanner hides it.
    place.put("PRIVÉ/q.png", &png(9));
    place.put("privé/q.png", &png(10));
    for path in ["PRIVÉ/q.png", "privé/q.png"] {
        let url = format!("/api/view?place=archive&rel={}", hex_of(path.as_bytes()));
        assert_eq!(server.get(&url, &family).code, 403, "{path}");
        assert_eq!(server.get(&url, &viewer_all).code, 403, "{path}");
        assert_eq!(server.get(&url, &owner).code, 200, "{path}");
    }

    // Seeing a row is not acting on it: Delete now and its words stay the owner's.
    let shared_row = format!(r#"{{"batch":"{asha}","n":0,"typed":"x"}}"#);
    assert_eq!(
        server
            .post("/api/safebin/delete-now", &family, &shared_row)
            .code,
        403
    );
    assert_eq!(
        server
            .get(&format!("/api/safebin/delete-words/{asha}/0"), &family)
            .code,
        403
    );
    for v in [&viewer_all, &viewer_some] {
        assert_eq!(
            server.post("/api/safebin/delete-now", v, &shared_row).code,
            403
        );
    }
}

#[test]
fn a_drive_file_never_names_a_copy_below_a_hidden_prefix_to_anyone_but_the_owner() {
    let place = Place::new();
    place.put("PRIVÉ/a.jpg", &noise(1, 4000));
    place.put("Kids/Asha/b.jpg", &noise(2, 4000));
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    put_on(&drive, "Cam/a copy.jpg", &noise(1, 4000));
    put_on(&drive, "Cam/b copy.jpg", &noise(2, 4000));
    let socket = place.dir.path().join("drives.sock");
    let _helper = fake_drives(&socket, vec![test_part(&drive, "mounted-ro", "exfat")]);
    let (server, _config) = serve_root(
        &place,
        "hidden_prefixes=['Privé']",
        &format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            socket.display(),
            drives.display()
        ),
        &[("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())],
    );
    let owner = server.login();
    server.scan(&owner);
    assert_eq!(
        server
            .post(
                "/api/drives/scan",
                &owner,
                r#"{"part":"7e57d71e_fde44e5888ba"}"#
            )
            .code,
        200
    );
    server.wait_for(&owner, "/api/drives", |l| {
        l["drives"][0]["parts"][0]["scan"]["state"] == "done"
    });
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha", "PRIVÉ"]);
    let row = |cookie: &str, name: &str| {
        let v = server
            .get(
                &format!(
                    "/api/place/list?place=drive:7e57d71e_fde44e5888ba&rel={}",
                    hex_of(b"Cam")
                ),
                cookie,
            )
            .json();
        v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(row(&owner, "a copy.jpg")["where"], "PRIVÉ/a.jpg");
    assert_eq!(row(&family, "a copy.jpg")["note"], "in the Archive");
    assert_eq!(row(&family, "a copy.jpg").get("where"), None);
    assert_eq!(row(&family, "b copy.jpg")["where"], "Kids/Asha/b.jpg");
    // The older look inside a scanned drive follows the same rule.
    let inside = server
        .get(
            "/api/drives/inside?part=7e57d71e_fde44e5888ba&folder=Cam",
            &family,
        )
        .json();
    let a = inside["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "a copy.jpg")
        .unwrap()
        .clone();
    assert_eq!(a["archive"], Value::Null, "{inside}");
}

/// UI review #1, ruling I: "Show me the kept one" goes with acting. A viewer of everything sees
/// the row but is told the true reason, never "not in your folders"; family opens it for their
/// own item; the owner for any.
#[test]
fn show_me_the_kept_one_tells_a_viewer_the_true_reason() {
    let place = Place::new();
    place.put("Kids/Asha/k.png", &png(1));
    place.put("Photos/k.png", &png(1));
    let planted = plant_binned(
        &place,
        &[b"Kids/Asha/k.png"],
        &[Some(b"Photos/k.png")],
        30,
        T0,
    );
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let viewer_all = server.person(&owner, "Tara", "viewer", &[]);
    let url = format!("/api/history/kept/{}/0", planted.batch);
    assert_eq!(server.get(&url, &owner).code, 200);
    assert_eq!(server.get(&url, &family).code, 200);
    let got = server.get(&url, &viewer_all);
    assert_eq!(got.code, 403);
    let words = got.json()["error"].as_str().unwrap().to_string();
    assert!(words.starts_with("Viewers look at the Safe Bin"), "{words}");
    // The row is there for the viewer, and says it cannot be acted on: the page shows no button.
    let page = server.get("/api/safebin?only=in_bin", &viewer_all).json();
    assert_eq!(page["items"][0]["canAct"], false, "{page}");
}

/// Design review R4: a row a person may only see cannot be acted on in any way. An item's
/// retention is chosen only when it is moved (the Plan's days), so no route changes it after;
/// Put back and Delete now on a look-only row are refused by the server.
#[test]
fn nothing_changes_a_safe_bin_row_the_person_may_only_see() {
    let place = Place::new();
    place.put("Shared/s.png", &png(1));
    place.put("Kids/Asha/a.png", &png(2));
    let shared = plant_binned(&place, &[b"Shared/s.png"], &[None], 30, T0);
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    assert_eq!(
        server
            .post("/api/people/shared", &owner, r#"{"folders":["Shared"]}"#)
            .code,
        200
    );
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let viewer = server.person(&owner, "Tara", "viewer", &[]);
    let page = server.get("/api/safebin?only=in_bin", &family).json();
    assert_eq!(
        page["items"][0]["path"], "Shared/s.png",
        "family sees the shared row"
    );
    assert_eq!(page["items"][0]["canAct"], false);
    let row = format!(r#"{{"batch":"{}","n":0}}"#, shared.batch);
    let put_back = server.post("/api/safebin/put-back", &family, &row);
    assert!(matches!(put_back.code, 403 | 409), "{}", put_back.code);
    assert_eq!(
        server.post("/api/safebin/put-back", &viewer, &row).code,
        403
    );
    let words = format!(r#"{{"batch":"{}","n":0,"typed":"x"}}"#, shared.batch);
    for cookie in [&family, &viewer] {
        assert_eq!(
            server.post("/api/safebin/delete-now", cookie, &words).code,
            403
        );
    }
    // No route changes an item's days after the move, for anyone.
    for path in [
        "/api/safebin/retention",
        "/api/safebin/keep",
        "/api/safebin/days",
    ] {
        for cookie in [&owner, &family] {
            let got = server.post(
                path,
                cookie,
                &format!(r#"{{"batch":"{}","n":0,"days":365}}"#, shared.batch),
            );
            assert!(matches!(got.code, 403 | 404), "{path}: {}", got.code);
        }
    }
    let still = server.get("/api/safebin?only=in_bin", &owner).json();
    assert_eq!(still["items"][0]["retentionDays"], 30);
    assert_eq!(still["items"][0]["state"], "in_bin");
    // Design review 2b #5: the guessed names above prove little, so the routes that exist are
    // pinned. A new route under /api/safebin or /api/cleanup fails here until it is added with
    // a refusal for a row the person may only see, tested above or in a test of its own.
    assert_eq!(
        safebin_routes(),
        [
            "/api/cleanup/plan",
            "/api/cleanup/run",
            "/api/safebin",
            "/api/safebin/delete-now",
            "/api/safebin/delete-shown",
            "/api/safebin/delete-words/{batch}/{n}",
            "/api/safebin/empty",
            "/api/safebin/empty-shown",
            "/api/safebin/put-back",
        ]
    );
    // T8: Empty of a drive's Safe Bin is the owner's; anyone else is refused before anything
    // (also drive_roles::every_new_or_opened_drive_route_by_role).
    for path in ["empty", "empty-shown", "delete-shown"] {
        for cookie in [&family, &viewer] {
            let got = server.post(
                &format!("/api/safebin/{path}"),
                cookie,
                r#"{"place":"bin:7e57d71e_fde44e5888ba","batch":"b","n":0,"typed":"delete for good"}"#,
            );
            assert_eq!(got.code, 403, "{}", String::from_utf8_lossy(&got.body));
        }
    }
}

/// Every route under /api/safebin and /api/cleanup, as the server's source declares them.
fn safebin_routes() -> Vec<String> {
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
            let Some(rest) = text[at + ".route(".len()..].trim_start().strip_prefix('"') else {
                continue;
            };
            let route = rest.split('"').next().unwrap_or("");
            if route.starts_with("/api/safebin") || route.starts_with("/api/cleanup") {
                out.push(route.to_string());
            }
        }
    }
    out.sort();
    out
}

/// Ruling J: acting on the Safe Bin follows the Safe Bin page's rules, and hidden prefixes stay
/// the owner's when acting too. A family member whose folders hold a hidden prefix cannot put
/// back an item below it, by item or by batch; the owner can.
#[test]
fn a_hidden_item_is_put_back_by_the_owner_only() {
    let place = Place::new();
    place.put("Private-configs/k.txt", b"settings");
    place.put("Kids/Asha/a.png", &png(1));
    let hidden = plant_binned(&place, &[b"Private-configs/k.txt"], &[None], 30, T0);
    let own = plant_binned(&place, &[b"Kids/Asha/a.png"], &[None], 30, T0 + 1);
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha", "Private-configs"]);
    let item = |batch: &str| format!(r#"{{"batch":"{batch}","n":0}}"#);
    let batch = |batch: &str| format!(r#"{{"batch":"{batch}"}}"#);
    // As for any item outside their folders: the item is refused, the batch stays and is counted.
    let got = server.post("/api/safebin/put-back", &family, &item(&hidden.batch));
    assert_eq!(got.code, 403, "{}", String::from_utf8_lossy(&got.body));
    assert_eq!(got.json()["error"], "That is not in your folders. Ask Sam.");
    let got = server.post("/api/safebin/put-back", &family, &batch(&hidden.batch));
    assert_eq!(got.code, 200, "{}", String::from_utf8_lossy(&got.body));
    assert_eq!(
        got.json()["text"],
        "1 item outside your folders stays in the Safe Bin. Ask Sam."
    );
    assert!(!place.root().join("Private-configs/k.txt").exists());
    let mine = server.post("/api/safebin/put-back", &family, &item(&own.batch));
    assert_eq!(mine.code, 200, "{}", String::from_utf8_lossy(&mine.body));
    assert!(place.root().join("Kids/Asha/a.png").exists());
    let back = server.post("/api/safebin/put-back", &owner, &batch(&hidden.batch));
    assert_eq!(back.code, 200, "{}", String::from_utf8_lossy(&back.body));
    assert!(place.root().join("Private-configs/k.txt").exists());
}

/// Ruling J: the Safe Bin place says, row by row, whether the person may act on it, by the Safe
/// Bin page's own rule.
#[test]
fn the_safe_bin_place_says_which_rows_the_person_may_act_on() {
    let place = Place::new();
    place.put("Kids/Asha/a.png", &png(1));
    place.put("Shared/s.png", &png(2));
    plant_binned(&place, &[b"Kids/Asha/a.png"], &[None], 30, T0);
    plant_binned(&place, &[b"Shared/s.png"], &[None], 30, T0 + 1);
    let (server, _config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    assert_eq!(
        server
            .post("/api/people/shared", &owner, r#"{"folders":["Shared"]}"#)
            .code,
        200
    );
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let viewer = server.person(&owner, "Tara", "viewer", &[]);
    let acts = |cookie: &str| -> Vec<(String, bool)> {
        let v = server.get("/api/place/list?place=bin", cookie).json();
        let mut out: Vec<(String, bool)> = v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["name"].as_str().unwrap().to_string(),
                    r["binned"]["canAct"] == true,
                )
            })
            .collect();
        out.sort();
        out
    };
    let page = |cookie: &str| -> Vec<(String, bool)> {
        let v = server.get("/api/safebin?only=in_bin", cookie).json();
        let mut out: Vec<(String, bool)> = v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["path"].as_str().unwrap().to_string(), r["canAct"] == true))
            .collect();
        out.sort();
        out
    };
    for cookie in [&owner, &family, &viewer] {
        assert_eq!(acts(cookie), page(cookie));
    }
    assert_eq!(
        acts(&family),
        [
            ("Kids/Asha/a.png".to_string(), true),
            ("Shared/s.png".to_string(), false)
        ]
    );
    assert!(acts(&viewer).iter().all(|(_, can)| !can));
}
