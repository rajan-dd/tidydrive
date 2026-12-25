//! The Folders tree after own actions, as each person sees it (ruling CX 5): the tree goes on
//! from its last counts, and still nobody gets a count or a name from a hidden folder or from
//! another person's folder. Made-up files only (file 13).

mod common;
#[path = "common/server.rs"]
mod server;

use common::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use server::*;
use std::time::{Duration, Instant};

const SAFETY: &str = "[safety]\nsnapshots='off'\nowner_name='Sam'\n";

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn press(server: &Server, owner: &str, body: Value) {
    let plan = server.post("/api/files/plan", owner, &body.to_string());
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    assert_eq!(plan["problem"].as_str().unwrap_or(""), "", "{plan}");
    let run = json!({"id": plan["id"], "confirm": plan["button"], "shown": true});
    let run = server.post("/api/files/run", owner, &run.to_string());
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    if let Some(job) = run.json()["job"].as_i64() {
        server.wait_for(owner, &format!("/api/files/jobs/{job}"), |j| {
            ["done", "failed"].contains(&j["state"].as_str().unwrap())
        });
    }
}

/// Every folder this person can open from the top, with its whole answer.
fn walk(server: &Server, who: &str, from: i64, out: &mut Vec<Value>) {
    let r = server.get(&format!("/api/tree/{from}"), who);
    assert_eq!(r.code, 200, "{from}: {}", String::from_utf8_lossy(&r.body));
    let tree = r.json();
    for child in tree["children"].as_array().unwrap() {
        walk(server, who, child["id"].as_i64().unwrap(), out);
    }
    out.push(tree);
}

fn seen(server: &Server, who: &str) -> Vec<Value> {
    let mut out = Vec::new();
    walk(server, who, 0, &mut out);
    out
}

fn at<'v>(all: &'v [Value], path: &str) -> &'v Value {
    all.iter()
        .map(|t| &t["folder"])
        .find(|f| f["path"] == path)
        .unwrap_or_else(|| panic!("no {path}"))
}

const DONE: &str = "SELECT NOT EXISTS(SELECT 1 FROM settings WHERE key='findings_owed')
    AND NOT EXISTS(SELECT 1 FROM changed_dirs WHERE not_before=0)";

