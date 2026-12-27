//! Copy to Archive into a picked or new folder (04 F, 03 section 13, 06 test 26) and with a
//! choice of what to copy (10 B). Without them, Copy to Archive is today's (the existing tests in
//! drive_copy.rs pass unedited).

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
use std::path::PathBuf;
use tidydrive::config::Config;

struct Bench {
    place: Place,
    server: Server,
    config: Config,
    owner: String,
    drive: PathBuf,
}

fn bench(put: impl FnOnce(&Place, &std::path::Path)) -> Bench {
    bench_root("", put)
}

/// A bench whose config has more lines in its `[root]` table (hidden prefixes, for one).
fn bench_root(root_lines: &str, put: impl FnOnce(&Place, &std::path::Path)) -> Bench {
    let place = Place::new();
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(&drive).unwrap();
    put(&place, &drive);
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-ro", "exfat")]);
    std::mem::forget(helper);
    let (server, config) = serve_root(
        &place,
        root_lines,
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
    Bench {
        place,
        server,
        config,
        owner,
        drive,
    }
}

impl Bench {
    fn dir(&self, path: &str) -> i64 {
        let conn = tidydrive::db::open(&self.config.db_path()).unwrap();
        let root: i64 = conn
            .query_row("SELECT id FROM roots", [], |r| r.get(0))
            .unwrap();
        tidydrive::db::dir_at(&conn, root, path.as_bytes())
            .unwrap()
            .unwrap()
    }
    fn plan(&self, cookie: &str, extra: Value) -> Reply {
        let mut body = json!({"part": "7e57d71e_fde44e5888ba", "names": false});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        self.server
            .post("/api/drives/plan", cookie, &body.to_string())
    }
    fn copy(&self, cookie: &str, extra: Value) -> Value {
        let plan = self.plan(cookie, extra);
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        let id = plan.json()["id"].as_i64().unwrap();
        let go = self
            .server
            .post("/api/drives/copy", cookie, &json!({"id": id}).to_string());
        assert_eq!(go.code, 200, "{}", String::from_utf8_lossy(&go.body));
        wait_copy(&self.server, cookie, id)
    }
    fn root(&self, p: &str) -> PathBuf {
        self.place.root().join(p)
    }
}

fn hexs(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| hex_of(n.as_bytes())).collect()
}

#[test]
fn a_picked_folder_takes_the_files_in_the_drives_layout_and_new_folders_come_only_at_the_copy() {
    let b = bench(|place, drive| {
        place.put("Photos/Trip 2019/a.jpg", &noise(1, 3000));
        place.put("Photos/Trip 2019/Day 1/b.jpg", &noise(2, 3000));
        put_on(drive, "Cam/a.jpg", &noise(1, 3000)); // same name, same content: there already
        put_on(drive, "Cam/Day 1/b.jpg", &noise(9, 3000)); // same name, other content: (2)
        put_on(drive, "Cam/Day 1/c.jpg", &noise(3, 3000)); // new
    });
    let trip = b.dir("Photos/Trip 2019");
    // A plan with a new folder makes nothing; a cancelled one leaves nothing behind.
    let plan = b.plan(
        &b.owner,
        json!({"into": {"dir": trip, "new": hexs(&["From Cam"])}}),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let p = plan.json();
    assert_eq!(p["picked"], true);
    assert_eq!(p["targetNew"], json!(["From Cam"]));
    assert_eq!(
        p["targetShown"],
        "Archive > Photos > Trip 2019 > From Cam (new folder)"
    );
    assert!(
        !b.root("Photos/Trip 2019/From Cam").exists(),
        "made only when the copy starts"
    );
    // Into the picked folder itself.
    let job = b.copy(&b.owner, json!({"into": {"dir": trip}}));
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        std::fs::read(b.root("Photos/Trip 2019/Cam/Day 1/c.jpg")).unwrap(),
        noise(3, 3000)
    );
    assert_eq!(
        std::fs::read(b.root("Photos/Trip 2019/Day 1/b.jpg")).unwrap(),
        noise(2, 3000),
        "nothing existing is touched"
    );
    assert!(b.root("Photos/Trip 2019/Cam/Day 1/b.jpg").exists());
    assert!(
        !b.root("Photos/Trip 2019/Cam/a.jpg").exists(),
        "the Archive has it: not copied"
    );
    // The lists are not among the person's files; they are served to the owner.
    assert!(!b.root("Photos/Trip 2019/copied.csv").exists());
    assert!(
        !b.root("Drives").exists(),
        "nothing went to the dated folder"
    );
    let id = job["id"].as_i64().unwrap();
    let list = b
        .server
        .get(&format!("/api/drives/copy/{id}/list/copied"), &b.owner);
    assert_eq!(list.code, 200);
    assert!(String::from_utf8_lossy(&list.body).contains("Cam/Day 1/c.jpg"));
    assert_eq!(list.header("content-type"), Some("text/csv; charset=utf-8"));
    assert_eq!(
        b.server
            .get(&format!("/api/drives/copy/{id}/list/other"), &b.owner)
            .code,
        404
    );
    let family = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    assert_eq!(
        b.server
            .get(&format!("/api/drives/copy/{id}/list/copied"), &family)
            .code,
        403
    );
    let viewer = b.server.person(&b.owner, "Tara", "viewer", &[]);
    assert_eq!(
        b.server
            .get(&format!("/api/drives/copy/{id}/list/copied"), &viewer)
            .code,
        403
    );
    // "Same folder as last time" is offered next time.
    let again = b.plan(&b.owner, json!({})).json();
    assert_eq!(again["lastTarget"]["dir"], trip);
    assert_eq!(again["lastTarget"]["shown"], "Archive > Photos > Trip 2019");
    assert_eq!(again["picked"], false, "without a pick the plan is today's");
}

#[test]
fn new_folders_are_made_when_the_copy_starts() {
    let b = bench(|place, drive| {
        place.put("Photos/x.jpg", &noise(1, 1000));
        put_on(drive, "a.jpg", &noise(5, 1000));
    });
    let photos = b.dir("Photos");
    let job = b.copy(
        &b.owner,
        json!({"into": {"dir": photos, "new": hexs(&["Trip 2019", "Day 1"])}}),
    );
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        std::fs::read(b.root("Photos/Trip 2019/Day 1/a.jpg")).unwrap(),
        noise(5, 1000)
    );
}

