//! The file actions of a family member (T10; 03 section 10), through the server: rename, move,
//! copy, delete, Undo, their jobs and their History, each with the rights they have now, and
//! what a refusal never tells. Made-up names only (file 13).

mod common;
#[path = "common/family.rs"]
mod home_kit;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use home_kit::*;
use running::*;
use serde_json::json;
use std::time::{Duration, Instant};
use tidydrive::places::ONLY_YOURS;
use tidydrive::safe::ops::guard::SETTINGS_HOLD;
use tidydrive::safe::told::NOT_YOURS_NOW;

#[test]
fn family_change_what_is_in_their_own_folders_and_nothing_else() {
    let h = home(
        &[
            ("Kids/Asha/a.jpg", 1),
            ("Kids/Asha/Album/b.jpg", 2),
            ("Kids/Ravi/c.jpg", 3),
            ("Shared/d.jpg", 4),
            ("Photos/e.jpg", 5),
        ],
        &[],
    );
    let ok = |r: Reply| assert_eq!(r.code, 200, "{}", text(&r));
    ok(h.act(
        &h.asha,
        json!({"action": "new_folder", "to": rel("Kids/Asha"), "name": hex_of(b"Trip 2020")}),
    ));
    ok(h.act(&h.asha, rename("Kids/Asha/a.jpg", "first.jpg")));
    ok(h.act(
        &h.asha,
        put(
            "move",
            &["Kids/Asha/first.jpg", "Kids/Asha/Album"],
            "Kids/Asha/Trip 2020",
        ),
    ));
    assert!(h.has("Kids/Asha/Trip 2020/first.jpg") && h.has("Kids/Asha/Trip 2020/Album/b.jpg"));
    // A copy from the shared folder into their own.
    let copied = h.job(&h.asha, put("copy", &["Shared/d.jpg"], "Kids/Asha"));
    assert_eq!(copied["state"], "done", "{copied}");
    assert!(h.has("Kids/Asha/d.jpg") && h.has("Shared/d.jpg"));

    // Theirs to look at, not to change; and a place that is not theirs at all.
    for ask in [
        rename("Shared/d.jpg", "x.jpg"),
        rename("Kids/Asha", "Mine"),
        rename("Kids/Ravi/c.jpg", "x.jpg"),
        put("move", &["Shared/d.jpg"], "Kids/Asha"),
        put("move", &["Kids/Asha/d.jpg"], "Shared"),
        put("copy", &["Kids/Asha/d.jpg"], "Kids/Ravi"),
        put("move", &["Kids/Asha/d.jpg"], "Photos"),
    ] {
        refused(&h.act(&h.asha, ask.clone()), 403, ONLY_YOURS);
    }
    // Copying from a place they may not look at.
    let peek = h.act(&h.asha, put("copy", &["Kids/Ravi/c.jpg"], "Kids/Asha"));
    assert_eq!(peek.code, 403, "{}", text(&peek));
    assert!(!h.has("Kids/Asha/c.jpg"));
    for path in ["Shared/d.jpg", "Kids/Ravi/c.jpg", "Kids/Asha"] {
        refused(&h.delete_plan(&h.asha, &[path]), 403, ONLY_YOURS);
    }
    assert!(h.has("Shared/d.jpg") && h.has("Kids/Ravi/c.jpg") && h.has("Kids/Asha/d.jpg"));
}

#[test]
fn one_sentence_for_every_folder_a_setting_names() {
    let h = home(
        &[
            ("Kids/Asha/Old/Private/p.jpg", 1),
            ("Kids/Asha/Work/Ravi/r.jpg", 2),
            ("Kids/Asha/Photos/m.jpg", 3),
            ("Shared/Trip 2019/Private/q.jpg", 4),
            ("Shared/Trip 2019/s.jpg", 5),
        ],
        &[],
    );
    h.person(&h.sam, "Ravi", "family", &["Kids/Asha/Work/Ravi"]);
    // One holds a hidden folder, the other another person's own folder.
    for path in ["Kids/Asha/Old", "Kids/Asha/Work"] {
        refused(&h.act(&h.asha, rename(path, "New")), 403, SETTINGS_HOLD);
        refused(
            &h.act(&h.asha, put("move", &[path], "Kids/Asha/Photos")),
            403,
            SETTINGS_HOLD,
        );
        refused(&h.delete_plan(&h.asha, &[path]), 403, SETTINGS_HOLD);
    }
    refused(
        &h.act(&h.asha, put("copy", &["Shared/Trip 2019"], "Kids/Asha")),
        403,
        SETTINGS_HOLD,
    );
    // The hidden folder itself answers as one of the folders that are not theirs.
    refused(
        &h.act(&h.asha, rename("Kids/Asha/Old/Private", "x")),
        403,
        ONLY_YOURS,
    );
    // The owner still reads which it is.
    let own = h.delete_plan(&h.sam, &["Kids/Asha/Work"]);
    assert!(text(&own).contains("Ravi's own folder"), "{}", text(&own));
}