/// After each own action, and after its pass, the owner, a viewer of everything, a viewer of
/// one folder and a family member get what a program that counts from nothing gives them, with
/// nothing from the hidden folder or from the other person's folder in it, and no scan runs.
#[test]
fn each_person_keeps_their_own_view_after_own_actions() {
    let place = Place::new();
    for i in 0..4u64 {
        place.put(&format!("Mira/p{i}.jpg"), &noise(i, 3000));
        place.put(&format!("Asha/own{i}.jpg"), &noise(100 + i, 3000));
        place.put(&format!("Shut/secret{i}.jpg"), &noise(200 + i, 3000));
        place.put(&format!("Open/o{i}.jpg"), &noise(300 + i, 3000));
    }
    place.put("Mira/sub/deep/x.jpg", &noise(200, 3000));
    // Its copy goes into `deep`, and leaves this view when `sub` moves: this folder itself is
    // not touched by the move, nor is `deep`.
    place.put("Mira/keep/k.jpg", &noise(400, 3000));
    let port = free_port();
    let extra = SAFETY.to_string();
    let (path, config) = config_file(&place, "data", port, "", &extra);
    let text = std::fs::read_to_string(&path).unwrap();
    let text = text.replacen("[root]\n", "[root]\nhidden_prefixes=['Shut']\n", 1);
    assert!(text.contains("hidden_prefixes=['Shut']"), "{text}");
    std::fs::write(&path, text).unwrap();
    let up = || {
        let s = launch(&path, port, &[]);
        let end = Instant::now() + Duration::from_secs(60);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < end, "the start");
            std::thread::sleep(Duration::from_millis(50));
        }
        s
    };
    let mut server = up();
    let owner = server.login();
    server.scan(&owner);
    let people = [
        ("the owner", owner.clone()),
        ("a viewer", server.person(&owner, "Tara", "viewer", &[])),
        (
            "a viewer of one folder",
            server.person(&owner, "Neha", "viewer", &["Mira"]),
        ),
        ("family", server.person(&owner, "Mira", "family", &["Mira"])),
    ];
    let conn: Connection = tidydrive::db::open(&config.db_path()).unwrap();
    let n = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    for (_, who) in &people {
        seen(&server, who);
    }
    // Copies between the views: from the hidden folder, from another person's folder, of one's
    // own files into both, and a folder that moves from one view into another.
    let acts = [
        json!({"action": "copy", "things": [rel("Shut/secret1.jpg")], "to": rel("Open")}),
        json!({"action": "copy", "things": [rel("Asha/own1.jpg")], "to": rel("Mira")}),
        json!({"action": "copy", "things": [rel("Mira/p1.jpg")], "to": rel("Asha")}),
        json!({"action": "copy", "things": [rel("Mira/p2.jpg")], "to": rel("Shut")}),
        json!({"action": "copy", "things": [rel("Mira/keep/k.jpg")], "to": rel("Mira/sub/deep")}),
        json!({"action": "move", "things": [rel("Mira/sub")], "to": rel("Shut")}),
        json!({"action": "move", "things": [rel("Shut/sub")], "to": rel("Asha")}),
        json!({"action": "rename", "things": [rel("Shut")], "name": hex_of(b"Shut away")}),
    ];
    let look = |server: &Server, what: &str| -> Vec<Vec<Value>> {
        people
            .iter()
            .map(|(name, who)| {
                let all = seen(server, who);
                let text = serde_json::to_string(&all).unwrap();
                assert!(
                    !text.contains("Shut"),
                    "{what}: {name} gets the hidden name"
                );
                if name.contains("one folder") || *name == "family" {
                    assert!(!text.contains("Asha"), "{what}: {name} gets another's name");
                    assert!(!text.contains("Open"), "{what}: {name} gets another's name");
                }
                all
            })
            .collect()
    };
    for (i, act) in acts.into_iter().enumerate() {
        let what = format!("action {i}");
        press(&server, &owner, act);
        let at_once = look(&server, &what);
        let end = Instant::now() + Duration::from_secs(90);
        while n(DONE) == 0 {
            assert!(Instant::now() < end, "{what}: the pass");
            std::thread::sleep(Duration::from_millis(50));
        }
        let after = look(&server, &what);
        drop(server);
        server = up();
        assert_eq!(look(&server, &what), after, "{what}: counted from nothing");
        // A copy only in a hidden folder, or in another's, is no copy in this person's view.
        for all in [&at_once, &after] {
            for (p, (name, _)) in people.iter().enumerate().skip(2) {
                let mine = &at(&all[p], "Mira")["roll"];
                let own = i64::from((4..=4).contains(&i)) * 2;
                assert!(
                    mine["copies"].as_i64().unwrap() <= own,
                    "{what}: {name}: {mine}"
                );
            }
        }
    }
    // The same words for a hidden folder and for one that never was.
    let shut = n("SELECT id FROM dirs WHERE name=CAST('Shut away' AS BLOB) AND generation>0");
    let asha = n("SELECT id FROM dirs WHERE name=CAST('Asha' AS BLOB)");
    for (name, who) in &people {
        let other: &[i64] = if name.contains("one folder") || *name == "family" {
            &[shut, asha]
        } else {
            &[shut]
        };
        let none = server.get("/api/tree/999999", who);
        for id in other {
            let r = server.get(&format!("/api/tree/{id}"), who);
            assert_eq!((r.code, &r.body), (none.code, &none.body), "{name}: {id}");
        }
    }
    assert_eq!(n("SELECT count(*) FROM runs"), 1, "no whole scan");
}