#[test]
fn a_target_a_person_may_not_use_is_refused_on_the_server() {
    let b = bench(|place, drive| {
        place.put("Kids/Asha/a.jpg", &noise(1, 1000));
        place.put("Kids/Ravi/r.jpg", &noise(2, 1000));
        place.put("Photos/Kept/k.jpg", &noise(3, 1000));
        place.put("Private-configs/p.txt", b"p");
        put_on(drive, "b.jpg", &noise(5, 1000));
    });
    let family = b.server.person(
        &b.owner,
        "Asha",
        "family",
        &["Kids/Asha", "Private-configs"],
    );
    // Family: only inside their own folders, never the top, never someone else's.
    let asha = b.dir("Kids/Asha");
    assert_eq!(b.plan(&family, json!({"into": {"dir": asha}})).code, 200);
    assert_eq!(
        b.plan(
            &family,
            json!({"into": {"dir": asha, "new": hexs(&["Trip 2019"])}})
        )
        .code,
        200
    );
    // The number of a folder she may not see answers as one that is not there.
    let missing = b.plan(&family, json!({"into": {"dir": 999_999}}));
    assert_eq!(missing.code, 409);
    for (dir, code) in [
        (b.dir("Kids/Ravi"), 409),
        (b.dir("Kids"), 403),
        (b.dir("Photos"), 409),
    ] {
        let got = b.plan(&family, json!({"into": {"dir": dir}}));
        assert_eq!(got.code, code, "{}", String::from_utf8_lossy(&got.body));
        assert_eq!(got.body == missing.body, code == 409);
    }
    let top = b.plan(&family, json!({"into": {"dir": 0}}));
    assert_eq!(top.code, 403);
    // A hidden prefix stays the owner's, even when it is the person's own folder.
    let hidden = b.dir("Private-configs");
    let got = b.plan(&family, json!({"into": {"dir": hidden}}));
    assert_eq!((got.code, got.body), (409, missing.body));
    assert_eq!(b.plan(&b.owner, json!({"into": {"dir": hidden}})).code, 200);
    // Ruling N1 (changed in the 2b fix round, from "the fixed dated folder stays allowed for
    // family, as today (12 E)"): with two folders of her own she must pick one.
    assert_eq!(b.plan(&family, json!({})).code, 409);
    // A protected folder, a bad new name, too many levels, a name taken by a file.
    let kept = b.dir("Photos/Kept");
    let protect = b.server.post(
        "/api/protect",
        &b.owner,
        r#"{"kind":"folder","path":"Photos/Kept"}"#,
    );
    assert_eq!(
        protect.code,
        200,
        "{}",
        String::from_utf8_lossy(&protect.body)
    );
    assert_eq!(b.plan(&b.owner, json!({"into": {"dir": kept}})).code, 409);
    let photos = b.dir("Photos");
    for bad in [
        &[".."][..],
        &["a/b"],
        &[".tidydrive-safebin"],
        &[" Trip"],
        &[""],
    ] {
        let got = b.plan(&b.owner, json!({"into": {"dir": photos, "new": hexs(bad)}}));
        assert!(matches!(got.code, 409 | 403), "{bad:?}: {}", got.code);
    }
    let nine: Vec<&str> = vec!["a"; 9];
    assert_eq!(
        b.plan(
            &b.owner,
            json!({"into": {"dir": photos, "new": hexs(&nine)}})
        )
        .code,
        409
    );
    b.place.put("Photos/Day 1", b"a file");
    let taken = b.plan(
        &b.owner,
        json!({"into": {"dir": photos, "new": hexs(&["Day 1"])}}),
    );
    assert_eq!(taken.code, 409);
    assert!(
        taken.json()["error"]
            .as_str()
            .unwrap()
            .contains("already a file")
    );
    assert_eq!(
        b.plan(&b.owner, json!({"into": {"dir": 999_999}})).code,
        409
    );
}

#[test]
fn only_what_is_chosen_is_copied() {
    let b = bench(|place, drive| {
        place.put("Photos/x.jpg", &noise(1, 1000));
        put_on(drive, "Cam/2019/a.jpg", &noise(5, 1000));
        put_on(drive, "Cam/2019/left out.jpg", &noise(6, 1000));
        put_on(drive, "Cam/2020/b.jpg", &noise(7, 1000));
        put_on(drive, "Documents/d.pdf", &noise(8, 1000));
    });
    // Nothing chosen, or only excludes: refused in words.
    let none = b.plan(
        &b.owner,
        json!({"pick": {"include": [], "exclude": hexs(&["Cam"])}}),
    );
    assert_eq!(none.code, 409);
    assert!(
        none.json()["error"]
            .as_str()
            .unwrap()
            .contains("Nothing is chosen")
    );
    let empty_folder = b.plan(&b.owner, json!({"pick": {"include": hexs(&["Nowhere"])}}));
    assert_eq!(empty_folder.code, 409);
    // A ticked folder with one file left out, counted without a scan.
    let pick = json!({"include": hexs(&["Cam/2019"]), "exclude": hexs(&["Cam/2019/left out.jpg"])});
    let plan = b.plan(&b.owner, json!({"pick": pick.clone()})).json();
    assert_eq!(plan["chosen"], json!({"files": 1, "bytes": 1000}), "{plan}");
    assert_eq!(plan["need"], 1000);
    // UI review 2b #2: the Plan's words are for the chosen part, not the whole drive.
    assert!(
        plan["lines"]
            .to_string()
            .contains("What you chose holds 1.00 KB"),
        "{plan}"
    );
    let job = b.copy(&b.owner, json!({"pick": pick}));
    assert_eq!(job["state"], "done", "{job}");
    let into = b.root(job["target"].as_str().unwrap());
    assert!(into.join("Cam/2019/a.jpg").exists());
    assert!(!into.join("Cam/2019/left out.jpg").exists());
    assert!(!into.join("Cam/2020").exists());
    assert!(!into.join("Documents").exists());
    // The job's list of the chosen files does not stand for a scan of the whole drive.
    let list = b.server.get("/api/drives", &b.owner).json();
    assert_ne!(part_of(&list)["scan"]["state"], "done", "{list}");
    // After a real scan, the chosen part is counted from it.
    assert_eq!(
        b.server
            .post(
                "/api/drives/scan",
                &b.owner,
                r#"{"part":"7e57d71e_fde44e5888ba"}"#
            )
            .code,
        200
    );
    wait_scan(&b.server, &b.owner);
    let plan = b
        .plan(&b.owner, json!({"pick": {"include": hexs(&["Cam"])}}))
        .json();
    assert_eq!(plan["chosen"]["files"], 3, "{plan}");
    assert_eq!(plan["files"], 2, "a.jpg is in the Archive now: {plan}");
    // Too many rules.
    let many: Vec<String> = (0..10_001)
        .map(|i| hex_of(format!("f{i}").as_bytes()))
        .collect();
    let too = b.plan(&b.owner, json!({"pick": {"include": many}}));
    assert_eq!(too.code, 409);
    assert_eq!(
        too.json()["error"],
        "Too many ticks. Tick whole folders instead."
    );
    let _ = &b.drive;
}

/// 10 A: the Archive's selection counts follow the tick rules, three deep: a ticked folder, an
/// unticked folder inside it, a ticked file inside that; an untick never widens the selection.
#[test]
fn the_archive_selection_counts_ticks_and_unticks_three_deep() {
    let b = bench(|place, _| {
        place.put("Photos/a.jpg", &noise(1, 100));
        place.put("Photos/Old/b.jpg", &noise(2, 100));
        place.put("Photos/Old/c.jpg", &noise(3, 100));
        place.put("Photos/Old/Trip 2019/d.jpg", &noise(4, 100));
        place.put("Other/e.jpg", &noise(5, 100));
    });
    let conn = tidydrive::db::open(&b.config.db_path()).unwrap();
    let file = |name: &str| -> i64 {
        conn.query_row(
            "SELECT id FROM files WHERE CAST(name AS TEXT)=?1",
            [name],
            |r| r.get(0),
        )
        .unwrap()
    };
    let (photos, old, trip) = (
        b.dir("Photos"),
        b.dir("Photos/Old"),
        b.dir("Photos/Old/Trip 2019"),
    );
    let ask = |body: Value| {
        let got = b.server.post("/api/selection", &b.owner, &body.to_string());
        assert_eq!(got.code, 200, "{}", String::from_utf8_lossy(&got.body));
        got.json()
    };
    assert_eq!(ask(json!({"dirs": [photos]}))["files"], 4);
    let s = ask(json!({"dirs": [photos], "exDirs": [old]}));
    assert_eq!(s["files"], 1, "{s}");
    let s = ask(json!({"dirs": [photos, trip], "exDirs": [old], "files": [file("c.jpg")]}));
    assert_eq!(s["files"], 3, "a.jpg, c.jpg and d.jpg: {s}");
    let s = ask(json!({"dirs": [photos], "exFiles": [file("a.jpg")]}));
    assert_eq!(s["files"], 3, "{s}");
    // Design review 2b #7: one limit and one sentence for tick rules, 10,000 and 256 KiB.
    let many: Vec<i64> = (1..=10_001).collect();
    let too = b.server.post(
        "/api/selection",
        &b.owner,
        &json!({"files": many}).to_string(),
    );
    assert_eq!(too.code, 400);
    assert_eq!(
        too.json()["error"],
        "Too many ticks. Tick whole folders instead."
    );
    let ok: Vec<i64> = (1..=10_000).collect();
    assert_eq!(
        b.server
            .post(
                "/api/selection",
                &b.owner,
                &json!({"files": ok}).to_string()
            )
            .code,
        200
    );
    let big = format!("{{\"files\":[{}]}}", "1,".repeat(140_000) + "1");
    let too_big = b.server.post("/api/selection", &b.owner, &big);
    assert_eq!(
        too_big.code, 400,
        "a body over 256 KiB is too many ticks too"
    );
    assert_eq!(
        too_big.json()["error"],
        "Too many ticks. Tick whole folders instead."
    );
    // An untick alone chooses nothing, and never more than the ticks.
    assert_eq!(ask(json!({"exDirs": [photos]}))["files"], 0);
    assert_eq!(
        ask(json!({"files": [file("e.jpg")], "exDirs": [photos]}))["files"],
        1
    );
}

