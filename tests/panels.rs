//! The Two panels page: slices of a folder, where else each row is, the copies of a thing,
//! two folders compared, the search, and what a selection would mean. It only reads.

mod common;
#[path = "common/server.rs"]
mod running;

use common::*;
use running::*;
use serde_json::{Value, json};

fn dir(server: &Server, cookie: &str, path: &str) -> i64 {
    let mut at = server.get("/api/folders/0", cookie).json();
    for name in path.split('/').filter(|n| !n.is_empty()) {
        let id = at["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in {at}"))["id"]
            .clone();
        at = server.get(&format!("/api/folders/{id}"), cookie).json();
    }
    at["id"].as_i64().unwrap()
}

fn row<'v>(panel: &'v Value, name: &str) -> &'v Value {
    panel["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {panel}"))
}

fn plant_two(place: &Place) {
    for i in 0..30u64 {
        place.put(&format!("Photos/2019/{i:02}.jpg"), &noise(100 + i, 3000));
        if i < 20 {
            place.put(
                &format!("Backup/Photos/2019/{i:02}.jpg"),
                &noise(100 + i, 3000),
            );
        }
    }
    place.put("Photos/2019/own.jpg", &noise(7, 3100));
    place.put("Photos/2019/elsewhere.jpg", &noise(8, 3200));
    place.put("Old/elsewhere.jpg", &noise(8, 3200));
    place.put("Photos/2019/not read.jpg", &noise(9, 3300));
    for f in ["a", "b"] {
        place.put(
            &format!("Work/Same/{f}.pdf"),
            &noise(f.len() as u64 + 40, 900),
        );
        place.put(
            &format!("Backup/Same/{f}.pdf"),
            &noise(f.len() as u64 + 40, 900),
        );
    }
    place.put("Private-configs/secret.jpg", &noise(7, 3100));
}

