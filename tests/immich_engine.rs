//! T15, the one engine change (ROUTE-PLAN-IMMICH section 4 row 14, section 7 test 31):
//! `Engine::things_each` runs, for one thing at a time, exactly the per-thing checks of the
//! Delete Plan (`things_body`), from the same code. For 200 seeded random sets: a set whose every
//! item passes `things_each` is never refused by the Plan, and a set with a refused item is
//! refused by the Plan in the words of one of its refused items; an item alone is refused by
//! both in the same words. Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;

use common::*;
use running::*;
use serde_json::json;
use tidydrive::safe::clock::FakeClock;
use tidydrive::safe::ops::plan::RefWire;
use tidydrive::safe::plan::Ask;
use tidydrive::safe::{Engine, Refusal, Who};

fn wire(rel: &str) -> RefWire {
    RefWire::archive(rel.as_bytes())
}

fn plan_words(engine: &Engine, conn: &rusqlite::Connection, rels: &[&str]) -> Result<(), String> {
    let things: Vec<serde_json::Value> = rels
        .iter()
        .map(|r| json!({"place": "archive", "rel": hex_of(r.as_bytes())}))
        .collect();
    let ask: Ask = serde_json::from_value(json!({"kind": "things", "things": things})).unwrap();
    match engine.plan(conn, &Who::Owner, &ask, 30) {
        Ok(_) => Ok(()),
        Err(e) => Err(e
            .downcast::<Refusal>()
            .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"))
            .text),
    }
}

#[test]
fn things_each_matches_things_body() {
    let place = Place::new();
    let pool: Vec<String> = [
        "Photos/0.jpg",
        "Photos/1.jpg",
        "Photos/2.jpg",
        "Photos/3.jpg",
        "Photos/4.jpg",
        "Keep/k.jpg",
        "Keep/l.jpg",
        "Old/o.jpg",
        "Spare/busy.jpg",
        "Spare/free.jpg",
        "Work/notes.txt",
        "Documents/d.txt",
    ]
    .iter()
    .map(|s| s.to_string())
    .chain(
        ["Trip 2019", "Backup 2019", "Owner/Album"]
            .iter()
            .map(|s| s.to_string()),
    )
    .collect();
    for (i, p) in pool.iter().enumerate() {
        if p.contains('.') {
            place.put(p, &noise(100 + i as u64, 300));
        } else {
            place.put(&format!("{p}/a.jpg"), &noise(200 + i as u64, 300));
            place.put(&format!("{p}/b.jpg"), &noise(300 + i as u64, 300));
        }
    }
    // A folder that holds a protected file.
    place.put("Backup 2019/Keep/x.jpg", &noise(400, 300));
    let (server, config) = serve_root(
        &place,
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    for body in [
        json!({"kind": "tree", "path": "Keep"}),
        json!({"kind": "tree", "path": "Backup 2019/Keep"}),
    ] {
        let r = server.post("/api/protect", &owner, &body.to_string());
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    }
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let old: i64 = conn
        .query_row(
            "SELECT id FROM dirs WHERE name=?1",
            [b"Old".as_slice()],
            |r| r.get(0),
        )
        .unwrap();
    let r = server.post(
        "/api/leave-alone",
        &owner,
        &json!({"dir": old, "label": "Program data"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let busy = json!({
        "by": "owner", "action": "delete", "to": null, "instant": false, "needs_dialog": true,
        "typed": false, "button": "Move", "lines": [], "files": 1, "bytes": 300, "counting": false,
        "problem": "", "left_out": [],
        "things": [{"r": {"place": "archive", "rel": hex_of(b"Spare/busy.jpg")}, "place": "archive",
                    "path": hex_of(b"Spare/busy.jpg"), "shown": "Spare/busy.jpg", "folder": false,
                    "dev": 0, "ino": 0, "size": 300, "mtime_ns": 0}],
    });
    conn.execute(
        "INSERT INTO file_jobs(action,who,state,step,body,place_from,place_to,created,expires,files,bytes)
         VALUES('delete','{\"key\":\"owner\",\"name\":\"Sam\",\"id\":0,\"folders\":[]}','running','bin',?1,'archive','',1,1,1,300)",
        [busy.to_string()],
    )
    .unwrap();
    let engine = Engine::new(&config, FakeClock::at(tidydrive::db::now()));
    // Each alone: the same answer, word for word.
    let mut refused_alone = 0;
    for p in &pool {
        let each = engine.things_each(&conn, &[wire(p)]).unwrap();
        assert_eq!(each.len(), 1);
        let body = plan_words(&engine, &conn, &[p.as_str()]);
        assert_eq!(each[0].clone().map_err(|r| r.text), body, "{p}");
        refused_alone += usize::from(body.is_err());
    }
    assert!(
        refused_alone >= 5,
        "the pool must hold refused things: {refused_alone}"
    );
    // 200 seeded random sets.
    let mut seed: u64 = std::env::var("TIDYDRIVE_TEST_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(15);
    let mut next = || {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize
    };
    let (mut passed, mut refused) = (0, 0);
    for _ in 0..200 {
        let n = 1 + next() % 6;
        let mut set: Vec<&str> = Vec::new();
        while set.len() < n {
            let p = pool[next() % pool.len()].as_str();
            if !set.contains(&p) {
                set.push(p);
            }
        }
        let wires: Vec<RefWire> = set.iter().map(|p| wire(p)).collect();
        let each = engine.things_each(&conn, &wires).unwrap();
        assert_eq!(each.len(), set.len());
        let words: Vec<String> = each
            .iter()
            .filter_map(|e| e.clone().err().map(|r| r.text))
            .collect();
        match plan_words(&engine, &conn, &set) {
            Ok(()) => {
                assert!(
                    words.is_empty(),
                    "{set:?}: the Plan was made, but things_each refused {words:?}"
                );
                passed += 1;
            }
            Err(text) => {
                assert!(
                    words.contains(&text),
                    "{set:?}: the Plan said '{text}', things_each said {words:?}"
                );
                refused += 1;
            }
        }
    }
    assert!(
        passed > 10 && refused > 10,
        "{passed} passed, {refused} refused"
    );
}
