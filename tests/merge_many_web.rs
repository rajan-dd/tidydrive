//! A set of merges through the server (group 3 T6, BL.3 g): refusals name nothing outside
//! what the person may see; a hidden, missing or other person's folder gets one same answer;
//! viewers may not merge; the set's card through the job route.

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod running;

use common::*;
use fix::*;
use running::*;
use serde_json::{Value, json};

/// Waits until the pass over the folders that the actions changed is over.
fn pass_over(conn: &rusqlite::Connection) {
    for _ in 0..600 {
        if !tidydrive::scan::owed::pass_due(conn).unwrap() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("the pass did not end");
}

fn id_of(server: &Server, cookie: &str, path: &str) -> i64 {
    let mut tree = server.get("/api/tree/0", cookie).json();
    let mut id = 0;
    for name in path.split('/') {
        let kids = tree["children"]
            .as_array()
            .or(tree["folders"].as_array())
            .cloned()
            .unwrap_or_default();
        let hit = kids
            .iter()
            .find(|k| k["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in {tree}"));
        id = hit["id"].as_i64().unwrap();
        tree = server.get(&format!("/api/tree/{id}"), cookie).json();
    }
    id
}

#[test]
fn refusals_of_a_set_are_one_same_answer_and_viewers_may_not() {
    let place = Place::new();
    place.put("Kids/Asha/K/k.jpg", &noise(1, 100));
    place.put("Kids/Asha/A/a.jpg", &noise(2, 100));
    place.put("Kids/Asha/Private/p.jpg", &noise(3, 100));
    place.put("Kids/Ravi/R/r.jpg", &noise(4, 100));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Kids/Asha/Private']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let viewer = server.person(&owner, "Tara", "viewer", &[]);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root: i64 = conn
        .query_row("SELECT id FROM roots", [], |r| r.get(0))
        .unwrap();
    let dir = |p: &str| {
        tidydrive::db::dir_at(&conn, root, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    let ask = |cookie: &str, others: Vec<i64>| {
        let r = server.post(
            "/api/copy/plan",
            cookie,
            &json!({"kind": "merge_many", "dir": dir("Kids/Asha/K"), "others": others}).to_string(),
        );
        (r.code, String::from_utf8_lossy(&r.body).into_owned())
    };
    let hidden = ask(&asha, vec![dir("Kids/Asha/A"), dir("Kids/Asha/Private")]);
    let missing = ask(&asha, vec![dir("Kids/Asha/A"), 999_999]);
    let other = ask(&asha, vec![dir("Kids/Asha/A"), dir("Kids/Ravi/R")]);
    assert_eq!(hidden.0, 404, "{}", hidden.1);
    assert_eq!(hidden, missing, "hidden and missing: one answer");
    assert_eq!(hidden, other, "another person's and missing: one answer");
    assert!(!hidden.1.contains("Private") && !other.1.contains("Ravi"));
    // A viewer may not merge at all.
    let r = server.post(
        "/api/copy/plan",
        &viewer,
        &json!({"kind": "merge_many", "dir": dir("Kids/Asha/K"), "others": [dir("Kids/Asha/A")]})
            .to_string(),
    );
    assert_eq!(r.code, 403, "{}", String::from_utf8_lossy(&r.body));
    // Her own two folders: a Plan; the press; the set's card through the job route.
    let r = server.post(
        "/api/copy/plan",
        &asha,
        &json!({"kind": "merge_many", "dir": dir("Kids/Asha/K"), "others": [dir("Kids/Asha/A")]})
            .to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let plan: Value = r.json();
    assert_eq!(plan["kind"], "merge_many");
    assert_eq!(plan["pairs"].as_array().unwrap().len(), 1);
    let r = server.post(
        "/api/copy/run",
        &asha,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.json()["jobs"].as_array().unwrap().len(), 1);
    let card = server.wait_for(&asha, &format!("/api/copy/jobs/{}", plan["id"]), |j| {
        j["set"]["words"]
            .as_str()
            .is_some_and(|w| w.contains("1 done"))
    });
    assert_eq!(card["kind"], "merge_many");
    let _ = id_of;
}

/// P4 change list 1, item 4: once a folder of the set is out of the reader's sight, they are
/// told no name from it and no figure: not the job's own files and bytes, not the merges' own,
/// and nothing of what became of the name.
#[test]
fn a_set_with_a_folder_out_of_sight_tells_no_name_and_no_figure() {
    let place = Place::new();
    place.put("Kids/Asha/K/k.jpg", &noise(1, 100));
    place.put("Kids/Asha/A/a.jpg", &noise(2, 300));
    place.put("Kids/Asha/B/b.jpg", &noise(3, 500));
    let (server, config) = serve_root(&place, "", &safety_extra(""), &[]);
    let owner = server.login();
    server.scan(&owner);
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let dir = |p: &str| id_of(&server, &owner, p);
    let r = server.post(
        "/api/copy/plan",
        &asha,
        &json!({"kind": "merge_many", "dir": dir("Kids/Asha/K"), "others": [dir("Kids/Asha/A"), dir("Kids/Asha/B")], "name": "Album"})
            .to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let plan: Value = r.json();
    let r = server.post(
        "/api/copy/run",
        &asha,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let at = format!("/api/copy/jobs/{}", plan["id"]);
    let seen = server.wait_for(&asha, &at, |j| {
        j["set"]["words"]
            .as_str()
            .is_some_and(|w| w.contains("2 done"))
    });
    assert!(seen["set"]["nameWords"].is_string(), "{seen}");
    assert_eq!(seen["set"]["merges"][0]["doneFiles"], 1, "{seen}");
    // Asha's folders are others now.
    conn.execute(
        "UPDATE people SET folders='[\"Kids/Ravi\"]' WHERE name='Asha'",
        [],
    )
    .unwrap();
    let card = server.get(&at, &asha).json();
    let list = server.get("/api/copy/jobs", &asha).json();
    assert!(card["set"]["nameWords"].is_null(), "{card}");
    for job in list.as_array().unwrap().iter().chain([&card]) {
        for figure in ["files", "bytes", "doneFiles", "doneBytes", "clonedBytes"] {
            assert_eq!(job[figure], 0, "{figure}: {job}");
        }
        for merge in job["set"]["merges"].as_array().into_iter().flatten() {
            assert_eq!(merge["files"], 0, "{job}");
            assert_eq!(merge["doneFiles"], 0, "{job}");
        }
        let told = job.to_string();
        assert!(!told.contains("Kids") && !told.contains("Album"), "{told}");
    }
    // The owner is told all of it, as before.
    let card = server.get(&at, &owner).json();
    assert!(card["set"]["nameWords"].is_string(), "{card}");
}

/// The folders a finished scan listed, as names; None for a whole scan.
fn scope_names(scope: &Option<String>) -> Option<std::collections::BTreeSet<String>> {
    scope.as_ref().map(|s| {
        serde_json::from_str::<Vec<String>>(s)
            .unwrap()
            .iter()
            .map(|h| String::from_utf8(hex::decode(h).unwrap()).unwrap())
            .collect()
    })
}

/// Planning BQ a, on the merged group 3 (T6's sets with T3b's scan of two folders): a set of
/// three merges through the server and its worker. Each merge's scan lists its own two folders
/// (the folder that goes and the folder that stays) and no others: two merges into one folder
/// never share a scan (`may_share`: they hold the same folder). No merge moves anything to the
/// Safe Bin before a scan that began after its copies and listed both its folders has finished.
/// The last merge gives the new name. Once no merge is left, the pass over the changed
/// folders follows, and no whole scan (ruling CO): a file made by another program outside the
/// merges' folders after the first scan waits for the nightly one.
/// Group 3 panel: a merge that waited its turn first scans its own two folders again (code
/// MUST 1), and every order here is checked by run ids, the job's own journal order and a
/// watcher of the queue, not by times in whole seconds (code SHOULD 3).
#[test]
fn a_set_of_three_merges_scans_each_merges_two_folders_and_no_whole_scan_follows() {
    let place = Place::new();
    for (p, seed, len) in [
        ("K/k1.jpg", 1u64, 1500usize),
        ("K/k2.jpg", 2, 1600),
        ("A/a1.jpg", 10, 2500),
        ("A/x.jpg", 99, 2700),
        ("A/in K.jpg", 1, 1500),
        ("B/b1.jpg", 20, 2600),
        ("B/x.jpg", 99, 2700),
        ("B/k1.jpg", 21, 1800),
        ("C/c1.jpg", 30, 2900),
        ("C/in K too.jpg", 2, 1600),
        ("Elsewhere/doc.txt", 40, 3000),
    ] {
        place.put(p, &noise(seed, len));
    }
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    // Made by hand after the first scan, outside every merge's folders: only a whole scan finds it.
    place.put("Elsewhere/late.txt", &noise(41, 3000));
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root: i64 = conn
        .query_row("SELECT id FROM roots", [], |r| r.get(0))
        .unwrap();
    let dir = |p: &str| {
        tidydrive::db::dir_at(&conn, root, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    let first_scan: i64 = conn
        .query_row("SELECT max(id) FROM runs WHERE state='done'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let r = server.post(
        "/api/copy/plan",
        &owner,
        &json!({"kind": "merge_many", "dir": dir("K"), "others": [dir("A"), dir("B"), dir("C")],
                "name": "Album", "days": 30})
        .to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let plan: Value = r.json();
    // A watcher of the queue while it runs: a whole scan begun while a merge of the set is
    // not over is a fault. It looks every few milliseconds until told to stop.
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watcher = {
        let stop = stop.clone();
        let db = config.db_path();
        std::thread::spawn(move || {
            let conn = tidydrive::db::open(&db).unwrap();
            let mut faults = Vec::new();
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let (whole, live): (i64, i64) = conn
                    .query_row(
                        &format!(
                            "SELECT (SELECT count(*) FROM runs WHERE id>?1 AND scope IS NULL),
                                    (SELECT count(*) FROM copy_jobs WHERE state IN {})",
                            tidydrive::safe::copy::LIVE
                        ),
                        [first_scan],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap_or((0, 0));
                if whole > 0 && live > 0 {
                    faults.push(format!("a whole scan while {live} merge(s) were not over"));
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            faults
        })
    };
    let r = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let jobs: Vec<i64> = r.json()["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j.as_i64().unwrap())
        .collect();
    assert_eq!(jobs.len(), 3);
    server.wait_for(&owner, &format!("/api/copy/jobs/{}", plan["id"]), |j| {
        j["set"]["words"]
            .as_str()
            .is_some_and(|w| w.contains("3 done"))
    });

    // The pass that follows once no merge is left.
    type Run = (i64, Option<String>, String);
    pass_over(&conn);
    let runs: Vec<Run> = conn
        .prepare("SELECT id,scope,state FROM runs WHERE id>?1 ORDER BY id")
        .unwrap()
        .query_map([first_scan], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let faults = watcher.join().unwrap();
    assert!(faults.is_empty(), "{faults:?} {runs:?}");
    for run in &runs {
        assert_eq!(run.2, "done", "{runs:?}");
    }
    let names = |a: &str, b: &str| Some([a, b].map(String::from).into());
    // Merge 1's scan after its copies; for merges 2 and 3, a scan of their own two folders
    // before their turn and one after their copies; no whole scan. Never shared.
    let want = [
        names("A", "K"),
        names("B", "K"),
        names("B", "K"),
        names("C", "K"),
        names("C", "K"),
    ];
    assert_eq!(
        runs.iter().map(|r| scope_names(&r.1)).collect::<Vec<_>>(),
        want,
        "{runs:?}"
    );
    let ids: Vec<i64> = runs.iter().map(|r| r.0).collect();
    // For merge k: its scan before its turn (none for the first), its scan after its copies.
    let before = [None, Some(ids[1]), Some(ids[3])];
    let after = [ids[0], ids[2], ids[4]];

    let journal = tidydrive::safe::journal::Journal::copies(&config.data_dir);
    for (k, id) in jobs.iter().enumerate() {
        let (state, result): (String, String) = conn
            .query_row(
                "SELECT state,result FROM copy_jobs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, "done", "merge {id}: {result}");
        let result: Value = serde_json::from_str(&result).unwrap();
        let copied_at = result["copiedAt"]
            .as_i64()
            .unwrap_or_else(|| panic!("{result}"));
        // Its scan before its turn came before its copies; the one after, after them.
        if let Some(b) = before[k] {
            assert!(
                b <= copied_at,
                "merge {id}: scan {b} before its turn, copies at {copied_at}"
            );
            assert!(
                b > after[k - 1],
                "merge {id}: its scan before its turn began after the merge before it was scanned"
            );
        }
        assert!(
            after[k] > copied_at,
            "merge {id}: scan {} after its copies ({copied_at})",
            after[k]
        );
        // In its own journal, in order: the scan that counted for it, then its Safe Bin step.
        let lines = journal.lines(*id);
        let at = |key: &str| lines.iter().position(|l| l.get(key).is_some());
        let scanned = at("scanned").unwrap_or_else(|| panic!("merge {id}: no scanned line"));
        let bin = at("binPlan").unwrap_or_else(|| panic!("merge {id}: no Safe Bin step"));
        assert!(
            scanned < bin,
            "merge {id}: the Safe Bin step before its scan"
        );
        assert_eq!(
            lines[scanned]["scanned"].as_i64(),
            Some(after[k]),
            "merge {id}"
        );
        assert!(result["batch"].is_string(), "merge {id}: {result}");
    }
    // Only the last merge renames.
    let renamed = |id: i64| -> Value {
        let r: String = conn
            .query_row("SELECT result FROM copy_jobs WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        serde_json::from_str::<Value>(&r).unwrap()["renamed"].clone()
    };
    assert!(renamed(jobs[0]).is_null() && renamed(jobs[1]).is_null());
    assert!(renamed(jobs[2]).is_string());
    assert!(place.root().join("Album").is_dir());
    assert!(!place.root().join("K").exists());
    // What the merges did is in the index; the file made outside is not yet.
    let checked: i64 = conn
        .query_row(
            "SELECT count(*) FROM files WHERE name=CAST('c1.jpg' AS BLOB) AND status='ok'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(checked, 1, "the pass checked what the last merge brought");
    let late: i64 = conn
        .query_row(
            "SELECT count(*) FROM files WHERE name=CAST('late.txt' AS BLOB) AND status='ok'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(late, 0, "no whole scan ran");
}

/// Group 3 panel round 2, code SHOULD: when the scan of a waiting merge's folders before its
/// turn fails (here a test step makes it fail), that merge is skipped with words and nothing
/// of it is done; it does not stay in the queue holding its folders; the set's card says so,
/// and the pass after the queue still comes, with no whole scan.
#[test]
fn a_merge_whose_scan_before_its_turn_fails_is_skipped_with_words() {
    let place = Place::new();
    for (p, seed, len) in [
        ("K/k1.jpg", 1u64, 1500usize),
        ("A/a1.jpg", 10, 2500),
        ("B/b1.jpg", 20, 2600),
    ] {
        place.put(p, &noise(seed, len));
    }
    let (server, config) = serve_root(
        &place,
        "",
        &safety_extra(""),
        &[("TIDYDRIVE_FAILSTEP", "scan_before_turn:1".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root: i64 = conn
        .query_row("SELECT id FROM roots", [], |r| r.get(0))
        .unwrap();
    let dir = |p: &str| {
        tidydrive::db::dir_at(&conn, root, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    let r = server.post(
        "/api/copy/plan",
        &owner,
        &json!({"kind": "merge_many", "dir": dir("K"), "others": [dir("A"), dir("B")], "days": 30})
            .to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let plan: Value = r.json();
    let r = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let jobs: Vec<i64> = r.json()["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j.as_i64().unwrap())
        .collect();
    let card = server.wait_for(&owner, &format!("/api/copy/jobs/{}", plan["id"]), |j| {
        j["set"]["words"]
            .as_str()
            .is_some_and(|w| w.contains("1 done, 1 skipped"))
    });
    let state_of = |id: i64| -> (String, String) {
        conn.query_row(
            "SELECT state,coalesce(message,'') FROM copy_jobs WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    };
    assert_eq!(state_of(jobs[0]).0, "done", "{card}");
    let (state, words) = state_of(jobs[1]);
    assert_eq!(state, "skipped", "{words}");
    assert!(
        words.contains("The scan of its folders failed") && words.contains("Nothing was done"),
        "{words}"
    );
    assert!(place.root().join("B/b1.jpg").exists());
    assert!(!place.root().join("K/b1.jpg").exists());
    // The queue is empty: the pass after it comes, and no whole scan.
    pass_over(&conn);
    let whole: i64 = conn
        .query_row("SELECT count(*) FROM runs WHERE scope IS NULL", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(whole, 1, "only the first scan");
}