/// Never an only copy, and never a word of a copy out of their sight.
#[test]
fn a_family_delete_takes_only_what_stays_somewhere_they_can_see() {
    let h = home(
        &[
            ("Kids/Asha/extra.jpg", 1),
            ("Shared/extra.jpg", 1),
            ("Kids/Asha/only.jpg", 2),
            ("Kids/Asha/away.jpg", 3),
            ("Kids/Ravi/away.jpg", 3),
            ("Kids/Asha/empty.txt", 0),
            ("Kids/Asha/Some/only.jpg", 4),
            ("Kids/Asha/Some/extra.jpg", 1),
            ("Kids/Asha/linked.jpg", 5),
            ("Kids/Asha/twice.jpg", 6),
            ("Kids/Asha/Two/none.txt", 0),
        ],
        &[],
    );
    h.place.link("Kids/Asha/linked.jpg", "Kids/Ravi/linked.jpg");
    h.place
        .link("Kids/Asha/twice.jpg", "Kids/Asha/Album/twice.jpg");
    h.scan(&h.sam);
    let words = |path: &str, name: &str| {
        let r = h.delete_plan(&h.asha, &[path]);
        assert_eq!(r.code, 403, "{path}: {}", text(&r));
        text(&r).replace(name, "NAME")
    };
    // The same words with no copy, with one in another person's folder, and with another name there.
    let only = words("Kids/Asha/only.jpg", "only.jpg");
    assert_eq!(only, words("Kids/Asha/away.jpg", "away.jpg"));
    assert_eq!(only, words("Kids/Asha/linked.jpg", "linked.jpg"));
    let folder = words("Kids/Asha/Some", "Some");
    assert!(!folder.contains("Ravi"), "{folder}");
    // One of several refuses all of it, and nothing moved.
    assert_eq!(
        h.delete_plan(&h.asha, &["Kids/Asha/extra.jpg", "Kids/Asha/only.jpg"])
            .code,
        403
    );
    for gone in ["extra.jpg", "empty.txt", "twice.jpg", "Two"] {
        let path = format!("Kids/Asha/{gone}");
        let r = h.delete(&h.asha, &[&path]);
        assert_eq!(r.code, 200, "{gone}: {}", text(&r));
        assert!(!h.has(&path), "{gone}");
    }
    for stays in [
        "only.jpg",
        "away.jpg",
        "linked.jpg",
        "Some/only.jpg",
        "Some/extra.jpg",
        "Album/twice.jpg",
    ] {
        assert!(h.has(&format!("Kids/Asha/{stays}")), "{stays}");
    }
    assert!(h.has("Shared/extra.jpg") && h.has("Kids/Ravi/away.jpg"));
    // The owner may, as before.
    assert_eq!(h.delete(&h.sam, &["Kids/Asha/only.jpg"]).code, 200);
}