#[test]
fn a_panel_shows_slices_with_one_mark_each() {
    let place = Place::new();
    plant_two(&place);
    // Changed just before the scan, so it waits and is not read.
    std::fs::File::options()
        .write(true)
        .open(place.root().join("Photos/2019/not read.jpg"))
        .unwrap()
        .set_modified(std::time::SystemTime::now())
        .unwrap();
    let (server, config) = serve(&place, "panels", "", "");
    let path = place.dir.path().join("panels.toml");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("fresh_minutes=0", "fresh_minutes=10");
    drop(server);
    std::fs::write(&path, text).unwrap();
    let port = config.bind[0].port();
    let server = launch(&path, port, &[]);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let cookie = server.login();
    assert_eq!(server.get("/api/panel/0", "tidydrive=00").code, 401);
    server.scan(&cookie);
    let photos = dir(&server, &cookie, "Photos/2019");
    let backup = dir(&server, &cookie, "Backup/Photos/2019");

    // Slices: the first one has the folder's facts, the next ones only rows.
    let first = server
        .get(
            &format!("/api/panel/{photos}?limit=10&vs={backup}"),
            &cookie,
        )
        .json();
    assert_eq!(
        (&first["total"], first["rows"].as_array().unwrap().len()),
        (&json!(33), 10)
    );
    assert_eq!(first["path"], "Photos/2019");
    let next = server
        .get(
            &format!("/api/panel/{photos}?offset=30&limit=10&vs={backup}"),
            &cookie,
        )
        .json();
    assert_eq!(next["rows"].as_array().unwrap().len(), 3);
    assert!(next.get("crumbs").is_none());

    let all = server
        .get(
            &format!("/api/panel/{photos}?limit=100&vs={backup}"),
            &cookie,
        )
        .json();
    assert_eq!(row(&all, "00.jpg")["where"], "also opposite");
    assert_eq!(row(&all, "00.jpg")["copies"], 2);
    assert_eq!(row(&all, "29.jpg")["where"], "only here");
    assert_eq!(row(&all, "29.jpg")["badge"], "only");
    assert_eq!(row(&all, "elsewhere.jpg")["where"], "elsewhere in Archive");
    assert_eq!(row(&all, "not read.jpg")["where"], "not checked yet");
    assert_eq!(row(&all, "not read.jpg")["badge"], "check");
    // The secret's twin in a private folder is never named, and the copy says only "keep".
    assert_eq!(row(&all, "own.jpg")["copies"], 0);
    assert!(!all.to_string().contains("Private"));

    let id = row(&all, "own.jpg")["id"].clone();
    let at = server
        .get(&format!("/api/panel/{photos}?limit=1&find=f{id}"), &cookie)
        .json();
    assert_eq!(at["rows"][0]["name"], "00.jpg");
    assert_eq!(
        all["rows"][at["found"].as_u64().unwrap() as usize]["name"],
        "own.jpg"
    );
    // Filters: by name, and only what exists only here.
    let named = server
        .get(&format!("/api/panel/{photos}?name=ELSE"), &cookie)
        .json();
    assert_eq!(named["total"], 1);
    let only = server
        .get(&format!("/api/panel/{photos}?only=1&limit=100"), &cookie)
        .json();
    let names: Vec<&str> = only["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 11, "{names:?}");
    assert!(names.contains(&"own.jpg") && names.contains(&"29.jpg") && !names.contains(&"00.jpg"));

    // A folder that is a copy as a whole.
    let backup_top = dir(&server, &cookie, "Backup");
    let work = dir(&server, &cookie, "Work");
    let top = server
        .get(&format!("/api/panel/{backup_top}?vs={work}"), &cookie)
        .json();
    assert_eq!(row(&top, "Same")["where"], "also opposite");
    assert_eq!(row(&top, "Same")["copies"], 2);
    let only = server
        .get(&format!("/api/panel/{backup_top}?only=1"), &cookie)
        .json();
    assert!(
        only["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["name"] != "Same")
    );

    // Every copy of one file, and the places they are in.
    let id = row(&all, "elsewhere.jpg")["id"].clone();
    let copies = server
        .get(&format!("/api/copies/file/{id}"), &cookie)
        .json();
    assert_eq!(copies["list"].as_array().unwrap().len(), 2);
    let places: Vec<&str> = copies["places"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["place"].as_str().unwrap())
        .collect();
    assert_eq!(places, ["Old", "Photos"]);
    assert!(copies["list"][0]["dir"].is_i64());
    let alone = row(&all, "29.jpg")["id"].clone();
    assert_eq!(
        server
            .get(&format!("/api/copies/file/{alone}"), &cookie)
            .code,
        404
    );
    let same = row(&top, "Same")["id"].clone();
    let twins = server
        .get(&format!("/api/copies/folder/{same}"), &cookie)
        .json();
    assert_eq!(twins["list"].as_array().unwrap().len(), 2);

    // The facts of one file.
    let facts = server.get(&format!("/api/file/{id}"), &cookie).json();
    assert_eq!(
        (&facts["path"], &facts["size"]),
        (&json!("Photos/2019/elsewhere.jpg"), &json!(3200))
    );
    assert!(facts["hash"].as_str().unwrap().len() == 64);

    // Two folders compared.
    let c = server
        .get(&format!("/api/compare/{backup}/{photos}"), &cookie)
        .json();
    assert_eq!(
        (&c["aFiles"], &c["bFiles"], &c["shared"]),
        (&json!(20), &json!(33), &json!(20))
    );
    assert_eq!(
        (&c["a"], &c["b"]),
        (&json!("Backup/Photos/2019"), &json!("Photos/2019"))
    );
    let same = server
        .get(&format!("/api/compare/{photos}/{photos}"), &cookie)
        .json();
    assert_eq!(same["same"], true);

    // The search finds names and never a private one.
    let found = server.get("/api/search?q=elsewh", &cookie).json();
    assert_eq!(found["rows"].as_array().unwrap().len(), 2);
    assert!(
        server.get("/api/search?q=secret", &cookie).json()["rows"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        server.get("/api/search?q=Priv", &cookie).json()["rows"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        server.get("/api/search?q=%25", &cookie).json()["rows"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_selection_says_what_it_would_mean_and_changes_nothing() {
    let place = Place::new();
    plant_two(&place);
    let (_, before) = read_all(&place.root());
    let (server, _) = serve(&place, "selection", "", "");
    let cookie = server.login();
    server.scan(&cookie);
    let backup = dir(&server, &cookie, "Backup/Photos/2019");
    let photos = dir(&server, &cookie, "Photos/2019");
    let ask = |body: Value| {
        server
            .post("/api/selection", &cookie, &body.to_string())
            .json()
    };

    // The whole backup: every file in it is also in Photos.
    let s = ask(json!({"dirs": [backup]}));
    assert_eq!(
        (&s["files"], &s["frees"], &s["without"]),
        (&json!(20), &json!(60_000), &json!(0))
    );
    // Both sides of the same files: half of them would have no copy left.
    let s = ask(json!({"dirs": [backup, photos]}));
    assert_eq!(s["files"], 53);
    // elsewhere.jpg has a copy in Old, own.jpg one in a private folder; none of the rest.
    assert_eq!(s["without"], 53 - 2);
    // Protected ones are skipped.
    let body = json!({"kind": "tree", "path": "Backup"}).to_string();
    assert_eq!(server.post("/api/protect", &cookie, &body).code, 200);
    let s = ask(json!({"dirs": [backup]}));
    assert_eq!((&s["skipped"], &s["frees"]), (&json!(20), &json!(0)));
    // Single files, and rows that are not there.
    let all = server
        .get(&format!("/api/panel/{photos}?limit=100"), &cookie)
        .json();
    let id = row(&all, "elsewhere.jpg")["id"].clone();
    let s = ask(json!({"files": [id, 999_999]}));
    assert_eq!((&s["files"], &s["frees"]), (&json!(1), &json!(3200)));
    // A private folder counts for nothing.
    let s = ask(json!({"dirs": [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]}));
    let text = s.to_string();
    assert!(!text.contains("secret"));
    let many: Vec<i64> = (0..60_000).collect();
    assert_eq!(
        server
            .post(
                "/api/selection",
                &cookie,
                &json!({"files": many}).to_string()
            )
            .code,
        400,
        "too many marked rows"
    );
    let (_, after) = read_all(&place.root());
    assert_eq!(before, after);
}

fn child<'v>(folder: &'v Value, name: &str) -> &'v Value {
    folder["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {folder}"))
}

/// The only-copy mark of a folder: every file in it, however deep, is an only copy.
#[test]
fn a_folder_is_marked_only_when_everything_in_it_is_an_only_copy() {
    let place = Place::new();
    // Only copies all the way down, in two levels.
    place.put("Sales/CST/one.xls", &noise(1, 2000));
    place.put("Sales/CST/two.xls", &noise(2, 2000));
    place.put("Sales/VAT/deep/three.xls", &noise(3, 2000));
    // One copy deep inside takes the mark from every folder above it.
    place.put("Mixed/own/four.xls", &noise(4, 2000));
    place.put("Mixed/shared/five.xls", &noise(5, 2000));
    place.put("Other/five.xls", &noise(5, 2000));
    // An empty file says nothing; a folder with nothing but empty files has no mark.
    place.put("Sales/CST/empty.txt", b"");
    place.put("Hollow/empty.txt", b"");
    let (server, _config) = serve(&place, "onlymark", "", "");
    let cookie = server.login();
    server.scan(&cookie);

    let top = server.get("/api/folders/0", &cookie).json();
    assert_eq!(child(&top, "Sales")["only"], true);
    assert_eq!(child(&top, "Mixed")["only"], false);
    assert_eq!(child(&top, "Other")["only"], false);
    assert_eq!(child(&top, "Hollow")["only"], false);
    let sales = server
        .get(
            &format!("/api/folders/{}", dir(&server, &cookie, "Sales")),
            &cookie,
        )
        .json();
    assert_eq!(child(&sales, "CST")["only"], true);
    assert_eq!(child(&sales, "VAT")["only"], true);
    let mixed = dir(&server, &cookie, "Mixed");
    let tree = server.get(&format!("/api/folders/{mixed}"), &cookie).json();
    assert_eq!(child(&tree, "own")["only"], true);
    assert_eq!(child(&tree, "shared")["only"], false);

    // The rows of a panel say the same.
    let panel = server.get(&format!("/api/panel/{mixed}"), &cookie).json();
    assert_eq!(row(&panel, "own")["only"], true);
    assert_eq!(row(&panel, "shared")["only"], false);
    let panel = server.get("/api/panel/0", &cookie).json();
    assert_eq!(row(&panel, "Sales")["only"], true);
    assert_eq!(row(&panel, "Mixed")["only"], false);
}

/// UI bug from the screenshot thread: a kept row says that it is the one kept and where the copy
/// is, never "Also in Work copy (Main folder)", which names the copy as the Main folder.
#[test]
fn a_kept_row_says_which_is_kept_and_which_is_the_copy() {
    let place = Place::new();
    for f in ["a", "b", "c"] {
        place.put(
            &format!("Work/{f}.pdf"),
            &noise(f.len() as u64 + 60, 2000 + f.len()),
        );
        place.put(
            &format!("Work copy/{f}.pdf"),
            &noise(f.len() as u64 + 60, 2000 + f.len()),
        );
    }
    let (server, _) = serve(&place, "data", "", "");
    let cookie = server.login();
    server.scan(&cookie);
    let work = dir(&server, &cookie, "Work");
    let set = server.post(
        "/api/main/set",
        &cookie,
        &json!({"dir": work, "main": true}).to_string(),
    );
    assert_eq!(set.code, 200, "{}", String::from_utf8_lossy(&set.body));
    server.scan(&cookie);
    let top = server.get("/api/panel/0?limit=100", &cookie).json();
    let text = row(&top, "Work")["text"].as_str().unwrap().to_string();
    assert!(!text.contains("Work copy (Main folder)"), "{text}");
    assert!(text.starts_with("Kept here"), "{text}");
    assert!(text.contains("The copy is in Work copy"), "{text}");
}