impl Bench {
    fn conn(&self) -> rusqlite::Connection {
        tidydrive::db::open(&self.config.db_path()).unwrap()
    }
    fn press(&self, cookie: &str, id: i64) -> Reply {
        self.server
            .post("/api/drives/copy", cookie, &json!({"id": id}).to_string())
    }
    fn protect(&self, path: &str) {
        self.protect_as("folder", path)
    }
    /// The folder and everything below it.
    fn protect_all(&self, path: &str) {
        self.protect_as("tree", path)
    }
    fn protect_as(&self, kind: &str, path: &str) {
        let got = self.server.post(
            "/api/protect",
            &self.owner,
            &json!({"kind": kind, "path": path}).to_string(),
        );
        assert_eq!(got.code, 200, "{}", String::from_utf8_lossy(&got.body));
    }
    fn list(&self, cookie: &str, id: i64, kind: &str) -> String {
        let got = self
            .server
            .get(&format!("/api/drives/copy/{id}/list/{kind}"), cookie);
        assert_eq!(
            got.code,
            200,
            "{kind}: {}",
            String::from_utf8_lossy(&got.body)
        );
        String::from_utf8_lossy(&got.body).into_owned()
    }
    fn error(reply: &Reply) -> String {
        reply.json()["error"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }
}

/// MUST 1 (safety 1, security 3, design 1): a folder protected between the Plan and the press
/// is caught when Copy is pressed, and nothing lands.
#[test]
fn a_folder_protected_between_plan_and_press_is_refused_and_nothing_lands() {
    let b = bench(|place, drive| {
        place.put("Kids/Asha/a.jpg", &noise(1, 1000));
        put_on(drive, "b.jpg", &noise(5, 1000));
    });
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    let plan = b.plan(&asha, json!({"into": {"dir": b.dir("Kids/Asha")}}));
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    b.protect("Kids/Asha");
    let press = b.press(&asha, plan.json()["id"].as_i64().unwrap());
    assert_eq!(press.code, 409, "{}", String::from_utf8_lossy(&press.body));
    assert!(
        Bench::error(&press).contains("protected"),
        "{}",
        Bench::error(&press)
    );
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!b.root("Kids/Asha/b.jpg").exists());
}

/// MUST 1: a folder taken away from a family member after the Plan: saving the person logs
/// them out, so the press cannot come; a job that waits already is stopped when it starts.
#[test]
fn a_folder_taken_away_after_the_plan_gets_nothing() {
    let b = bench(|place, drive| {
        place.put("Kids/Asha/a.jpg", &noise(1, 1000));
        place.put("Kids/Ravi/r.jpg", &noise(2, 1000));
        put_on(drive, "b.jpg", &noise(5, 1000));
    });
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    let plan = b.plan(&asha, json!({"into": {"dir": b.dir("Kids/Asha")}}));
    assert_eq!(plan.code, 200);
    let job = plan.json()["id"].as_i64().unwrap();
    let conn = b.conn();
    conn.execute("UPDATE drive_copies SET state='waiting' WHERE id=?1", [job])
        .unwrap();
    let id: i64 = conn
        .query_row("SELECT id FROM people WHERE name='Asha'", [], |r| r.get(0))
        .unwrap();
    let saved = b.server.post(
        "/api/people/save",
        &b.owner,
        &json!({"id": id, "name": "Asha", "role": "family", "folders": ["Kids/Ravi"]}).to_string(),
    );
    assert_eq!(saved.code, 200, "{}", String::from_utf8_lossy(&saved.body));
    let (state, message) = run_here(&b, &conn, job);
    assert_eq!(state, "failed", "{message}");
    assert!(
        message.contains("Copy to Archive can only go into your own folders."),
        "{message}"
    );
    assert!(!b.root("Kids/Asha/b.jpg").exists());
}