/// The last copy in sight goes out of sight between the Plan and the run: it stays.
#[test]
fn a_copy_that_left_their_sight_since_the_plan_keeps_nothing() {
    let h = home(&[("Kids/Asha/extra.jpg", 1), ("Shared/extra.jpg", 1)], &[]);
    let plan = h.delete_plan(&h.asha, &["Kids/Asha/extra.jpg"]).json();
    assert_eq!(
        h.post("/api/people/shared", &h.sam, r#"{"folders": []}"#)
            .code,
        200
    );
    let ran = h.post(
        "/api/cleanup/run",
        &h.asha,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(ran.code, 409, "{}", text(&ran));
    assert!(h.has("Kids/Asha/extra.jpg"));
}

/// A folder that is a whole copy of a Main folder in sight goes; with a new file in it, it stays.
#[test]
fn a_whole_copy_goes_and_a_file_nobody_checked_keeps_it() {
    let h = home(
        &[
            ("Kids/Asha/Photos/a.jpg", 1),
            ("Kids/Asha/Photos/b.jpg", 2),
            ("Kids/Asha/Spare/a.jpg", 1),
            ("Kids/Asha/Spare/b.jpg", 2),
            ("Kids/Asha/Keep/a.jpg", 1),
        ],
        &[],
    );
    let conn = tidydrive::db::open(&h.config.db_path()).unwrap();
    let root: i64 = conn
        .query_row("SELECT id FROM roots", [], |r| r.get(0))
        .unwrap();
    let main = tidydrive::db::dir_at(&conn, root, b"Kids/Asha/Photos")
        .unwrap()
        .unwrap();
    let set = h.post(
        "/api/homes/set",
        &h.asha,
        &json!({"dir": main, "label": "home"}).to_string(),
    );
    assert_eq!(set.code, 200, "{}", text(&set));
    let gone = h.delete(&h.asha, &["Kids/Asha/Spare"]);
    assert_eq!(gone.code, 200, "{}", text(&gone));
    assert!(!h.has("Kids/Asha/Spare") && h.has("Kids/Asha/Photos/b.jpg"));
    h.place.put("Kids/Asha/Keep/new.jpg", &noise(9, 300));
    let new = h.delete_plan(&h.asha, &["Kids/Asha/Keep"]);
    assert_eq!(new.code, 403, "{}", text(&new));
    assert!(text(&new).contains("new.jpg"), "{}", text(&new));
}

/// A delete of more than 200 files is a job of theirs; another person's page never shows it.
#[test]
fn a_big_delete_is_their_own_job() {
    let mut files = many("Kids/Asha/Old", 100);
    files.extend(many("Shared/Album", 100));
    let h = home(&listed(&files), &[]);
    let ravi = h.person(&h.sam, "Ravi", "family", &["Kids/Ravi"]);
    let paths: Vec<&str> = files[..201].iter().map(|f| f.0.as_str()).collect();
    let r = h.delete(&h.asha, &paths);
    assert_eq!(r.code, 200, "{}", text(&r));
    let id = r.json()["job"]
        .as_i64()
        .unwrap_or_else(|| panic!("a job: {}", text(&r)));
    let done = h.ended(&h.asha, id);
    assert_eq!(done["state"], "done", "{done}");
    assert!(paths.iter().all(|p| !h.has(p)));
    // To Ravi it is a job that is not there.
    assert_eq!(h.get("/api/files/jobs", &ravi).json()["jobs"], json!([]));
    let (its, none) = (
        h.get(&format!("/api/files/jobs/{id}"), &ravi),
        h.get("/api/files/jobs/999", &ravi),
    );
    assert_eq!((its.code, text(&its)), (none.code, text(&none)));
    let stop = |id: i64| {
        h.post(
            "/api/files/jobs/stop",
            &ravi,
            &json!({"id": id}).to_string(),
        )
    };
    assert_eq!(
        (stop(id).code, text(&stop(id))),
        (stop(999).code, text(&stop(999)))
    );
}

/// The rights of a job are the person's at each thing, not those of the press.
#[test]
fn a_job_stops_when_its_person_may_not_change_files_any_more() {
    let files = many("Kids/Asha/Old notes", 100);
    let mut files = files;
    files.push(("Kids/Asha/Keep/k.jpg".into(), 1));
    let h = home(&listed(&files), &[("TIDYDRIVE_SLOW", "move_job:30".into())]);
    let paths: Vec<&str> = files[..201].iter().map(|f| f.0.as_str()).collect();
    let ran = h.act(&h.asha, put("move", &paths, "Kids/Asha/Keep"));
    assert_eq!(ran.code, 200, "{}", text(&ran));
    let id = ran.json()["job"].as_i64().unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while !h.has("Kids/Asha/Keep/010.jpg") {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    h.change("Asha", "viewer", &["Kids/Asha"]);
    let j = h.ended(&h.sam, id);
    assert_eq!(j["state"], "failed", "{j}");
    let there = paths.iter().filter(|p| h.has(p)).count();
    assert!(there > 0 && there < 201, "{there} stay");
    // What moved is in History, and the owner can undo it.
    let line = h
        .history(&h.sam)
        .into_iter()
        .find(|l| l["kind"] == "moved_to")
        .expect("its line");
    assert_eq!(line["seq"], j["seq"]);
    assert_eq!(line["undo"]["can"], true, "{line}");
}

#[test]
fn a_copy_stops_when_the_folder_it_reads_is_not_shared_any_more() {
    let files = many("Shared/Album", 100);
    let h = home(
        &listed(&files),
        &[("TIDYDRIVE_SLOW", "files_source_read:30".into())],
    );
    let gone = h.act(&h.asha, put("copy", &["Shared/Album"], "Kids/Asha"));
    // Kids/Asha is not on the disk yet: said so, nothing made.
    assert_ne!(gone.code, 200);
    std::fs::create_dir_all(h.place.root().join("Kids/Asha")).unwrap();
    let ran = h.act(&h.asha, put("copy", &["Shared/Album"], "Kids/Asha"));
    assert_eq!(ran.code, 200, "{}", text(&ran));
    let id = ran.json()["job"].as_i64().unwrap();
    assert_eq!(
        h.post("/api/people/shared", &h.sam, r#"{"folders": []}"#)
            .code,
        200
    );
    let j = h.ended(&h.sam, id);
    assert_eq!(j["state"], "failed", "{j}");
    assert!(!h.has("Kids/Asha/Album/200.jpg"));
}

#[test]
fn undo_takes_back_their_own_lines_only() {
    let h = home(
        &[
            ("Kids/Asha/a.jpg", 1),
            ("Shared/d.jpg", 4),
            ("Kids/Ravi/r.jpg", 5),
        ],
        &[],
    );
    let ravi = h.person(&h.sam, "Ravi", "family", &["Kids/Ravi", "Kids/Asha"]);
    let line = |kind: &str| {
        h.history(&h.asha)
            .into_iter()
            .find(|l| l["kind"] == kind)
            .unwrap_or_else(|| panic!("{kind}"))
    };
    assert_eq!(h.act(&h.asha, rename("Kids/Asha/a.jpg", "z.jpg")).code, 200);
    let renamed = line("renamed_to");
    assert_eq!(renamed["undo"]["can"], true, "{renamed}");
    // Another person's line, and the owner's, answer as one that is not there.
    assert_eq!(h.act(&h.sam, rename("Kids/Asha/z.jpg", "y.jpg")).code, 200);
    let sams = h.history(&h.sam)[0]["seq"].clone();
    let none = h.undo(&ravi, &json!(9999));
    for (who, seq) in [(&ravi, &renamed["seq"]), (&ravi, &sams), (&h.asha, &sams)] {
        let r = h.undo(who, seq);
        assert_eq!((r.code, text(&r)), (none.code, text(&none)));
    }
    assert_eq!(h.undo(&h.sam, &sams).code, 200);
    let back = h.undo(&h.asha, &renamed["seq"]);
    assert_eq!(back.code, 200, "{}", text(&back));
    assert!(h.has("Kids/Asha/a.jpg"));

    // What they made themselves goes by its Undo, also when it is an only copy by then.
    h.job(&h.asha, put("copy", &["Shared/d.jpg"], "Kids/Asha"));
    std::fs::remove_file(h.place.root().join("Shared/d.jpg")).unwrap();
    h.scan(&h.sam);
    assert_eq!(h.delete_plan(&h.asha, &["Kids/Asha/d.jpg"]).code, 403);
    let undone = h.undo(&h.asha, &line("copied_to")["seq"]);
    assert_eq!(undone.code, 200, "{}", text(&undone));
    assert!(!h.has("Kids/Asha/d.jpg"));
    assert_eq!(
        h.act(
            &h.asha,
            json!({"action": "new_folder", "to": rel("Kids/Asha"), "name": hex_of(b"New")})
        )
        .code,
        200
    );
    assert_eq!(h.undo(&h.asha, &line("made")["seq"]).code, 200);
    assert!(!h.has("Kids/Asha/New"));
}

/// A folder taken away: its lines and jobs stay in the list and name nothing of it.
#[test]
fn history_and_jobs_name_nothing_of_a_folder_they_lost() {
    let h = home(
        &[
            ("Kids/Asha/a.jpg", 1),
            ("Work/Secret plan/b.jpg", 2),
            ("Work/c.jpg", 3),
            ("Shared/c.jpg", 3),
        ],
        &[],
    );
    let asha = h.change("Asha", "family", &["Kids/Asha", "Work"]);
    assert_eq!(
        h.act(&asha, rename("Kids/Asha/a.jpg", "mine.jpg")).code,
        200
    );
    assert_eq!(
        h.act(&asha, rename("Work/Secret plan/b.jpg", "plan b.jpg"))
            .code,
        200
    );
    let moved = h.act(&asha, put("move", &["Work/Secret plan"], "Kids/Asha"));
    assert_eq!(moved.code, 200, "{}", text(&moved));
    let job = h.job(&asha, put("copy", &["Kids/Asha/Secret plan"], "Work"));
    assert_eq!(h.delete(&asha, &["Work/c.jpg"]).code, 200);
    assert_eq!(h.delete_plan(&asha, &["Work/Secret plan"]).code, 403);
    let before = h.history(&asha);
    assert!(
        before
            .iter()
            .any(|l| l["text"].as_str().unwrap().contains("Work"))
    );

    let asha = h.change("Asha", "family", &["Kids/Asha"]);
    let after = h.history(&asha);
    // (One more: the new password.)
    assert_eq!(after.len(), before.len() + 1, "{after:#?}");
    let all = serde_json::to_string(&after).unwrap();
    for word in ["Work", "plan b", &hex_of(b"Work")] {
        assert!(!all.contains(word), "{word}: {all}");
    }
    assert!(all.contains("mine.jpg"), "{all}");
    for l in after.iter().filter(|l| l["text"] == NOT_YOURS_NOW) {
        assert!(l.get("undo").is_none() && l["open"] == false, "{l}");
        assert_ne!(h.undo(&asha, &l["seq"]).code, 200);
    }
    let jobs = text(&h.get("/api/files/jobs", &asha));
    assert!(
        jobs.contains(NOT_YOURS_NOW) && !jobs.contains("Work"),
        "{jobs}"
    );
    let one = text(&h.get(&format!("/api/files/jobs/{}?lists=1", job["id"]), &asha));
    assert!(!one.contains("Work") && !one.contains("plan b"), "{one}");
    // The owner reads all of it.
    assert!(text(&h.get("/api/history", &h.sam)).contains("Secret plan"));
}

/// Their page of History holds their lines, however many of the owner's came after.
#[test]
fn many_lines_of_others_do_not_empty_the_page() {
    let h = home(&[("Kids/Asha/a.jpg", 1)], &[]);
    assert_eq!(
        h.act(&h.asha, rename("Kids/Asha/a.jpg", "mine.jpg")).code,
        200
    );
    let conn = tidydrive::db::open(&h.config.db_path()).unwrap();
    let history = tidydrive::safe::history::History::new(&h.config.data_dir);
    for i in 0..520 {
        history
            .add(
                Some(&conn),
                tidydrive::db::now(),
                "Sam",
                "setting",
                "",
                &format!("Line {i}."),
                json!({}),
            )
            .unwrap();
    }
    assert!(h.history(&h.asha).iter().any(|l| l["kind"] == "renamed_to"));
}

/// Every route of the file actions, and those that stay the owner's.
#[test]
fn who_may_ask_for_what() {
    let h = home(&[("Kids/Asha/a.jpg", 1), ("Shared/a.jpg", 1)], &[]);
    let some = h.person(&h.sam, "Neha", "viewer", &["Kids"]);
    let all = h.person(&h.sam, "Tara", "viewer", &[]);
    for route in tidydrive::web_ops::ROUTES {
        let route = route.replace("{id}", "1");
        for viewer in [&some, &all] {
            let r = if route.contains("jobs") && !route.ends_with("stop") {
                h.get(&route, viewer)
            } else {
                h.post(&route, viewer, "{}")
            };
            assert_eq!(r.code, 403, "{route}: {}", text(&r));
        }
    }
    for viewer in [&some, &all] {
        assert_eq!(h.delete_plan(viewer, &["Kids/Asha/a.jpg"]).code, 403);
    }
    // The take-out of second names is the owner's in this version, for everyone else alike.
    for who in [&h.asha, &some, &all] {
        for route in [
            "/api/drives/copy/1/names/out",
            "/api/safebin/delete-now",
            "/api/safebin/empty",
        ] {
            assert_eq!(h.post(route, who, "{}").code, 403, "{route}");
        }
    }
    assert!(h.has("Kids/Asha/a.jpg"));
}

/// A file that lands while the Plan of a delete is made is never taken as part of it.
#[test]
fn a_file_that_lands_while_a_delete_is_planned_stays() {
    let h = home(
        &[("Kids/Asha/Album/none.txt", 0), ("Kids/Asha/b.jpg", 2)],
        &slow("things_held:2500"),
    );
    let ran = std::thread::scope(|s| {
        let asked = s.spawn(|| h.delete(&h.asha, &["Kids/Asha/Album"]));
        std::thread::sleep(Duration::from_millis(900));
        h.place.put("Kids/Asha/Album/new.jpg", &noise(9, 300));
        asked.join().unwrap()
    });
    assert_ne!(ran.code, 200, "{}", text(&ran));
    assert!(h.has("Kids/Asha/Album/new.jpg"));
}

/// The Undo of a copy says nothing of a hidden folder that is in it by now.
#[test]
fn undo_of_a_copy_names_no_hidden_folder_in_it() {
    let h = home(&[("Shared/Old/a.jpg", 1), ("Kids/Asha/b.jpg", 2)], &[]);
    let job = h.job(&h.asha, put("copy", &["Shared/Old"], "Kids/Asha"));
    assert_eq!(job["state"], "done", "{job}");
    h.place.put("Kids/Asha/Old/Private/c.jpg", &noise(3, 300));
    refused(&h.undo(&h.asha, &job["seq"]), 403, SETTINGS_HOLD);
    assert!(h.has("Kids/Asha/Old/a.jpg"));
}

/// A name a hidden folder has is refused in the same words whether that folder is there or not.
#[test]
fn a_hidden_name_answers_the_same_there_or_not() {
    let answers = |there: bool| {
        let mut files = vec![
            ("Kids/Asha/Old/a.jpg", 1),
            ("Kids/Asha/Some/b.jpg", 2),
            ("Kids/Asha/Private/d.jpg", 4),
        ];
        if there {
            files.push(("Kids/Asha/Old/Private/c.jpg", 3));
        }
        let h = home(&files, &[]);
        let made = |action: &str, name: &str| json!({"action": action, "to": rel("Kids/Asha/Old"), "name": hex_of(name.as_bytes())});
        let many = json!({"action": "rename_many", "things": [rel("Kids/Asha/Old/a.jpg")],
                          "names": [hex_of(b"Private")]});
        [
            made("new_folder", "Private"),
            made("new_file", "PRIVATE"),
            rename("Kids/Asha/Old/a.jpg", "private"),
            many,
            put("move", &["Kids/Asha/Private"], "Kids/Asha/Old"),
            put("copy", &["Kids/Asha/Private"], "Kids/Asha/Old"),
        ]
        .map(|ask| {
            let r = h.post("/api/files/plan", &h.asha, &ask.to_string());
            assert!(
                text(&r).contains("cannot be used as a name here"),
                "{ask}: {}",
                text(&r)
            );
            (r.code, text(&r))
        })
    };
    assert_eq!(answers(true), answers(false));
}

/// Looking into a hidden folder and into another person's are one answer, and ticks that take
/// a folder in part around a hidden one say what a tick of all of it says.
#[test]
fn a_hidden_folder_is_one_more_folder_outside() {
    let h = home(
        &[
            ("Shared/Trip 2019/a.jpg", 1),
            ("Shared/Trip 2019/b.jpg", 2),
            ("Shared/Trip 2019/Private/c.jpg", 3),
            ("Kids/Asha/Old/a.jpg", 4),
            ("Kids/Asha/Old/b.jpg", 5),
            ("Kids/Asha/Old/Private/c.jpg", 6),
            ("Kids/Ravi/a.jpg", 7),
        ],
        &[],
    );
    let copy = |from: &str| {
        let ask = put("copy", &[from], "Kids/Asha").to_string();
        let r = h.post("/api/files/plan", &h.asha, &ask);
        (r.code, text(&r))
    };
    assert_eq!(copy("Shared/Trip 2019/Private"), copy("Kids/Ravi"));
    assert_eq!(copy("Shared/Trip 2019/Private").0, 403);
    for (action, base) in [
        ("copy", "Shared/Trip 2019"),
        ("copy", "Kids/Asha/Old"),
        ("move", "Kids/Asha/Old"),
    ] {
        let ask = json!({"action": action, "to": rel("Kids/Asha"), "pick": {
            "base": rel(base), "include": [rel(base)], "exclude": [rel(&format!("{base}/b.jpg"))],
        }});
        let r = h.post("/api/files/plan", &h.asha, &ask.to_string());
        refused(&r, 403, SETTINGS_HOLD);
    }
}

/// Another name of the file out of their sight changes nothing and is not told of, whether the
/// last scan saw it or not.
#[test]
fn another_name_out_of_sight_changes_nothing() {
    let h = home(
        &[
            ("Kids/Asha/seen.jpg", 1),
            ("Shared/seen.jpg", 1),
            ("Kids/Asha/new.jpg", 2),
            ("Shared/new.jpg", 2),
            ("Kids/Asha/only.jpg", 3),
            ("Kids/Asha/lone.jpg", 4),
        ],
        &[],
    );
    h.place.link("Kids/Asha/seen.jpg", "Kids/Ravi/seen.jpg");
    h.scan(&h.sam);
    h.place.link("Kids/Asha/new.jpg", "Kids/Ravi/new.jpg");
    h.place.link("Kids/Asha/only.jpg", "Kids/Ravi/only.jpg");
    for name in ["seen.jpg", "new.jpg"] {
        let path = format!("Kids/Asha/{name}");
        let r = h.delete(&h.asha, &[&path]);
        assert_eq!(r.code, 200, "{name}: {}", text(&r));
        assert!(
            !h.has(&path) && !text(&r).contains("another name"),
            "{name}"
        );
        assert!(h.has(&format!("Kids/Ravi/{name}")) && h.has(&format!("Shared/{name}")));
    }
    let said = |name: &str| {
        let r = h.delete_plan(&h.asha, &[&format!("Kids/Asha/{name}")]);
        (r.code, text(&r).replace(name, "NAME"))
    };
    assert_eq!(said("only.jpg"), said("lone.jpg"));
    assert_eq!(said("only.jpg").0, 403);
}

/// A job that waits does not tell whose or what kind of job runs.
#[test]
fn a_waiting_job_does_not_say_what_it_waits_for() {
    let h = home(
        &[
            ("Kids/Asha/a.jpg", 1),
            ("Photos/b.jpg", 2),
            ("Other/c.jpg", 3),
            ("Old/d.jpg", 4),
            ("Spare/e.jpg", 5),
        ],
        &slow("files_source_read:3000"),
    );
    let first = h.act(&h.sam, put("copy", &["Photos/b.jpg"], "Spare"));
    assert_eq!(first.code, 200, "{}", text(&first));
    let theirs = h.act(
        &h.asha,
        json!({"action": "copy", "things": [rel("Kids/Asha/a.jpg")],
        "to": rel("Kids/Asha"), "taken": {"file": "number", "folder": "number"}}),
    );
    let owners = h.act(&h.sam, put("copy", &["Other/c.jpg"], "Old"));
    let look = |who: &str, r: &Reply| {
        let id = r.json()["job"]
            .as_i64()
            .unwrap_or_else(|| panic!("{}", text(r)));
        h.get(&format!("/api/files/jobs/{id}"), who).json()
    };
    let job = look(&h.asha, &theirs);
    assert_eq!(job["state"], "waiting", "{job}");
    assert!(job.get("waitingFor").is_none(), "{job}");
    let job = look(&h.sam, &owners);
    assert_eq!(job["waitingFor"], "another job", "{job}");
}

/// A folder hidden after the job was made: the lists of the job name nothing in it.
#[test]
fn a_jobs_lists_name_nothing_hidden_since() {
    let h = home(
        &[
            ("Shared/Album/Two/secret.jpg", 1),
            ("Shared/Album/a.jpg", 2),
            ("Kids/Asha/b.jpg", 3),
        ],
        &[],
    );
    let job = h.job(&h.asha, put("copy", &["Shared/Album"], "Kids/Asha"));
    let lists = || text(&h.get(&format!("/api/files/jobs/{}?lists=1", job["id"]), &h.asha));
    assert!(lists().contains("secret.jpg"), "{}", lists());
    h.hide(&["Shared/Album/Two"]);
    let now = lists();
    assert!(
        !now.contains("secret.jpg") && !now.contains("Album"),
        "{now}"
    );
}

/// Ticks of two own folders go in one move, and come back in one Undo; not when one of the two
/// is no longer theirs.
#[test]
fn undo_of_a_move_out_of_two_own_folders() {
    let h = home(
        &[
            ("Kids/Asha/One/a.jpg", 1),
            ("Work/Two/b.jpg", 2),
            ("Kids/Asha/Album/x.jpg", 3),
        ],
        &[],
    );
    let asha = h.change("Asha", "family", &["Kids/Asha", "Work"]);
    let go = |who: &str| {
        h.act(
            who,
            json!({"action": "move", "to": rel("Kids/Asha/Album"), "pick": {
            "base": rel(""), "exclude": [],
            "include": [rel("Kids/Asha/One/a.jpg"), rel("Work/Two/b.jpg")]}}),
        )
    };
    let moved = go(&asha);
    assert_eq!(moved.code, 200, "{}", text(&moved));
    if let Some(id) = moved.json()["job"].as_i64() {
        h.ended(&asha, id);
    }
    assert!(!h.has("Work/Two/b.jpg"));
    let line = h.history(&asha)[0].clone();
    let back = h.undo(&asha, &line["seq"]);
    assert_eq!(back.code, 200, "{}", text(&back));
    if let Some(id) = back.json()["job"].as_i64() {
        h.ended(&asha, id);
    }
    assert!(h.has("Work/Two/b.jpg") && h.has("Kids/Asha/One/a.jpg"));
    let moved = go(&asha);
    if let Some(id) = moved.json()["job"].as_i64() {
        h.ended(&asha, id);
    }
    let line = h.history(&asha)[0].clone();
    let asha = h.change("Asha", "family", &["Kids/Asha"]);
    assert_eq!(h.undo(&asha, &line["seq"]).code, 403);
    assert!(!h.has("Work/Two/b.jpg") && !h.has("Kids/Asha/One/a.jpg"));
}

/// A person who gets the name of one who left does not get their lines, to read or to undo.
#[test]
fn a_name_taken_over_brings_no_lines() {
    let h = home(&[("Kids/Asha/a.jpg", 1), ("Kids/Ravi/r.jpg", 2)], &[]);
    h.person(&h.sam, "Ravi", "family", &["Kids"]);
    assert_eq!(h.act(&h.asha, rename("Kids/Asha/a.jpg", "b.jpg")).code, 200);
    let seq = h.history(&h.asha)[0]["seq"].clone();
    let people = h.get("/api/people", &h.sam).json();
    let id = |name: &str| {
        let all = people["people"].as_array().unwrap();
        all.iter().find(|p| p["name"] == name).unwrap()["id"].clone()
    };
    let gone = h.post(
        "/api/people/remove",
        &h.sam,
        &json!({"id": id("Asha")}).to_string(),
    );
    assert_eq!(gone.code, 200, "{}", text(&gone));
    let form = json!({"id": id("Ravi"), "name": "Asha", "role": "family", "folders": ["Kids"]});
    assert_eq!(
        h.post("/api/people/save", &h.sam, &form.to_string()).code,
        200
    );
    let now = h.change("Asha", "family", &["Kids"]);
    assert!(h.history(&now).iter().all(|l| l["seq"] != seq));
    assert_ne!(h.undo(&now, &seq).code, 200);
    assert!(h.has("Kids/Asha/b.jpg"));
}

/// The copy that stays goes out of sight in the middle of a delete: the rest stays.
#[test]
fn a_delete_looks_at_what_they_see_before_each_thing() {
    let h = home(
        &[
            ("Kids/Asha/a.jpg", 1),
            ("Shared/One/a.jpg", 1),
            ("Kids/Asha/b.jpg", 2),
            ("Shared/Two/b.jpg", 2),
        ],
        &slow("bin_move:2000"),
    );
    std::thread::scope(|s| {
        let ran = s.spawn(|| h.delete(&h.asha, &["Kids/Asha/a.jpg", "Kids/Asha/b.jpg"]));
        std::thread::sleep(Duration::from_millis(1000));
        h.hide(&["Shared/One", "Shared/Two"]);
        ran.join().unwrap();
    });
    let left = ["a.jpg", "b.jpg"]
        .iter()
        .filter(|f| h.has(&format!("Kids/Asha/{f}")))
        .count();
    assert_eq!(left, 1);
}