/// Security review of deploy 2, M1: while the findings that lost a copy are off the pages, a
/// person who never saw the other copy sees nothing change: a file that is the only one in their
/// view does not come to read "not checked yet", which would say that there was another.
#[test]
fn nobody_learns_of_a_copy_they_cannot_see_while_the_marks_are_written() {
    let place = Place::new();
    for i in 0..6u64 {
        place.put(&format!("Mira/p{i}.jpg"), &noise(i, 3000));
        place.put(&format!("Asha/q{i}.jpg"), &noise(i, 3000));
    }
    // Two of her own, and a third that she cannot see: hers stay copies of each other.
    for i in 20..26u64 {
        place.put(&format!("Mira/p{i}.jpg"), &noise(i, 3000));
        place.put(&format!("Mira/again/p{i}.jpg"), &noise(i, 3000));
        place.put(&format!("Asha/q{i}.jpg"), &noise(i, 3000));
    }
    // In two Main folders everybody is shown, and once where she sees nothing.
    for i in 40..48u64 {
        for top in ["Mira/trip", "Photos", "Albums", "Asha"] {
            place.put(&format!("{top}/t{i}.jpg"), &noise(i, 3000));
        }
    }
    // Each with enough of its own: of two that are nearly the same only one can be a Main folder.
    for i in 100..130u64 {
        place.put(&format!("Photos/own{i}.jpg"), &noise(i, 3000));
        place.put(&format!("Albums/own{i}.jpg"), &noise(i + 100, 3000));
    }
    place.put("Extra/e.jpg", &noise(60, 3000));
    // A whole copy of a folder of hers.
    for i in 30..33u64 {
        place.put(&format!("Mira/album/{i}.jpg"), &noise(i, 3000));
        place.put(&format!("Asha/album/{i}.jpg"), &noise(i, 3000));
    }
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        SAFETY,
        &[
            ("TIDYDRIVE_BLOCK", "2".into()),
            ("TIDYDRIVE_SLOW", "pass_block:700".into()),
        ],
    );
    let owner = server.login();
    server.scan(&owner);
    let people = [
        server.person(&owner, "Neha", "viewer", &["Mira"]),
        server.person(&owner, "Mira", "family", &["Mira"]),
    ];
    // They see `Mira/trip` as the others do, but look for the first time in the middle: nothing
    // counted before is kept for a view like theirs, so all is counted then.
    let late = server.person(&owner, "Omar", "viewer", &["Mira", "Extra"]);
    let conn: Connection = tidydrive::db::open(&config.db_path()).unwrap();
    let n = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    let mira = tidydrive::db::dir_at(&conn, root_id, b"Mira")
        .unwrap()
        .unwrap();
    tidydrive::db::set_setting(&conn, "shared_folders", r#"["Photos","Albums"]"#).unwrap();
    for main in ["Photos", "Albums"] {
        let dir = tidydrive::db::dir_at(&conn, root_id, main.as_bytes()).unwrap();
        let body = json!({"dir": dir, "main": true}).to_string();
        assert_eq!(server.post("/api/main/set", &owner, &body).code, 200);
    }
    assert_eq!(
        n("SELECT count(*) FROM folder_labels WHERE label='home'"),
        2
    );
    let view = |who: &str| -> String {
        let tree = seen(&server, who);
        let rolls: Vec<Value> = tree
            .iter()
            .map(|t| {
                let mut roll = t["folder"]["roll"].clone();
                // The size on the disk of all that is below, as in every version before: the
                // folder above hers gets smaller with the delete, whatever the marks say.
                roll.as_object_mut().unwrap().remove("size");
                roll
            })
            .collect();
        let r = server.get(&format!("/api/tree/{mira}/rows"), who).json();
        let again = r["rows"].as_array().unwrap().iter();
        let again = again.clone().find(|x| x["name"] == "again").unwrap()["id"]
            .as_i64()
            .unwrap();
        let inside = server.get(&format!("/api/tree/{again}/rows"), who).json();
        let trip = r["rows"].as_array().unwrap().iter();
        let trip = trip.clone().find(|x| x["name"] == "trip").unwrap()["id"]
            .as_i64()
            .unwrap();
        let mut proof =
            [again, trip].map(|d| server.get(&format!("/api/tree/{d}/proof"), who).json());
        for p in &mut proof {
            p.as_object_mut().unwrap().remove("scanAt");
        }
        // What she may clean up, and the words of a refusal.
        let plans = [
            json!({"kind": "folder", "dir": trip}),
            json!({"kind": "things", "things": [rel("Mira/again/p20.jpg")]}),
        ]
        .map(|ask| {
            let ask = json!({"ask": ask, "days": 30}).to_string();
            let mut plan = server.post("/api/cleanup/plan", who, &ask).json();
            for key in ["id", "expires"] {
                plan.as_object_mut().unwrap().remove(key);
            }
            plan
        });
        json!({"rolls": rolls, "rows": r["rows"], "onlyHere": r["onlyHere"],
            "copiesHere": r["copiesHere"], "again": inside["rows"], "proof": proof, "plans": plans})
        .to_string()
    };
    let trip = |who: &str| -> Value {
        let r = server.get(&format!("/api/tree/{mira}/rows"), who).json();
        let rows = r["rows"].as_array().unwrap();
        rows.iter().find(|x| x["name"] == "trip").unwrap()["roll"].clone()
    };
    let before: Vec<String> = people.iter().map(|p| view(p)).collect();
    let trip_before = trip(&people[0]);
    assert_eq!(trip_before["mainsCount"], 1, "{trip_before}");
    assert!(before[0].contains("\"rows\""), "{}", before[0]);
    let ask = json!({"ask": {"kind": "things", "things": [rel("Asha")]}, "days": 30});
    let plan = server
        .post("/api/cleanup/plan", &owner, &ask.to_string())
        .json();
    let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
    let run = server.post("/api/cleanup/run", &owner, &run.to_string());
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let end = Instant::now() + Duration::from_secs(90);
    let mut off = 0;
    while n(DONE) == 0 {
        assert!(Instant::now() < end, "the pass");
        let some = n("SELECT count(*) FROM groups_off");
        if some > 0 && off == 0 {
            assert_eq!(trip(&late), trip_before, "counted for the first time");
        }
        for (who, was) in people.iter().zip(&before) {
            assert_eq!(&view(who), was, "{some} findings are off the pages");
        }
        off = off.max(some);
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(off > 0, "no block was seen in the middle");
    for (who, was) in people.iter().zip(&before) {
        assert_eq!(&view(who), was, "afterwards");
    }
}