/// Runs a copy job in this process, as the worker would, and gives its state and words.
fn run_here(b: &Bench, conn: &rusqlite::Connection, id: i64) -> (String, String) {
    // One at a time: the fake mount is one setting of the whole test process.
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: set under the lock above, only to the one drive folder of a bench, the value
    // its servers are given too; nothing else in this process reads it meanwhile.
    unsafe { std::env::set_var("TIDYDRIVE_FAKE_MOUNT", b.drive.display().to_string()) };
    let (engine, _) = engine(&b.config);
    let gate = tidydrive::gate::Gate::new(b.config.schedule().unwrap());
    tidydrive::drive_copy::run_copy(conn, &engine, &gate, id).unwrap();
    conn.query_row(
        "SELECT state,message FROM drive_copies WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

/// MUST 1: the job checks the folder again when it starts, so a folder protected after the
/// press (while the copy waits for its turn, or across a restart) gets nothing, not even the
/// new folders of the Plan.
#[test]
fn a_folder_protected_after_the_press_stops_the_job_before_anything_is_made() {
    let b = bench(|place, drive| {
        place.put("Kids/Asha/a.jpg", &noise(1, 1000));
        put_on(drive, "b.jpg", &noise(5, 1000));
    });
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    let plan = b.plan(
        &asha,
        json!({"into": {"dir": b.dir("Kids/Asha"), "new": hexs(&["From Cam"])}}),
    );
    assert_eq!(plan.code, 200);
    let id = plan.json()["id"].as_i64().unwrap();
    // Pressed: the job waits for its turn (the worker is not told, so it waits for us).
    let conn = b.conn();
    conn.execute("UPDATE drive_copies SET state='waiting' WHERE id=?1", [id])
        .unwrap();
    b.protect_all("Kids/Asha");
    let (state, message) = run_here(&b, &conn, id);
    assert_eq!(state, "failed", "{message}");
    assert!(message.contains("protected"), "{message}");
    assert!(message.contains("Nothing was copied"), "{message}");
    assert!(!b.root("Kids/Asha/From Cam").exists(), "nothing is made");
    assert!(!b.root("Kids/Asha/b.jpg").exists());
}

/// MUST 1 (security 1): a hidden prefix below the family member's own picked folder gets no
/// file, in any letter case, and the lists name no path below it.
#[test]
fn nothing_lands_below_a_hidden_folder_inside_the_picked_folder_and_the_lists_name_none() {
    let b = bench_root("hidden_prefixes=['Kids/Asha/Private']", |place, drive| {
        place.put("Kids/Asha/a.jpg", &noise(1, 1000));
        place.put("Kids/Asha/Private/diary.jpg", &noise(2, 1000));
        place.put("Kids/Asha/Private/secret name.jpg", &noise(3, 1000));
        put_on(drive, "Other/x.jpg", &noise(2, 1000)); // the diary's content
        put_on(drive, "Private/secret name.jpg", &noise(4, 1000));
        put_on(drive, "private/new.jpg", &noise(5, 1000)); // another letter case
        put_on(drive, "Trip 2019/c.jpg", &noise(6, 1000));
    });
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    // The hidden folder itself stays refused, as one that is not there.
    let direct = b.plan(&asha, json!({"into": {"dir": b.dir("Kids/Asha/Private")}}));
    assert_eq!(direct.code, 409);
    let job = b.copy(&asha, json!({"into": {"dir": b.dir("Kids/Asha")}}));
    assert_eq!(job["state"], "done", "{job}");
    assert!(b.root("Kids/Asha/Trip 2019/c.jpg").exists());
    assert!(!b.root("Kids/Asha/Private/secret name (2).jpg").exists());
    assert!(!b.root("Kids/Asha/private").exists());
    assert!(!b.root("Kids/Asha/Private/new.jpg").exists());
    let id = job["id"].as_i64().unwrap();
    let copied = b.list(&asha, id, "copied");
    let skipped = b.list(&asha, id, "skipped");
    let not = b.list(&asha, id, "not-copied");
    for list in [&copied, &skipped, &not] {
        assert!(!list.contains("Kids/Asha/Private"), "{list}");
        assert!(!list.contains("diary"), "{list}");
    }
    assert!(skipped.contains("Other/x.jpg"), "{skipped}");
    assert!(skipped.contains("in the Archive"), "{skipped}");
    assert!(
        not.contains("private/new.jpg,its name cannot be used there"),
        "{not}"
    );
    assert!(not.contains("Private/secret name.jpg"), "{not}");
    // The owner's own copy of the same goes in.
    let job = b.copy(&b.owner, json!({"into": {"dir": b.dir("Kids/Asha")}}));
    assert_eq!(job["state"], "done", "{job}");
    assert!(b.root("Kids/Asha/Private/secret name (2).jpg").exists());
}

/// MUST 1 (safety 2, security 2): protected and left-alone folders below the picked folder get
/// nothing, by a mark or by a leave-alone rule's name; the rest goes in.
#[test]
fn nothing_lands_in_a_protected_or_left_alone_folder_below_the_picked_folder() {
    let b = bench(|place, drive| {
        place.put("Photos/Kept/k.jpg", &noise(1, 1000));
        place.put("Photos/Alone/l.jpg", &noise(2, 1000));
        put_on(drive, "Kept/new.jpg", &noise(5, 1000));
        put_on(drive, "Alone/new.jpg", &noise(6, 1000));
        put_on(drive, "Work/.git/config", &noise(7, 1000));
        put_on(drive, "Work/w.txt", &noise(8, 1000));
    });
    b.protect("Photos/Kept");
    let left = b.server.post(
        "/api/leave-alone",
        &b.owner,
        &json!({"dir": b.dir("Photos/Alone"), "label": "Leave Alone alone"}).to_string(),
    );
    assert_eq!(left.code, 200, "{}", String::from_utf8_lossy(&left.body));
    let job = b.copy(&b.owner, json!({"into": {"dir": b.dir("Photos")}}));
    assert_eq!(job["state"], "done", "{job}");
    assert!(!b.root("Photos/Kept/new.jpg").exists());
    assert!(!b.root("Photos/Alone/new.jpg").exists());
    // Ruling Q(a) (changed in the 2b fix round, from "a drive's .git is kept out"): a .git
    // the copy makes itself takes its files; a backup must be whole.
    assert!(b.root("Photos/Work/.git/config").exists());
    assert!(b.root("Photos/Work/w.txt").exists());
    let not = b.list(&b.owner, job["id"].as_i64().unwrap(), "not-copied");
    assert!(
        not.contains("Kept/new.jpg,\"it would go into Photos/Kept, which is protected"),
        "{not}"
    );
    assert!(
        not.contains("Alone/new.jpg,\"it would go into Photos/Alone, which is left alone"),
        "{not}"
    );
    assert!(!not.contains("Work/.git/config"), "{not}");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("2 files could not be copied"),
        "{job}"
    );
}

/// Ruling N1: a family member's default is a new folder in their own folder; with several
/// they must pick; the fixed Drives folder only with no folder of their own; the owner keeps
/// it. Every case on the server.
#[test]
fn family_copies_by_default_into_their_own_folder_never_the_drives_folder() {
    let b = bench(|place, drive| {
        place.put("Kids/Asha/a.jpg", &noise(1, 1000));
        place.put("Kids/Ravi/r.jpg", &noise(2, 1000));
        place.put("Shared/s.jpg", &noise(3, 1000));
        put_on(drive, "b.jpg", &noise(5, 1000));
    });
    let shared = b
        .server
        .post("/api/people/shared", &b.owner, r#"{"folders":["Shared"]}"#);
    assert_eq!(
        shared.code,
        200,
        "{}",
        String::from_utf8_lossy(&shared.body)
    );
    // One folder of her own: "<own>/From <drive> <day>".
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    let plan = b.plan(&asha, json!({})).json();
    let target = plan["target"].as_str().unwrap().to_string();
    assert!(target.starts_with("Kids/Asha/From Test Drive 20"), "{plan}");
    assert_eq!(plan["picked"], false);
    let job = b.copy(&asha, json!({}));
    assert_eq!(job["state"], "done", "{job}");
    assert!(b.root(&format!("{target}/b.jpg")).exists());
    assert!(!b.root("Drives").exists(), "never the Drives folder");
    // Several: she must pick one.
    let ravi = b
        .server
        .person(&b.owner, "Ravi", "family", &["Kids/Ravi", "Kids/Asha"]);
    let several = b.plan(&ravi, json!({}));
    assert_eq!(several.code, 409);
    assert!(Bench::error(&several).contains("Pick one of your folders"));
    // Never into a shared folder they only look at, never the top.
    for dir in [b.dir("Shared"), 0] {
        assert_eq!(b.plan(&ravi, json!({"into": {"dir": dir}})).code, 403);
    }
    // No folder of their own cannot be: saving a family member needs one. Should it come
    // about, the fixed Drives folder is theirs (a unit test of the rule pins it).
    // The owner keeps the Drives folder.
    let plan = b.plan(&b.owner, json!({})).json();
    assert!(
        plan["target"]
            .as_str()
            .unwrap()
            .starts_with("Drives/Test Drive/20")
    );
}

/// Ruling N2 and UI 4: a typed new folder name follows the Windows rules too, and a name that
/// is there already, in any letter case, is refused in words; "(new folder)" is said only of
/// a folder that is not there. Names copied from the drive are kept exactly.
#[test]
fn typed_folder_names_follow_the_windows_rules_and_copied_names_stay_as_they_are() {
    let odd = "con:a?\u{202E}gpj.exe";
    let b = bench(|place, drive| {
        place.put("Photos/Trip 2019/a.jpg", &noise(1, 1000));
        place.put("Photos/Day 1", b"a file");
        put_on(drive, odd, &noise(5, 1000));
    });
    let photos = b.dir("Photos");
    let try_new =
        |names: Vec<String>| b.plan(&b.owner, json!({"into": {"dir": photos, "new": names}}));
    for (bad, words) in [
        ("con", "kept for Windows"),
        ("Lpt1.txt", "kept for Windows"),
        ("a:b", "Windows cannot open it"),
        ("a?", "Windows cannot open it"),
        ("trail.", "Windows cannot open it"),
        ("a\u{202E}b", "direction of writing"),
        ("a\u{2066}b", "direction of writing"),
        ("a\u{061C}b", "direction of writing"),
        ("a\u{0085}b", "control characters"),
        ("Trip 2019", "is there already. Open it"),
        ("TRIP 2019", "differ only in capitals"),
        ("Day 1", "already a file named Day 1"),
    ] {
        let got = try_new(hexs(&[bad]));
        assert_eq!(got.code, 409, "{bad:?}");
        assert!(
            Bench::error(&got).contains(words),
            "{bad:?}: {}",
            Bench::error(&got)
        );
    }
    let not_text = try_new(vec!["ff41".into()]);
    assert_eq!(not_text.code, 409);
    assert!(Bench::error(&not_text).contains("plain text"));
    // Design 3: the first new name decides; below a file nothing can be made.
    let deeper = try_new(hexs(&["Day 1", "More"]));
    assert!(Bench::error(&deeper).contains("already a file named Day 1"));
    // Copied names are kept exactly, odd as they are.
    let job = b.copy(
        &b.owner,
        json!({"into": {"dir": photos, "new": hexs(&["From Cam"])}}),
    );
    assert_eq!(job["state"], "done", "{job}");
    assert!(b.root(&format!("Photos/From Cam/{odd}")).exists());
    // "(new folder)" is not said of it any more; making it again is refused in words.
    let again = try_new(hexs(&["From Cam"]));
    assert!(Bench::error(&again).contains("From Cam is there already"));
}

/// Safety review 2b #3: a part-file written down with a copy is taken away at the next start,
/// whatever became of the copy; a note is let go only when the file is gone or not ours, and
/// stays while its folder cannot be opened.
#[test]
fn a_noted_part_file_is_taken_away_at_the_next_start() {
    use std::os::unix::fs::MetadataExt;
    let b = bench(|place, drive| {
        place.put("Photos/a.jpg", &noise(1, 1000));
        put_on(drive, "b.jpg", &noise(5, 1000));
    });
    let photos = b.dir("Photos");
    let mut ids = Vec::new();
    for _ in 0..3 {
        let plan = b.plan(&b.owner, json!({"into": {"dir": photos}}));
        assert_eq!(plan.code, 200);
        ids.push(plan.json()["id"].as_i64().unwrap());
        // A Plan replaces the one before it: each is kept by ending it at once.
        b.conn()
            .execute(
                "UPDATE drive_copies SET state='failed' WHERE id=?1",
                [ids.last().unwrap()],
            )
            .unwrap();
    }
    let conn = b.conn();
    let note = |id: i64, name: &str, target: &str| {
        let at = b.root(&format!("{target}/{name}"));
        let meta = std::fs::metadata(&at).ok();
        conn.execute(
            "UPDATE drive_copies SET target=?2, part_name=?3, part_dev=?4, part_ino=?5 WHERE id=?1",
            rusqlite::params![
                id,
                target.as_bytes(),
                name.as_bytes(),
                meta.as_ref().map_or(1, |m| m.dev() as i64),
                meta.as_ref().map_or(1, |m| m.ino() as i64)
            ],
        )
        .unwrap();
    };
    // 1. Ours, left by a copy stopped while it was stopping.
    let ours = format!(".tidydrive-part-drive-{}-7", ids[0]);
    b.place.put(&format!("Photos/{ours}"), b"half a copy");
    note(ids[0], &ours, "Photos");
    // 2. A file of that name that is not ours (another inode): it stays, the note goes.
    let theirs = format!(".tidydrive-part-drive-{}-8", ids[1]);
    b.place.put(&format!("Photos/{theirs}"), b"someone else's");
    note(ids[1], &theirs, "Photos");
    b.place.put("Photos/swap", b"someone else's");
    std::fs::rename(b.root("Photos/swap"), b.root(&format!("Photos/{theirs}"))).unwrap();
    // 3. Its folder is gone (moved through the share): the note stays for the next start.
    note(ids[2], ".tidydrive-part-drive-9-9", "Photos/Moved away");
    conn.execute(
        "UPDATE drive_copies SET state='stopping' WHERE id=?1",
        [ids[0]],
    )
    .unwrap();
    let (engine, _) = engine(&b.config);
    tidydrive::drive_copy::clean_left_parts(&conn, &engine).unwrap();
    tidydrive::drives::unfinished(&conn).unwrap();
    let noted = |id: i64| -> Option<Vec<u8>> {
        conn.query_row(
            "SELECT part_name FROM drive_copies WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert!(
        !b.root(&format!("Photos/{ours}")).exists(),
        "our part-file is gone"
    );
    assert_eq!(noted(ids[0]), None);
    assert!(
        b.root(&format!("Photos/{theirs}")).exists(),
        "a file not ours stays"
    );
    assert_eq!(noted(ids[1]), None);
    assert!(noted(ids[2]).is_some(), "kept, to be tried again");
    let state: String = conn
        .query_row(
            "SELECT state FROM drive_copies WHERE id=?1",
            [ids[0]],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "stopped");
}

/// Safety review 2b #4: drive names the Archive keeps for TidyDrive are left out in any letter
/// case, also when the copy goes to the Archive's top.
#[test]
fn names_kept_for_tidydrive_are_left_out_in_any_letter_case() {
    let b = bench(|place, drive| {
        place.put("Photos/a.jpg", &noise(1, 1000));
        put_on(drive, ".TidyDrive-SafeBin/a.jpg", &noise(5, 1000));
        put_on(drive, ".TIDYDRIVE-PART-x", &noise(6, 1000));
        put_on(drive, "Cam/.ZFS/z.jpg", &noise(7, 1000));
        put_on(drive, "Cam/c.jpg", &noise(8, 1000));
    });
    let job = b.copy(&b.owner, json!({"into": {"dir": 0}}));
    assert_eq!(job["state"], "done", "{job}");
    assert!(b.root("Cam/c.jpg").exists());
    assert!(!b.root(".TidyDrive-SafeBin").exists());
    assert!(!b.root(".TIDYDRIVE-PART-x").exists());
    assert!(!b.root("Cam/.ZFS").exists());
    let not = b.list(&b.owner, job["id"].as_i64().unwrap(), "not-copied");
    assert!(
        not.contains(".TidyDrive-SafeBin/a.jpg,its name is kept"),
        "{not}"
    );
}

/// Design review 2b #2: a copy of a choice does not make the drive look never scanned.
#[test]
fn a_copy_of_a_choice_leaves_the_last_scan_standing() {
    let b = bench(|place, drive| {
        place.put("Photos/a.jpg", &noise(1, 1000));
        put_on(drive, "Cam/a.jpg", &noise(5, 1000));
        put_on(drive, "Cam/b.jpg", &noise(6, 1000));
    });
    let scan = b.server.post(
        "/api/drives/scan",
        &b.owner,
        r#"{"part":"7e57d71e_fde44e5888ba"}"#,
    );
    assert_eq!(scan.code, 200);
    wait_scan(&b.server, &b.owner);
    assert_eq!(b.plan(&b.owner, json!({})).json()["scanned"], true);
    let job = b.copy(&b.owner, json!({"pick": {"include": hexs(&["Cam/a.jpg"])}}));
    assert_eq!(job["state"], "done", "{job}");
    let plan = b.plan(&b.owner, json!({})).json();
    assert_eq!(plan["scanned"], true, "{plan}");
    assert_eq!(plan["files"], 2, "the scan's own figures: {plan}");
    let list = b.server.get("/api/drives", &b.owner).json();
    assert_eq!(part_of(&list)["scan"]["state"], "done", "{list}");
}

/// Design review 2b #4: the count of a choice without a scan follows the rules of the copy.
#[test]
fn the_count_of_a_choice_follows_the_rules_of_the_copy() {
    let b = bench(|place, drive| {
        place.put("Photos/a.jpg", &noise(1, 1000));
        put_on(
            drive,
            "System Volume Information/IndexerVolumeGuid",
            &noise(5, 1000),
        );
        put_on(drive, "a.jpg", &noise(6, 1000));
        put_on(drive, "Cam/b.jpg", &noise(7, 1000));
    });
    let pick = json!({"include": hexs(&[""])});
    let plan = b.plan(&b.owner, json!({"pick": pick.clone()})).json();
    assert_eq!(plan["chosen"], json!({"files": 2, "bytes": 2000}), "{plan}");
    let job = b.copy(&b.owner, json!({"pick": pick}));
    assert_eq!(job["files"], 2, "{job}");
}

/// Design review 2b #15: a left-alone folder is refused as the target, and a file added to a
/// ticked folder between the Plan and the press is copied (the choice is rules, not a list).
#[test]
fn a_left_alone_target_is_refused_and_a_file_added_after_the_plan_is_copied() {
    let b = bench(|place, drive| {
        place.put("Photos/Alone/l.jpg", &noise(1, 1000));
        place.put("Photos/p.jpg", &noise(2, 1000));
        put_on(drive, "Cam/a.jpg", &noise(5, 1000));
    });
    let left = b.server.post(
        "/api/leave-alone",
        &b.owner,
        &json!({"dir": b.dir("Photos/Alone"), "label": "Leave Alone alone"}).to_string(),
    );
    assert_eq!(left.code, 200);
    let alone = b.plan(&b.owner, json!({"into": {"dir": b.dir("Photos/Alone")}}));
    assert_eq!(alone.code, 409);
    assert!(
        Bench::error(&alone).contains("left alone"),
        "{}",
        Bench::error(&alone)
    );
    let plan = b.plan(
        &b.owner,
        json!({"into": {"dir": b.dir("Photos")}, "pick": {"include": hexs(&["Cam"])}}),
    );
    assert_eq!(plan.code, 200);
    put_on(&b.drive, "Cam/added later.jpg", &noise(6, 1000));
    let id = plan.json()["id"].as_i64().unwrap();
    assert_eq!(b.press(&b.owner, id).code, 200);
    let job = wait_copy(&b.server, &b.owner, id);
    assert_eq!(job["state"], "done", "{job}");
    assert!(b.root("Photos/Cam/added later.jpg").exists());
}

/// Ruling Q(a): a backup must be whole. A drive with a .git folder arrives whole in a new
/// destination, the default dated folder and a new folder below a picked one alike: the
/// leave-alone name rule guards what is in the Archive already, not what the copy makes.
#[test]
fn a_drive_with_a_git_folder_arrives_whole_in_a_new_destination() {
    let b = bench(|place, drive| {
        place.put("Photos/p.jpg", &noise(1, 1000));
        put_on(drive, "Code/.git/config", &noise(5, 1000));
        put_on(drive, "Code/.git/objects/ab/cd", &noise(6, 1000));
        put_on(drive, "Code/main.c", &noise(7, 1000));
    });
    let whole = |job: &Value, into: &str| {
        assert_eq!(job["state"], "done", "{job}");
        assert_eq!(job["failed"], 0, "{job}");
        assert!(
            !job["message"]
                .as_str()
                .unwrap()
                .contains("could not be copied"),
            "{job}"
        );
        for f in ["Code/.git/config", "Code/.git/objects/ab/cd", "Code/main.c"] {
            assert!(b.root(&format!("{into}/{f}")).exists(), "{into}/{f}");
        }
    };
    let dated = b.copy(&b.owner, json!({}));
    let into = dated["target"].as_str().unwrap().to_string();
    whole(&dated, &into);
    assert!(!b.root(&format!("{into}/not-copied.csv")).exists());
    // The same drive into a new folder below a picked one. Its content is in the Archive now,
    // so each file is found there; the point is that none is kept out.
    let job = b.copy(
        &b.owner,
        json!({"into": {"dir": b.dir("Photos"), "new": hexs(&["From Code"])}}),
    );
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["failed"], 0, "{job}");
}

/// Ruling Q(a): the same copy into an existing left-alone folder is refused: picked as the
/// target, at the Plan; met below a picked folder, each file is kept out, named in
/// not-copied.csv with the reason, and the result says so.
#[test]
fn the_same_copy_into_an_existing_left_alone_folder_is_refused() {
    let b = bench(|place, drive| {
        place.put("Work/Code/.git/HEAD", &noise(1, 1000));
        place.put("Work/Code/main.c", &noise(2, 1000));
        put_on(drive, "Code/.git/config", &noise(5, 1000));
        put_on(drive, "Code/main.c", &noise(7, 1000));
    });
    let git = b.plan(&b.owner, json!({"into": {"dir": b.dir("Work/Code/.git")}}));
    assert_eq!(git.code, 409);
    assert!(
        Bench::error(&git).contains("left alone"),
        "{}",
        Bench::error(&git)
    );
    let job = b.copy(&b.owner, json!({"into": {"dir": b.dir("Work")}}));
    assert_eq!(job["state"], "done", "{job}");
    assert!(
        !b.root("Work/Code/.git/config").exists(),
        "nothing arrives in it"
    );
    assert!(b.root("Work/Code/main (2).c").exists(), "the rest arrives");
    let not = b.list(&b.owner, job["id"].as_i64().unwrap(), "not-copied");
    assert!(
        not.contains("Code/.git/config,\"it would go into Work/Code/.git, which is left alone"),
        "{not}"
    );
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("1 file could not be copied"),
        "{job}"
    );
}

/// Security confirm R2-1: someone made a viewer while their copy waits gets nothing: the job
/// reads their role again when it starts.
#[test]
fn a_person_made_a_viewer_while_their_copy_waits_gets_nothing() {
    let b = bench(|place, drive| {
        place.put("Kids/Asha/a.jpg", &noise(1, 1000));
        put_on(drive, "b.jpg", &noise(5, 1000));
    });
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    let plan = b.plan(&asha, json!({"into": {"dir": b.dir("Kids/Asha")}}));
    assert_eq!(plan.code, 200);
    let job = plan.json()["id"].as_i64().unwrap();
    let conn = b.conn();
    conn.execute("UPDATE drive_copies SET state='waiting' WHERE id=?1", [job])
        .unwrap();
    let id: i64 = conn
        .query_row("SELECT id FROM people WHERE name='Asha'", [], |r| r.get(0))
        .unwrap();
    let saved = b.server.post(
        "/api/people/save",
        &b.owner,
        &json!({"id": id, "name": "Asha", "role": "viewer", "folders": ["Kids/Asha"]}).to_string(),
    );
    assert_eq!(saved.code, 200, "{}", String::from_utf8_lossy(&saved.body));
    let (state, message) = run_here(&b, &conn, job);
    assert_eq!(state, "failed", "{message}");
    assert!(
        message.contains("may not copy into the Archive any more"),
        "{message}"
    );
    assert!(message.contains("Nothing was copied"), "{message}");
    assert!(!b.root("Kids/Asha/b.jpg").exists());
}

/// Ruling Q(f), term 1: after a restart, a folder this copy made below a picked folder looks
/// as if it was there before, and a leave-alone name rule on it (a drive's .git) keeps the
/// rest of its files out. The result says the copy is not whole and that a copy into a new
/// folder brings the rest, never the same folder again; that second copy ends whole and copies
/// nothing twice that the Archive has.
#[test]
fn a_copy_cut_inside_a_folder_it_made_says_it_is_not_whole_and_a_new_folder_brings_the_rest() {
    let b = bench(|place, drive| {
        place.put("Photos/p.jpg", &noise(1, 1000));
        // As the first run left it before the cut: Photos/Code/.git made by the copy, with
        // config in it already.
        place.put("Photos/Code/.git/config", &noise(5, 1000));
        put_on(drive, "Code/.git/config", &noise(5, 1000));
        put_on(drive, "Code/.git/HEAD", &noise(6, 1000));
        put_on(drive, "Code/main.c", &noise(7, 1000));
    });
    let first = b.copy(&b.owner, json!({"into": {"dir": b.dir("Photos")}}));
    assert_eq!(first["state"], "done", "{first}");
    let words = first["message"].as_str().unwrap();
    assert!(words.contains("This copy is not whole"), "{words}");
    assert!(
        words.contains("copy this drive to the Archive again into a new folder"),
        "{words}"
    );
    assert!(!words.contains("same folder"), "{words}");
    assert!(!b.root("Photos/Code/.git/HEAD").exists());
    assert!(b.root("Photos/Code/main.c").exists());
    let not = b.list(&b.owner, first["id"].as_i64().unwrap(), "not-copied");
    assert!(not.contains("a copy into a new folder brings it"), "{not}");
    // Safety review 2b R4-1: the same folder is never offered again.
    let next = b.plan(&b.owner, json!({})).json();
    assert_eq!(next["lastTarget"], Value::Null, "{next}");
    // The Archive's index learns what the first copy brought.
    b.server.scan_when_free(&b.owner);
    // The same picked folder again keeps them out again; a new folder takes them.
    let second = b.copy(
        &b.owner,
        json!({"into": {"dir": b.dir("Photos"), "new": hexs(&["From Code"])}}),
    );
    assert_eq!(second["state"], "done", "{second}");
    assert_eq!(second["failed"], 0, "{second}");
    assert!(
        !second["message"].as_str().unwrap().contains("not whole"),
        "{second}"
    );
    assert_eq!(second["copied"], 1, "only HEAD was missing: {second}");
    assert_eq!(
        second["skipped"], 2,
        "config and main.c are in the Archive: {second}"
    );
    assert!(b.root("Photos/From Code/Code/.git/HEAD").exists());
    assert!(!b.root("Photos/From Code/Code/main.c").exists());
}

// ---- UI review 2b round 2, R2-2: the path-leak audit, one test per answer ----

/// Asha (family, Kids/Asha) has copied the drive into her default folder; Ravi (family, two
/// folders of his own) and the owner look. Gives the bench, the cookies and Asha's copy id.
fn asha_copied() -> (Bench, String, String, i64) {
    let b = bench(|place, drive| {
        place.put("Kids/Asha/a.jpg", &noise(1, 1000));
        place.put("Kids/Ravi/r.jpg", &noise(2, 1000));
        place.put("Keep/k.jpg", &noise(3, 1000));
        put_on(drive, "Cam/b.jpg", &noise(5, 1000));
        put_on(drive, "Cam/a again.jpg", &noise(1, 1000));
    });
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    let ravi = b
        .server
        .person(&b.owner, "Ravi", "family", &["Kids/Ravi", "Keep"]);
    let job = b.copy(&asha, json!({}));
    assert_eq!(job["state"], "done", "{job}");
    assert!(
        job["target"]
            .as_str()
            .unwrap()
            .starts_with("Kids/Asha/From Test Drive")
    );
    let id = job["id"].as_i64().unwrap();
    (b, asha, ravi, id)
}

fn no_asha(what: &str, reply: &Reply) {
    let body = String::from_utf8_lossy(&reply.body);
    assert!(
        !body.contains("Kids/Asha"),
        "{what} names Asha's folder: {body}"
    );
    // The words of a drive copy name a folder as "Kids > Asha" (handover 16 part A).
    assert!(
        !body.contains("Kids > Asha"),
        "{what} names Asha's folder: {body}"
    );
    assert!(
        !body.contains("From Test Drive"),
        "{what} names Asha's folder: {body}"
    );
}

/// The Drives page: family never sees another person's copy, its folder or its words; the
/// owner sees it; each person is told where their own copy would go (R2-2, R2-3).
#[test]
fn audit_the_drives_page_names_no_other_persons_folder() {
    let (b, asha, ravi, _) = asha_copied();
    let list = b.server.get("/api/drives", &ravi);
    assert_eq!(list.code, 200);
    no_asha("/api/drives", &list);
    let part = part_of(&list.json());
    assert_eq!(part["copy"], Value::Null, "{part}");
    assert_eq!(
        part["copyTo"],
        json!({"path": null, "pick": true}),
        "{part}"
    );
    let mine = part_of(&b.server.get("/api/drives", &asha).json());
    assert!(
        mine["copy"]["target"]
            .as_str()
            .unwrap()
            .starts_with("Kids/Asha/")
    );
    assert!(
        mine["copyTo"]["path"]
            .as_str()
            .unwrap()
            .starts_with("Kids/Asha/From Test Drive 20"),
        "{mine}"
    );
    let owner = part_of(&b.server.get("/api/drives", &b.owner).json());
    assert!(
        owner["copy"]["message"]
            .as_str()
            .unwrap()
            .contains("into Kids > Asha > From Test Drive")
    );
    assert!(
        owner["copyTo"]["path"]
            .as_str()
            .unwrap()
            .starts_with("Drives/Test Drive/20"),
        "{owner}"
    );
}

/// A copy's own answer and its three lists: the owner and the person who ran it only.
#[test]
fn audit_a_copy_and_its_lists_are_for_their_person_only() {
    let (b, asha, ravi, id) = asha_copied();
    let job = b.server.get(&format!("/api/drives/copy/{id}"), &ravi);
    assert!(matches!(job.code, 403 | 404), "{}", job.code);
    no_asha("/api/drives/copy/{id}", &job);
    for kind in ["copied", "skipped", "not-copied"] {
        let got = b
            .server
            .get(&format!("/api/drives/copy/{id}/list/{kind}"), &ravi);
        assert!(matches!(got.code, 403 | 404), "{kind}: {}", got.code);
        no_asha(kind, &got);
    }
    assert_eq!(
        b.server.get(&format!("/api/drives/copy/{id}"), &asha).code,
        200
    );
    // Her default folder is the copy's own: its lists are in it, among her files.
    let target = b
        .server
        .get(&format!("/api/drives/copy/{id}"), &asha)
        .json()["target"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(b.root(&format!("{target}/copied.csv")).exists());
}

/// History: a family member reads only their own lines.
#[test]
fn audit_history_names_no_other_persons_folder() {
    let (b, asha, ravi, _) = asha_copied();
    no_asha("/api/history", &b.server.get("/api/history", &ravi));
    let hers = String::from_utf8_lossy(&b.server.get("/api/history", &asha).body).into_owned();
    assert!(hers.contains("Kids > Asha > From Test Drive"), "{hers}");
}

/// The Jobs view, the status line and the safety line.
#[test]
fn audit_jobs_and_status_lines_name_no_other_persons_folder() {
    let (b, _, ravi, _) = asha_copied();
    for path in [
        "/api/copy/jobs",
        "/api/progress",
        "/api/safety-line",
        "/api/places",
    ] {
        let got = b.server.get(path, &ravi);
        assert_eq!(got.code, 200, "{path}");
        no_asha(path, &got);
    }
}

/// Look inside a drive, and the drive as a place: where the Archive has a file is said only
/// where the person may see it.
#[test]
fn audit_looking_inside_a_drive_names_no_other_persons_folder() {
    let (b, _, ravi, _) = asha_copied();
    for path in [
        "/api/drives/inside?part=7e57d71e_fde44e5888ba&folder=Cam",
        "/api/place/list?place=drive:7e57d71e_fde44e5888ba&rel=",
        &format!(
            "/api/place/list?place=drive:7e57d71e_fde44e5888ba&rel={}",
            hex_of(b"Cam")
        ),
    ] {
        let got = b.server.get(path, &ravi);
        assert_eq!(
            got.code,
            200,
            "{path}: {}",
            String::from_utf8_lossy(&got.body)
        );
        no_asha(path, &got);
    }
}

/// Design review 2b round 3, NIT B: a family member keeps sight of their own newest copy when
/// someone else copied the drive after them; the owner sees the newest copy of anyone.
#[test]
fn audit_each_family_member_sees_their_own_newest_copy() {
    let (b, asha, ravi, _) = asha_copied();
    let job = b.copy(&ravi, json!({"into": {"dir": b.dir("Keep")}}));
    assert_eq!(job["state"], "done", "{job}");
    let hers = part_of(&b.server.get("/api/drives", &asha).json());
    assert!(
        hers["copy"]["target"]
            .as_str()
            .unwrap()
            .starts_with("Kids/Asha/From"),
        "{hers}"
    );
    let his = part_of(&b.server.get("/api/drives", &ravi).json());
    assert_eq!(his["copy"]["target"], "Keep", "{his}");
    no_asha("/api/drives as Ravi", &b.server.get("/api/drives", &ravi));
    let owner = part_of(&b.server.get("/api/drives", &b.owner).json());
    assert_eq!(owner["copy"]["target"], "Keep", "{owner}");
}

/// Design review 2b round 3, NIT C: a stopped copy, a failed one whose words name the folder,
/// and a running one of Asha's name nothing of hers to Ravi or Neha.
#[test]
fn audit_stopped_failed_and_running_copies_name_no_other_persons_folder() {
    let (b, _, ravi, _) = asha_copied();
    let neha = b.server.person(&b.owner, "Neha", "viewer", &["Kids/Asha"]);
    let conn = b.conn();
    let asha_key: String = conn
        .query_row("SELECT who_key FROM drive_copies WHERE id=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    for (state, message) in [
        (
            "stopped",
            "Copy to Archive stopped. The files copied so far stay in the Archive.",
        ),
        (
            "failed",
            "Copy to Archive stopped: the folder Kids/Asha/From Test Drive 2026-12-11 cannot be opened. Nothing was copied.",
        ),
        ("running", ""),
    ] {
        conn.execute(
            "INSERT INTO drive_copies(scan,drive,part,label,path,who,who_key,state,target,created,files,bytes,message)
             VALUES(0,'7e57d71e_fde44e5888ba','sdb1','Test Drive','/x','Asha',?1,?2,CAST('Kids/Asha/From Test Drive 2026-12-11' AS BLOB),?3,0,0,?4)",
            rusqlite::params![asha_key, state, tidydrive::db::now(), message],
        )
        .unwrap();
        // The list is kept for a second.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let got = b.server.get("/api/drives", &ravi);
        assert_eq!(got.code, 200, "{state}");
        no_asha(&format!("/api/drives as Ravi, a {state} copy"), &got);
        // A viewer may read the list of drives (no actions); never anyone's copy.
        let viewer = b.server.get("/api/drives", &neha);
        assert_eq!(viewer.code, 200, "{state}");
        assert_eq!(part_of(&viewer.json())["copy"], Value::Null, "{state}");
        no_asha(&format!("/api/drives as Neha, a {state} copy"), &viewer);
        let owner = b.server.get("/api/drives", &b.owner).json();
        assert_eq!(part_of(&owner)["copy"]["state"], state, "the owner sees it");
    }
}

/// Security review 3a MUST 2: the picked folder found again by its id is checked for the person
/// before anything is written. The owner moves Asha's picked folder into a hidden folder: her
/// press is refused and nothing names the hidden path to her, at the press, at the job's start,
/// and after the owner's Undo.
#[test]
fn audit_a_picked_folder_moved_where_family_may_not_see_is_never_named_to_them() {
    let b = bench_root("hidden_prefixes=['Owner/Private']", |place, drive| {
        place.put("Kids/Asha/Album/a.jpg", &noise(1, 1000));
        place.put("Owner/Private/p.jpg", &noise(2, 1000));
        put_on(drive, "b.jpg", &noise(5, 1000));
    });
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    let album = b.dir("Kids/Asha/Album");
    let plan = b.plan(&asha, json!({"into": {"dir": album}}));
    assert_eq!(plan.code, 200);
    let id = plan.json()["id"].as_i64().unwrap();
    // A second Plan of hers waits for its turn when the folder goes.
    let owner_move = |b: &Bench| -> i64 {
        let rel = |p: &str| json!({"place": "archive", "rel": hex_of(p.as_bytes())});
        let plan = b.server.post(
            "/api/files/plan",
            &b.owner,
            &json!({"action": "move", "things": [rel("Kids/Asha/Album")], "to": rel("Owner/Private")}).to_string(),
        );
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        let plan = plan.json();
        // As the dialog does: its lines were shown before the press (planning BA, UI MUST 1).
        let ran = b.server.post(
            "/api/files/run",
            &b.owner,
            &json!({"id": plan["id"], "confirm": plan["button"], "shown": true}).to_string(),
        );
        assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
        ran.json()["seq"].as_i64().unwrap()
    };
    let seq = owner_move(&b);
    let pressed = b.press(&asha, id);
    assert_eq!(
        pressed.code,
        403,
        "{}",
        String::from_utf8_lossy(&pressed.body)
    );
    let hidden = |what: &str, reply: &Reply| {
        let body = String::from_utf8_lossy(&reply.body);
        assert!(
            !body.contains("Private"),
            "{what} names the hidden folder: {body}"
        );
    };
    hidden("the press", &pressed);
    hidden(
        "her copy",
        &b.server.get(&format!("/api/drives/copy/{id}"), &asha),
    );
    hidden("the Drives page", &b.server.get("/api/drives", &asha));
    // The owner's Undo of that move would take the folder out of the hidden one, which only a
    // move with its dialog does (ruling S(ii)): the owner moves it back so.
    let undo = b.server.post(
        "/api/files/undo",
        &b.owner,
        &json!({"seq": seq}).to_string(),
    );
    assert_eq!(undo.code, 409, "{}", String::from_utf8_lossy(&undo.body));
    let rel = |p: &str| json!({"place": "archive", "rel": hex_of(p.as_bytes())});
    let back = b.server.post(
        "/api/files/plan",
        &b.owner,
        &json!({"action": "move", "things": [rel("Owner/Private/Album")], "to": rel("Kids/Asha")})
            .to_string(),
    );
    assert_eq!(back.code, 200, "{}", String::from_utf8_lossy(&back.body));
    let back = back.json();
    assert_eq!(back["needsDialog"], true);
    // As the dialog does: its lines were shown before the press (planning BA, UI MUST 1).
    let ran = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": back["id"], "confirm": back["button"], "shown": true}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    let copy = b.server.get(&format!("/api/drives/copy/{id}"), &asha);
    hidden("her copy after the Undo", &copy);
    assert_eq!(
        copy.json()["target"],
        "Kids/Asha/Album",
        "{}",
        String::from_utf8_lossy(&copy.body)
    );
    // At the job's start: the job waits, the folder goes again, the job is refused.
    let plan = b.plan(&asha, json!({"into": {"dir": album}}));
    let job = plan.json()["id"].as_i64().unwrap();
    let conn = b.conn();
    conn.execute("UPDATE drive_copies SET state='waiting' WHERE id=?1", [job])
        .unwrap();
    owner_move(&b);
    let (state, message) = run_here(&b, &conn, job);
    assert_eq!(state, "failed", "{message}");
    assert!(!message.contains("Private"), "{message}");
    hidden(
        "her waiting copy",
        &b.server.get(&format!("/api/drives/copy/{job}"), &asha),
    );
    hidden("the Drives page after", &b.server.get("/api/drives", &asha));
    let target: Vec<u8> = conn
        .query_row("SELECT target FROM drive_copies WHERE id=?1", [job], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(
        target, b"Kids/Asha/Album",
        "nothing written before the check"
    );
}
