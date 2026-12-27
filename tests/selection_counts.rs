//! What the bar says for ticks (T11 items 26 and 35): a file that waits in the Safe Bin is not
//! counted; family and a viewer of some folders get a count and a size of what is inside their
//! own view, and nothing that could tell of what they cannot see. Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};

struct Ids {
    conn: rusqlite::Connection,
    root: i64,
}

impl Ids {
    fn new(config: &tidydrive::config::Config) -> Ids {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        let root = conn
            .query_row("SELECT id FROM roots", [], |r| r.get(0))
            .unwrap();
        Ids { conn, root }
    }
    fn dir(&self, path: &str) -> i64 {
        tidydrive::db::dir_at(&self.conn, self.root, path.as_bytes())
            .unwrap()
            .unwrap()
    }
    fn file(&self, dir: &str, name: &str) -> i64 {
        self.conn
            .query_row(
                "SELECT id FROM files WHERE dir_id=?1 AND CAST(name AS TEXT)=?2",
                rusqlite::params![self.dir(dir), name],
                |r| r.get(0),
            )
            .unwrap()
    }
}

fn ask(server: &Server, cookie: &str, body: Value) -> Value {
    let r = server.post("/api/selection", cookie, &body.to_string());
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()
}

#[test]
fn what_waits_in_the_safe_bin_is_not_counted() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    place.put("Photos/b.jpg", &noise(2, 3000));
    place.put("Photos/Old/0.jpg", &noise(3, 3000));
    place.put("Photos/Old/1.jpg", &noise(4, 3000));
    // The only other copy of b.jpg goes to the Safe Bin: b.jpg has none left.
    place.put("Spare/b.jpg", &noise(2, 3000));
    // The rows stay until the pass, as after a very big delete.
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILSTEP", "bin_rows:1+".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let ids = Ids::new(&config);
    let photos = ids.dir("Photos");
    assert_eq!(ask(&server, &owner, json!({"dirs": [photos]}))["files"], 4);

    let things: Vec<Value> = ["Photos/Old", "Photos/a.jpg", "Spare/b.jpg"]
        .iter()
        .map(|p| json!({"place": "archive", "rel": hex_of(p.as_bytes())}))
        .collect();
    let plan = server.post(
        "/api/cleanup/plan",
        &owner,
        &json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    let mut run = json!({"plan": plan["id"], "confirm": plan["button"]});
    if plan["typed"] == true {
        run["typed"] = json!("MOVE");
    }
    let ran = server.post("/api/cleanup/run", &owner, &run.to_string());
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));

    let got = ask(&server, &owner, json!({"dirs": [photos]}));
    assert_eq!(
        (&got["files"], &got["folders"], &got["without"]),
        (&json!(1), &json!(1), &json!(1)),
        "{got}"
    );
}

#[test]
fn family_and_a_viewer_of_some_count_their_own_folders_only() {
    let place = Place::new();
    place.put("Kids/Asha/a.jpg", &noise(1, 100));
    place.put("Kids/Asha/b.jpg", &noise(2, 200));
    place.put("Kids/Asha/Private/p.jpg", &noise(3, 400));
    place.put("Kids/Ravi/r.jpg", &noise(4, 800));
    place.put("Kids/Ravi/Album/s.jpg", &noise(5, 1600));
    // Also a copy of Asha's a.jpg where Asha cannot look.
    place.put("Owner/a.jpg", &noise(1, 100));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Kids/Asha/Private']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let neha = server.person(&owner, "Neha", "viewer", &["Kids/Asha"]);
    let ids = Ids::new(&config);
    for cookie in [&asha, &neha] {
        // A folder on the way to theirs: only their own is counted, and the whole answer is
        // these three figures.
        let got = ask(&server, cookie, json!({"dirs": [ids.dir("Kids")]}));
        assert_eq!(got, json!({"files": 2, "folders": 1, "bytes": 300}));
        // Another person's things by their ids, a hidden folder's, and ids that name nothing:
        // one same answer.
        let none = ask(
            &server,
            cookie,
            json!({"files": [999_999], "dirs": [888_888]}),
        );
        assert_eq!(none, json!({"files": 0, "folders": 0, "bytes": 0}));
        for body in [
            json!({"dirs": [ids.dir("Kids/Ravi")]}),
            json!({"files": [ids.file("Kids/Ravi", "r.jpg"), ids.file("Owner", "a.jpg")]}),
            json!({"files": [ids.file("Kids/Asha/Private", "p.jpg")], "dirs": [ids.dir("Kids/Asha/Private")]}),
        ] {
            assert_eq!(ask(&server, cookie, body), none);
        }
    }
}
