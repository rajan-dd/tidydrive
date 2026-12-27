//! The rights of a family member asked again at the last moment, and what an answer never tells
//! them (review of the first set of T10): a clean-up asks as they are now, no copy goes whose
//! only twin is out of their sight, and nothing arrives at a hidden place. Made-up names only
//! (file 13).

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
use safe_kit::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tidydrive::safe::ops::guard::SETTINGS_HOLD;

impl Home {
    fn conn(&self) -> rusqlite::Connection {
        tidydrive::db::open(&self.config.db_path()).unwrap()
    }

    fn dir(&self, path: &str) -> i64 {
        let conn = self.conn();
        let root = tidydrive::scan::root_id(&conn, &self.config).unwrap();
        tidydrive::db::dir_at(&conn, root, path.as_bytes())
            .unwrap()
            .unwrap()
    }

    /// The finding a file is in, and the file, as the pages name one copy.
    fn copy_of(&self, path: &str) -> (i64, i64) {
        let (dir, name) = path.rsplit_once('/').unwrap();
        self.conn()
            .query_row(
                "SELECT m.group_id,f.id FROM files f JOIN group_members m ON m.item_id=f.id
                   JOIN groups g ON g.id=m.group_id AND g.kind='file'
                  WHERE f.dir_id=?1 AND CAST(f.name AS TEXT)=?2",
                rusqlite::params![self.dir(dir), name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    }

    fn clean(&self, who: &str, ask: Value) -> Reply {
        self.post(
            "/api/cleanup/plan",
            who,
            &json!({"ask": ask, "days": 30}).to_string(),
        )
    }

    /// The Plan of a clean-up of these copies, chosen in their findings.
    fn clean_copies(&self, who: &str, paths: &[&str]) -> Reply {
        let members: Vec<(i64, i64)> = paths.iter().map(|p| self.copy_of(p)).collect();
        self.clean(who, json!({"kind": "members", "members": members}))
    }

    fn press(&self, who: &str, plan: &Value) -> Reply {
        self.post(
            "/api/cleanup/run",
            who,
            &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
        )
    }

    fn main(&self, who: &str, path: &str) -> Reply {
        self.post(
            "/api/main/set",
            who,
            &json!({"dir": self.dir(path), "main": true}).to_string(),
        )
    }

    fn plan(&self, who: &str, ask: &Value) -> Reply {
        self.post("/api/files/plan", who, &ask.to_string())
    }

    /// The press of a Plan of a file action.
    fn go(&self, who: &str, plan: &Value) -> Reply {
        self.post(
            "/api/files/run",
            who,
            &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE", "shown": true})
                .to_string(),
        )
    }

    /// The file was changed long ago, so a clean-up may take it.
    fn old(&self, path: &str) {
        let then = std::time::SystemTime::now() - Duration::from_secs(90 * 3600);
        std::fs::File::options()
            .write(true)
            .open(self.place.root().join(path))
            .unwrap()
            .set_modified(then)
            .unwrap();
    }
}

fn not_a_name(name: &str) -> String {
    format!("'{name}' cannot be used as a name here. Choose another name.")
}

/// Item 1: a folder hidden since its Plan, or whose kept copies are, loses nothing.
#[test]
fn a_clean_up_of_a_folder_hidden_since_its_plan_takes_nothing() {
    for hidden in [None, Some("Shared/Best"), Some("Kids/Asha/Spare")] {
        let h = home(
            &[
                ("Kids/Asha/Spare/one.jpg", 1),
                ("Shared/Best/one.jpg", 1),
                ("Shared/Best/two.jpg", 2),
            ],
            &[],
        );
        h.old("Kids/Asha/Spare/one.jpg");
        h.old("Shared/Best/one.jpg");
        h.scan(&h.sam);
        assert_eq!(h.main(&h.sam, "Shared/Best").code, 200);
        let ask = json!({"kind": "folder", "dir": h.dir("Kids/Asha/Spare")});
        let plan = h.clean(&h.asha, ask);
        assert_eq!(plan.code, 200, "{}", text(&plan));
        if let Some(folder) = hidden {
            h.hide(&[folder]);
        }
        let ran = h.press(&h.asha, &plan.json());
        assert_eq!(ran.code, 200, "{}", text(&ran));
        // With nothing hidden it goes: the test asks what it means to.
        assert_eq!(
            h.has("Kids/Asha/Spare/one.jpg"),
            hidden.is_some(),
            "{hidden:?}: {}",
            text(&ran)
        );
    }
}

/// Item 1: the same for one copy of a finding, chosen by itself.
#[test]
fn a_chosen_copy_stays_when_it_or_the_kept_one_was_hidden_since() {
    for hidden in [None, Some("Shared/Album"), Some("Kids/Asha/Spare")] {
        let h = home(
            &[
                ("Shared/Album/a.jpg", 1),
                ("Kids/Asha/Spare/a.jpg", 1),
                ("Kids/Asha/b.jpg", 2),
            ],
            &[],
        );
        h.old("Shared/Album/a.jpg");
        h.old("Kids/Asha/Spare/a.jpg");
        h.scan(&h.sam);
        let plan = h.clean_copies(&h.asha, &["Kids/Asha/Spare/a.jpg"]);
        assert_eq!(plan.code, 200, "{}", text(&plan));
        if let Some(folder) = hidden {
            h.hide(&[folder]);
        }
        let ran = h.press(&h.asha, &plan.json());
        assert_eq!(ran.code, 200, "{}", text(&ran));
        assert_eq!(
            h.has("Kids/Asha/Spare/a.jpg"),
            hidden.is_some(),
            "{hidden:?}: {}",
            text(&ran)
        );
        if hidden.is_some() {
            assert!(
                text(&ran).contains("it is not in your folders"),
                "{}",
                text(&ran)
            );
        }
    }
}

/// Item 2: a copy whose only twin is out of their sight is an only copy, by every road and in
/// the same words, and the words are the same with and without that twin.
#[test]
fn a_chosen_copy_whose_only_twin_is_out_of_sight_stays() {
    for twin in ["Kids/Ravi/a.jpg", "Shared/Trip 2019/Private/a.jpg"] {
        let h = home(&[("Kids/Asha/a.jpg", 3), (twin, 3)], &[]);
        h.old("Kids/Asha/a.jpg");
        h.old(twin);
        h.scan(&h.sam);
        let (chosen, things) = (
            h.clean_copies(&h.asha, &["Kids/Asha/a.jpg"]),
            h.delete_plan(&h.asha, &["Kids/Asha/a.jpg"]),
        );
        assert_eq!(things.code, 403, "{}", text(&things));
        if twin.starts_with("Kids") {
            refused(&chosen, 403, things.json()["error"].as_str().unwrap());
            // The owner takes it as before.
            let owner = h.clean_copies(&h.sam, &["Kids/Asha/a.jpg"]);
            assert_eq!(owner.code, 200, "{}", text(&owner));
        } else {
            // A finding with a hidden copy is no finding to her.
            assert_eq!(chosen.code, 403, "{}", text(&chosen));
        }
        assert!(h.has("Kids/Asha/a.jpg"));
    }
}

/// Item 2: both copies she can see are chosen. A third one elsewhere changes no word.
#[test]
fn every_copy_in_sight_chosen_is_refused_alike_with_and_without_another() {
    let ask = |third: bool| {
        let mut files = vec![("Kids/Asha/a.jpg", 3), ("Kids/Asha/Spare/a.jpg", 3)];
        if third {
            files.push(("Kids/Ravi/a.jpg", 3));
        }
        let h = home(&files, &[]);
        let r = h.clean_copies(&h.asha, &["Kids/Asha/a.jpg", "Kids/Asha/Spare/a.jpg"]);
        assert_eq!(r.code, 403, "{}", text(&r));
        r.json()["error"].clone()
    };
    assert_eq!(ask(false), ask(true));
}

/// Item 4: a folder whose file keeps its other name in a folder that is not shared any more.
#[test]
fn a_folder_stays_when_the_other_name_of_its_file_left_their_sight() {
    let h = home(&[("Shared/n.jpg", 1), ("Kids/Asha/b.jpg", 2)], &[]);
    std::fs::create_dir_all(h.place.root().join("Kids/Asha/Spare")).unwrap();
    h.place.link("Shared/n.jpg", "Kids/Asha/Spare/n.jpg");
    h.scan(&h.sam);
    let plan = h.delete_plan(&h.asha, &["Kids/Asha/Spare"]);
    assert_eq!(plan.code, 200, "{}", text(&plan));
    let none = h.post("/api/people/shared", &h.sam, r#"{"folders": []}"#);
    assert_eq!(none.code, 200);
    let ran = h.press(&h.asha, &plan.json());
    assert_ne!(ran.code, 200, "{}", text(&ran));
    assert!(h.has("Kids/Asha/Spare/n.jpg"), "{}", text(&ran));
}

/// Item 5: a folder that would bring something to a hidden place is refused, by its Plan, in the
/// words of a name that cannot be used, whether the hidden folder is there or not.
#[test]
fn nothing_inside_a_folder_arrives_at_a_hidden_place() {
    for there in [false, true] {
        let mut files = vec![
            ("Kids/Asha/New/private/mine.jpg", 1),
            ("Kids/Asha/New/b.jpg", 4),
            ("Kids/Asha/Other/Old/Private/mine.jpg", 2),
            ("Kids/Asha/Other/Old/Spare/c.jpg", 3),
            ("Kids/Asha/Keep/d.jpg", 6),
        ];
        if there {
            files.push(("Kids/Asha/Old/Private/p.jpg", 5));
        }
        let h = home(&files, &[]);
        if !there {
            refused(
                &h.act(&h.asha, rename("Kids/Asha/New", "Old")),
                409,
                &not_a_name("private"),
            );
            assert!(h.has("Kids/Asha/New/private/mine.jpg"));
            for action in ["move", "copy"] {
                refused(
                    &h.act(&h.asha, put(action, &["Kids/Asha/Other/Old"], "Kids/Asha")),
                    409,
                    &not_a_name("Private"),
                );
            }
        }
        let mut inside = put("copy", &["Kids/Asha/Other/Old"], "Kids/Asha");
        inside["taken"] = json!({"file": "number", "folder": "inside"});
        refused(&h.act(&h.asha, inside), 409, &not_a_name("Private"));
        assert!(h.has("Kids/Asha/Other/Old/Private/mine.jpg"));
        assert!(!h.has("Kids/Asha/Old/Spare"));
        // A folder with nothing for that place goes there as before.
        let ok = h.act(&h.asha, rename("Kids/Asha/Keep", "Old (2)"));
        assert_eq!(ok.code, 200, "{}", text(&ok));
    }
}

/// Item 5: the same, asked again at the run.
#[test]
fn nothing_inside_a_folder_arrives_at_a_place_hidden_since_the_plan() {
    let files = [
        ("Kids/Asha/New/Private/mine.jpg", 1),
        ("Kids/Asha/Other/x.jpg", 2),
    ];
    for ask in [
        rename("Kids/Asha/New", "Photos"),
        put("move", &["Kids/Asha/New"], "Kids/Asha/Other"),
        put("copy", &["Kids/Asha/New"], "Kids/Asha/Other"),
    ] {
        let h = home(&files, &[]);
        let plan = h.plan(&h.asha, &ask);
        assert_eq!(plan.code, 200, "{}", text(&plan));
        h.hide(&["Kids/Asha/Photos/Private", "Kids/Asha/Other/New/Private"]);
        let ran = h.go(&h.asha, &plan.json());
        if ran.code == 200 {
            let job = h.ended(&h.asha, ran.json()["job"].as_i64().expect("a job"));
            assert_eq!(job["state"], "failed", "{ask}: {job}");
        }
        assert!(h.has("Kids/Asha/New/Private/mine.jpg"), "{ask}");
        assert!(!h.has("Kids/Asha/Other/New"), "{ask}");
    }
}

/// Item 5: a file of a copy whose place is hidden while the copy runs is left out.
#[test]
fn a_copy_puts_nothing_at_a_place_hidden_while_it_runs() {
    let mut files = many("Kids/Asha/New", 100);
    files.push(("Kids/Asha/New/Private/mine.jpg".into(), 1));
    files.push(("Kids/Asha/New/zed.jpg".into(), 3));
    files.push(("Kids/Asha/Keep/k.jpg".into(), 2));
    let h = home(&listed(&files), &slow("files_read_back_look:20"));
    // The count is done, the files are not: the job waits for the first of them.
    let ran = h.act(&h.asha, put("copy", &["Kids/Asha/New"], "Kids/Asha/Keep"));
    assert_eq!(ran.code, 200, "{}", text(&ran));
    let id = ran.json()["job"].as_i64().unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while !h.has("Kids/Asha/Keep/New/000.jpg") {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(1));
    }
    h.hide(&["Kids/Asha/Keep/New/Private", "Kids/Asha/Keep/New/zed.jpg"]);
    let job = h.ended(&h.sam, id);
    assert_eq!(job["state"], "done", "{job}");
    assert!(h.has("Kids/Asha/Keep/New/200.jpg"));
    assert!(!h.has("Kids/Asha/Keep/New/zed.jpg"), "{job}");
    assert!(!h.has("Kids/Asha/Keep/New/Private/mine.jpg"), "{job}");
}

/// Item 9 for a move and a copy: a number whose name may not be used is passed over, there or
/// not, so the Plan and the run say nothing of it.
#[test]
fn a_numbered_name_that_is_hidden_is_passed_over() {
    for there in [false, true] {
        let mut files = vec![
            ("Kids/Asha/Keep/a.jpg", 1),
            ("Kids/Asha/Keep/Album/x.jpg", 2),
            ("Kids/Asha/New/a.jpg", 3),
            ("Kids/Asha/New/Album/y.jpg", 4),
            ("Kids/Asha/Spare/a.jpg", 5),
            ("Kids/Asha/Spare/Album/z.jpg", 6),
        ];
        if there {
            files.push(("Kids/Asha/Keep/a (2).jpg", 7));
            files.push(("Kids/Asha/Keep/Album (2)/p.jpg", 8));
        }
        let hidden = "hidden_prefixes=['Kids/Asha/Keep/a (2).jpg', 'Kids/Asha/Keep/Album (2)']";
        let h = home_hiding(hidden, &files, &[]);
        let from = |f: &str| [format!("{f}/a.jpg"), format!("{f}/Album")];
        for (action, folder, n) in [("move", "Kids/Asha/New", 3), ("copy", "Kids/Asha/Spare", 4)] {
            let paths = from(folder);
            let ask = put(action, &[&paths[0], &paths[1]], "Kids/Asha/Keep");
            let plan = h.plan(&h.asha, &ask);
            assert_eq!(plan.code, 200, "{action} {there}: {}", text(&plan));
            assert!(!text(&plan).contains("(2)"), "{}", text(&plan));
            let ran = h.go(&h.asha, &plan.json());
            assert_eq!(ran.code, 200, "{action} {there}: {}", text(&ran));
            if let Some(id) = ran.json()["job"].as_i64() {
                let job = h.ended(&h.asha, id);
                assert_eq!(job["state"], "done", "{job}");
            }
            assert!(h.has(&format!("Kids/Asha/Keep/a ({n}).jpg")), "{action}");
            assert!(h.has(&format!("Kids/Asha/Keep/Album ({n})")), "{action}");
        }
        assert_eq!(h.has("Kids/Asha/Keep/Album (2)"), there);
    }
}

/// Item 9 inside a folder a copy goes inside of: its files are numbered as they are written.
#[test]
fn a_file_numbered_by_the_copy_itself_passes_a_hidden_name_over() {
    let h = home_hiding(
        "hidden_prefixes=['Kids/Asha/Keep/Album/a (2).jpg']",
        &[
            ("Kids/Asha/Keep/Album/a.jpg", 1),
            ("Kids/Asha/Album/a.jpg", 2),
        ],
        &[],
    );
    let mut ask = put("copy", &["Kids/Asha/Album"], "Kids/Asha/Keep");
    ask["taken"] = json!({"file": "number", "folder": "inside"});
    let job = h.job(&h.asha, ask);
    assert_eq!(job["state"], "done", "{job}");
    assert!(!h.has("Kids/Asha/Keep/Album/a (2).jpg"), "{job}");
    assert!(h.has("Kids/Asha/Keep/Album/a (3).jpg"), "{job}");
}

/// Item 6: a folder that a setting names since the job began is left where it is, the rest moves.
#[test]
fn a_move_job_leaves_a_folder_a_setting_names_since_it_began() {
    for what in ["hidden", "a person's own folder"] {
        let mut files = many("Kids/Asha/New", 100);
        files.push(("Kids/Asha/New/zed/Ravi/r.jpg".into(), 1));
        files.push(("Kids/Asha/Keep/k.jpg".into(), 2));
        let h = home(&listed(&files), &slow("move_job:20"));
        let mut paths: Vec<&str> = files[..201].iter().map(|f| f.0.as_str()).collect();
        paths.push("Kids/Asha/New/zed");
        let ran = h.act(&h.asha, put("move", &paths, "Kids/Asha/Keep"));
        assert_eq!(ran.code, 200, "{}", text(&ran));
        let id = ran.json()["job"].as_i64().unwrap();
        let end = Instant::now() + Duration::from_secs(30);
        while !h.has("Kids/Asha/Keep/010.jpg") {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
        if what == "hidden" {
            h.hide(&["Kids/Asha/New/zed/Ravi"]);
        } else {
            h.person(&h.sam, "Ravi", "family", &["Kids/Asha/New/zed/Ravi"]);
        }
        assert!(h.has("Kids/Asha/New/zed"), "too late to ask");
        let job = h.ended(&h.asha, id);
        assert_eq!(job["state"], "done", "{job}");
        assert!(h.has("Kids/Asha/New/zed/Ravi/r.jpg"), "{what}: {job}");
        assert!(h.has("Kids/Asha/Keep/200.jpg"), "{what}: {job}");
        assert!(
            job.to_string()
                .contains(SETTINGS_HOLD.trim_end_matches('.')),
            "{what}: {job}"
        );
    }
}

/// Item 10: Put back of a folder of theirs says nothing of a hidden item that was in it.
#[test]
fn put_back_of_a_folder_does_not_tell_of_a_hidden_item_in_it() {
    let ask = |items: &[&str]| {
        let place = Place::new();
        place.put("Kids/Asha/stay.jpg", &noise(3, 900));
        for (i, item) in items.iter().enumerate() {
            place.put(item, &noise(10 + i as u64, 900));
        }
        let paths: Vec<&[u8]> = items.iter().map(|i| i.as_bytes()).collect();
        let none = vec![None; items.len()];
        let batch = plant_binned(&place, &paths, &none, 30, T0).batch;
        let hidden = "hidden_prefixes=['Kids/Asha/Old']";
        let (server, config) = serve_root(&place, hidden, &safety_extra(""), &[]);
        let sam = server.login();
        server.scan(&sam);
        let asha = server.person(&sam, "Asha", "family", &["Kids/Asha"]);
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        let root = tidydrive::scan::root_id(&conn, &config).unwrap();
        let dir = tidydrive::db::dir_at(&conn, root, b"Kids/Asha")
            .unwrap()
            .unwrap();
        let back = |who: &str| {
            let r = server.post(
                "/api/safebin/put-back",
                who,
                &json!({"batch": batch, "dir": dir}).to_string(),
            );
            (r.code, text(&r))
        };
        let hers = back(&asha);
        (hers, back(&sam))
    };
    let (plain, _) = ask(&["Kids/Asha/a.jpg", "Kids/Ravi/b.jpg"]);
    let (hers, his) = ask(&["Kids/Asha/a.jpg", "Kids/Asha/Old/b.jpg"]);
    assert_eq!(plain.0, 200, "{}", plain.1);
    assert_eq!(plain, hers);
    // It is there for the owner.
    assert!(his.1.contains("b.jpg"), "{}", his.1);
    // Only a hidden item: the answer of a batch with nothing of that folder.
    let (plain, _) = ask(&["Kids/Ravi/b.jpg"]);
    let (hers, _) = ask(&["Kids/Asha/Old/b.jpg"]);
    assert_eq!(plain, hers);
}

/// Item 11: a hidden file is no kept copy, so a whole copy with another one in sight can go; and
/// when it is the only one, the answer is that of a file with no copy there.
#[test]
fn a_whole_copy_is_kept_by_copies_in_sight_only() {
    let base = [
        ("Kids/Asha/Spare/one.jpg", 1),
        ("Shared/Trip 2019/two.jpg", 2),
    ];
    let with = |more: &[(&str, u64)]| {
        let h = home(&[&base, more].concat(), &[]);
        assert_eq!(h.main(&h.sam, "Shared/Trip 2019").code, 200);
        h
    };
    let h = with(&[
        ("Shared/Trip 2019/Private", 1),
        ("Shared/Trip 2019/one.jpg", 1),
    ]);
    let gone = h.delete(&h.asha, &["Kids/Asha/Spare"]);
    assert_eq!(gone.code, 200, "{}", text(&gone));
    assert!(!h.has("Kids/Asha/Spare/one.jpg"), "{}", text(&gone));

    let answers = |h: &Home| {
        let folder = json!({"kind": "folder", "dir": h.dir("Kids/Asha/Spare")});
        let (a, b) = (
            h.clean(&h.asha, folder),
            h.delete_plan(&h.asha, &["Kids/Asha/Spare"]),
        );
        [(a.code, text(&a)), (b.code, text(&b))]
    };
    assert_eq!(
        answers(&with(&[("Shared/Trip 2019/Private", 1)])),
        answers(&with(&[]))
    );
}

/// Ruling a 5: a second Main folder out of their sight stops theirs, in words that say nothing
/// of why; the owner is told as before.
#[test]
fn a_main_folder_out_of_sight_stops_theirs_without_a_word_of_why() {
    let words = "This folder cannot be made a Main folder. Ask Sam.";
    let h = home(
        &[("Kids/Asha/Album/a.jpg", 1), ("Kids/Ravi/Album/a.jpg", 1)],
        &[],
    );
    assert_eq!(h.main(&h.sam, "Kids/Ravi/Album").code, 200);
    refused(&h.main(&h.asha, "Kids/Asha/Album"), 409, words);
    // One around it, and one inside it.
    let h = home(
        &[
            ("Kids/Asha/Album/a.jpg", 1),
            ("Kids/Asha/Old/Private/p.jpg", 2),
        ],
        &[],
    );
    assert_eq!(h.main(&h.sam, "Kids/Asha/Old/Private").code, 200);
    refused(&h.main(&h.asha, "Kids/Asha/Old"), 409, words);
}

/// NIT b 8: another person's Plan of a delete, and their merge, answer as ones that are not
/// there.
#[test]
fn another_persons_plan_is_no_plan() {
    let h = home(&[("Kids/Asha/a.jpg", 1), ("Kids/Asha/b.jpg", 0)], &[]);
    let plan = h.delete_plan(&h.sam, &["Kids/Asha/a.jpg"]);
    assert_eq!(plan.code, 200, "{}", text(&plan));
    let mut missing = plan.json();
    missing["id"] = json!("0123456789abcdef0123456789abcdef");
    let (theirs, none) = (h.press(&h.asha, &plan.json()), h.press(&h.asha, &missing));
    assert_eq!((theirs.code, text(&theirs)), (none.code, text(&none)));
    // A merge of the owner, undone by its number.
    h.conn()
        .execute(
            "INSERT INTO copy_jobs(id,created,expires,who,kind,state,plan) VALUES(77,1,1,?1,'merge','done','{}')",
            [json!({"key": "owner", "name": "Sam", "id": 0, "folders": []}).to_string()],
        )
        .unwrap();
    let undo = |id: i64| {
        let r = h.post("/api/copy/undo", &h.asha, &json!({"id": id}).to_string());
        (r.code, text(&r))
    };
    assert_eq!(undo(77), undo(78));
}

/// Review 2: a folder that is a copy of another is a finding too. A clean-up of the whole folder
/// takes no folder in it that a setting names, neither one named before the Plan nor since.
#[test]
fn a_clean_up_of_a_whole_folder_takes_no_folder_a_setting_names() {
    for hidden in [true, false] {
        for before in [true, false] {
            let h = home(
                &[
                    ("Kids/Asha/Spare/a.jpg", 3),
                    ("Kids/Asha/Spare/Sub/b.jpg", 4),
                    ("Shared/Best/a.jpg", 3),
                    ("Shared/Best/Sub/b.jpg", 4),
                ],
                &[],
            );
            for at in ["Kids/Asha/Spare/Sub/b.jpg", "Kids/Asha/Spare/a.jpg"] {
                h.old(at);
                h.old(&at.replace("Kids/Asha/Spare", "Shared/Best"));
            }
            h.scan(&h.sam);
            let name_it = || {
                if hidden {
                    h.hide(&["Kids/Asha/Spare/Sub"]);
                } else {
                    h.person(&h.sam, "Ravi", "family", &["Kids/Asha/Spare/Sub"]);
                }
            };
            let conn = tidydrive::db::open(&h.config.db_path()).unwrap();
            let (group, dir): (i64, i64) = conn
                .query_row(
                    "SELECT m.group_id,m.item_id FROM group_members m
                      JOIN groups g ON g.id=m.group_id AND g.kind='folder'
                      JOIN dirs d ON d.id=m.item_id WHERE CAST(d.name AS TEXT)='Spare'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            if before {
                name_it();
            }
            let ask = json!({"ask": {"kind": "members", "members": [[group, dir]]}, "days": 30});
            let plan = h.post("/api/cleanup/plan", &h.asha, &ask.to_string());
            if before {
                refused(&plan, 403, SETTINGS_HOLD);
            } else {
                assert_eq!(plan.code, 200, "{}", text(&plan));
                name_it();
                let ran = h.press(&h.asha, &plan.json());
                assert!(!text(&ran).contains("Sub"), "{}", text(&ran));
            }
            assert!(h.has("Kids/Asha/Spare/Sub/b.jpg"), "{hidden} {before}");
        }
    }
}
