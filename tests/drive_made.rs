//! Copy to Archive, the Stage 3a must-fix list from 2b (planning, stage-2b/rulings.md):
//! (a) ruling Q(f) term 2: the folders a copy makes are written down with it (path, device,
//!     inode), so after a restart they are its own: a copy cut below a .git it made is whole;
//! (a) ruling Q(g): a folder inside a default target that the copy did not make counts as there
//!     before ("files in" marks and leave-alone name rules apply);
//! (b) the picked folder is found again by its index id when the job starts: followed after a
//!     rename, refused when it is gone, never made again at the old path;
//! (d) UI R2-6: no folder is made until the first file arrives, so a copy of what the Archive
//!     has already leaves no new folder (and nothing is removed to get there).
//! Made-up names only (file 13).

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
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tidydrive::config::Config;

struct Bench {
    place: Place,
    server: Server,
    config: Config,
    owner: String,
    path: PathBuf,
    port: u16,
    env: Vec<(&'static str, String)>,
    _helper: FakeDrives,
}

fn up(port: u16) {
    let end = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn bench(failpoint: Option<&str>, put: impl FnOnce(&Place, &std::path::Path)) -> Bench {
    let place = Place::new();
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(&drive).unwrap();
    put(&place, &drive);
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-ro", "exfat")]);
    let port = free_port();
    let (path, config) = config_file(
        &place,
        "data",
        port,
        "",
        &format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            socket.display(),
            drives.display()
        ),
    );
    let env = vec![("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())];
    let mut first = env.clone();
    if let Some(f) = failpoint {
        first.push(("TIDYDRIVE_FAILPOINT", f.to_string()));
    }
    let server = launch(&path, port, &first);
    up(port);
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        server,
        config,
        owner,
        path,
        port,
        env,
        _helper: helper,
    }
}

impl Bench {
    fn root(&self, p: &str) -> PathBuf {
        self.place.root().join(p)
    }
    fn conn(&self) -> rusqlite::Connection {
        tidydrive::db::open(&self.config.db_path()).unwrap()
    }
    fn dir(&self, path: &str) -> i64 {
        let conn = self.conn();
        let root: i64 = conn
            .query_row("SELECT id FROM roots", [], |r| r.get(0))
            .unwrap();
        tidydrive::db::dir_at(&conn, root, path.as_bytes())
            .unwrap()
            .unwrap()
    }
    fn plan(&self, cookie: &str, extra: Value) -> Value {
        let mut body = json!({"part": "7e57d71e_fde44e5888ba", "names": false});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let got = self
            .server
            .post("/api/drives/plan", cookie, &body.to_string());
        assert_eq!(got.code, 200, "{}", String::from_utf8_lossy(&got.body));
        got.json()
    }
    fn press(&self, cookie: &str, id: i64) -> Reply {
        self.server
            .post("/api/drives/copy", cookie, &json!({"id": id}).to_string())
    }
    /// The program stops dead (a failpoint) and starts again, without it.
    fn restart_after_crash(&mut self) {
        let end = Instant::now() + Duration::from_secs(20);
        while self.server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the failpoint was not reached");
            std::thread::sleep(Duration::from_millis(20));
        }
        self.restart();
    }
    fn restart(&mut self) {
        let _ = self.server.child.kill();
        let _ = self.server.child.wait();
        self.server = launch(&self.path, self.port, &self.env);
        up(self.port);
        self.owner = self.server.login();
    }
    fn list(&self, id: i64, kind: &str) -> String {
        let got = self
            .server
            .get(&format!("/api/drives/copy/{id}/list/{kind}"), &self.owner);
        assert_eq!(
            got.code,
            200,
            "{kind}: {}",
            String::from_utf8_lossy(&got.body)
        );
        String::from_utf8_lossy(&got.body).into_owned()
    }
}

fn hexs(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| hex_of(n.as_bytes())).collect()
}

/// (a) Ruling Q(f), term 2: a copy into a picked folder is cut (the program stops dead) while
/// it brings the files of a .git folder it made; after the restart that folder is known as
/// the copy's own, so the leave-alone name rule does not keep the rest out: the copy is whole.
/// Before the record existed, the rest of .git was kept out and the copy said it was not whole.
#[test]
fn a_copy_stopped_mid_way_below_a_git_folder_is_whole_after_the_restart() {
    let mut b = bench(Some("drive_copy_rename:2"), |place, drive| {
        place.put("Photos/p.jpg", &noise(1, 1000));
        put_on(drive, "Code/.git/HEAD", &noise(5, 1000));
        put_on(drive, "Code/.git/config", &noise(6, 1000));
        put_on(drive, "Code/main.c", &noise(7, 1000));
    });
    let plan = b.plan(&b.owner, json!({"into": {"dir": b.dir("Photos")}}));
    let id = plan["id"].as_i64().unwrap();
    assert_eq!(b.press(&b.owner, id).code, 200);
    b.restart_after_crash();
    // The cut came after the first file arrived in the .git folder the copy made.
    assert!(b.root("Photos/Code/.git").is_dir());
    let made: i64 = b
        .conn()
        .query_row(
            "SELECT count(*) FROM drive_copy_folders WHERE copy=?1 AND dev IS NOT NULL",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(made, 2, "Photos/Code and Photos/Code/.git are written down");
    let job = wait_copy(&b.server, &b.owner, id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["failed"], 0, "{job}");
    // The file named before the cut is found there again (counted as there already, as
    // in any picked folder); the other two arrive now.
    assert_eq!(
        job["copied"].as_i64().unwrap() + job["skipped"].as_i64().unwrap(),
        3,
        "{job}"
    );
    let words = job["message"].as_str().unwrap();
    assert!(!words.contains("not whole"), "{words}");
    for f in ["Code/.git/HEAD", "Code/.git/config", "Code/main.c"] {
        assert!(b.root(&format!("Photos/{f}")).is_file(), "{f}");
    }
}

/// (a) Ruling Q(g): a folder inside the default target that the copy did not make (made
/// through the share while the copy runs, say) counts as there before: the leave-alone name
/// rule on it keeps the drive's files out, and the rest arrives. (When the target itself is
/// there before the copy makes it, the copy goes to a folder of its own: the next test.)
#[test]
fn a_folder_inside_the_default_target_that_the_copy_did_not_make_counts_as_there_before() {
    // "A/first.bin" makes the target; then the copy waits 4 s as it makes sure that the
    // Archive has "B/known.jpg", and the folder comes in that wait.
    let mut b = bench(None, |place, drive| {
        place.put("Photos/p.jpg", &noise(1, 1100));
        put_on(drive, "A/first.bin", &noise(3, 1200));
        put_on(drive, "B/known.jpg", &noise(1, 1100));
        put_on(drive, "Code/.git/config", &noise(5, 1000));
        put_on(drive, "Code/main.c", &noise(7, 1000));
    });
    b.server.child.kill().unwrap();
    b.server.child.wait().unwrap();
    let mut env = b.env.clone();
    env.push(("TIDYDRIVE_SLOW", "proof_claim:4000".into()));
    b.server = launch(&b.path, b.port, &env);
    up(b.port);
    b.owner = b.server.login();
    let plan = b.plan(&b.owner, json!({}));
    let target = plan["target"].as_str().unwrap().to_string();
    assert!(target.starts_with("Drives/Test Drive/"), "{target}");
    let id = plan["id"].as_i64().unwrap();
    assert_eq!(b.press(&b.owner, id).code, 200);
    let end = Instant::now() + Duration::from_secs(20);
    while !b.root(&format!("{target}/A/first.bin")).exists() {
        assert!(Instant::now() < end, "the first file did not arrive");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !b.root(&format!("{target}/Code")).exists(),
        "NOT RUN: the copy made the folder already"
    );
    std::fs::create_dir_all(b.root(&format!("{target}/Code/.git"))).unwrap();
    let job = wait_copy(&b.server, &b.owner, id);
    assert_eq!(job["state"], "done", "{job}");
    assert!(
        !b.root(&format!("{target}/Code/.git/config")).exists(),
        "nothing arrives in a .git folder that was there before"
    );
    assert!(b.root(&format!("{target}/Code/main.c")).is_file());
    assert_eq!(job["failed"], 1, "{job}");
    let not = std::fs::read_to_string(b.root(&format!("{target}/not-copied.csv"))).unwrap();
    assert!(not.contains("Code/.git/config"), "{not}");
    assert!(not.contains("left alone"), "{not}");
}

/// (a) with DRIVES-10: the default target that came between the Plan and the copy is not the
/// copy's. Nothing goes into it, and the whole drive arrives in a folder of the copy's own.
#[test]
fn a_default_target_that_came_after_the_plan_is_left_as_it_is() {
    let b = bench(None, |place, drive| {
        place.put("Photos/p.jpg", &noise(1, 1000));
        put_on(drive, "Code/.git/config", &noise(5, 1000));
        put_on(drive, "Code/main.c", &noise(7, 1000));
    });
    let plan = b.plan(&b.owner, json!({}));
    let target = plan["target"].as_str().unwrap().to_string();
    std::fs::create_dir_all(b.root(&format!("{target}/Code/.git"))).unwrap();
    let id = plan["id"].as_i64().unwrap();
    assert_eq!(b.press(&b.owner, id).code, 200);
    let job = wait_copy(&b.server, &b.owner, id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["failed"], 0, "{job}");
    assert_eq!(job["target"], json!(format!("{target} (2)")), "{job}");
    assert!(files_below(&b.root(&target)).is_empty(), "{job}");
    for f in ["Code/.git/config", "Code/main.c"] {
        assert!(b.root(&format!("{target} (2)/{f}")).is_file(), "{f}");
    }
}

/// (b) The picked folder, renamed by TidyDrive after the Plan: the job finds it by its index
/// id when it starts and goes into it at its new name; nothing is made at the old path.
#[test]
fn a_picked_folder_renamed_after_the_plan_is_found_again_by_its_id() {
    let mut b = bench(None, |place, drive| {
        place.put("Photos/Trip 2019/a.jpg", &noise(1, 1000));
        put_on(drive, "Cam/b.jpg", &noise(5, 1000));
    });
    let trip = b.dir("Photos/Trip 2019");
    let plan = b.plan(
        &b.owner,
        json!({"into": {"dir": trip, "new": hexs(&["From Cam"])}}),
    );
    let id = plan["id"].as_i64().unwrap();
    // Pressed: it waits for its turn (the worker takes it at the next start).
    b.conn()
        .execute("UPDATE drive_copies SET state='waiting' WHERE id=?1", [id])
        .unwrap();
    // Meanwhile the folder is renamed in TidyDrive.
    let rename = b.server.post(
        "/api/files/plan",
        &b.owner,
        &json!({"action": "rename", "things": [{"place": "archive", "id": format!("d{trip}")}], "name": hex_of(b"Trip 2020")}).to_string(),
    );
    assert_eq!(
        rename.code,
        200,
        "{}",
        String::from_utf8_lossy(&rename.body)
    );
    let rename = rename.json();
    let ran = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": rename["id"], "confirm": rename["button"]}).to_string(),
    );
    assert_eq!(ran.code, 200, "{}", String::from_utf8_lossy(&ran.body));
    b.restart();
    let job = wait_copy(&b.server, &b.owner, id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["target"], "Photos/Trip 2020/From Cam", "{job}");
    assert!(b.root("Photos/Trip 2020/From Cam/Cam/b.jpg").is_file());
    assert!(
        !b.root("Photos/Trip 2019").exists(),
        "never made again at the old path"
    );
}

/// (b) The picked folder, gone after the Plan (moved away outside TidyDrive): the job is
/// refused when it starts, and the press is too; nothing is made at the old path.
#[test]
fn a_picked_folder_removed_after_the_plan_refuses_the_job() {
    let mut b = bench(None, |place, drive| {
        place.put("Photos/Trip 2019/a.jpg", &noise(1, 1000));
        put_on(drive, "Cam/b.jpg", &noise(5, 1000));
    });
    let trip = b.dir("Photos/Trip 2019");
    let away = b.place.dir.path().join("away");
    // The press of a Plan whose folder went away since: refused.
    let plan = b.plan(&b.owner, json!({"into": {"dir": trip}}));
    std::fs::rename(b.root("Photos/Trip 2019"), &away).unwrap();
    let pressed = b.press(&b.owner, plan["id"].as_i64().unwrap());
    assert_eq!(
        pressed.code,
        409,
        "{}",
        String::from_utf8_lossy(&pressed.body)
    );
    assert!(
        String::from_utf8_lossy(&pressed.body).contains("not there any more"),
        "{}",
        String::from_utf8_lossy(&pressed.body)
    );
    assert!(!b.root("Photos/Trip 2019").exists());
    // A job pressed while it was there, waiting its turn when it goes away.
    std::fs::rename(&away, b.root("Photos/Trip 2019")).unwrap();
    let plan = b.plan(&b.owner, json!({"into": {"dir": trip}}));
    let id = plan["id"].as_i64().unwrap();
    b.conn()
        .execute("UPDATE drive_copies SET state='waiting' WHERE id=?1", [id])
        .unwrap();
    std::fs::rename(b.root("Photos/Trip 2019"), &away).unwrap();
    // The job that waits: refused when it starts.
    b.restart();
    let job = wait_copy(&b.server, &b.owner, id);
    assert_eq!(job["state"], "failed", "{job}");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("The folder picked for this copy is not there any more"),
        "{job}"
    );
    assert!(
        !b.root("Photos/Trip 2019").exists(),
        "nothing made at the old path"
    );
}

/// (d) UI R2-6: a copy where every file is in the Archive already leaves no new folder: not
/// the dated folder for the owner, not "From …" for family. Nothing was made, so nothing was
/// removed; the lists are kept by TidyDrive and offered on the Drives page.
#[test]
fn a_copy_of_what_the_archive_has_already_leaves_no_new_folder() {
    let b = bench(None, |place, drive| {
        place.put("Kids/Asha/a.jpg", &noise(1, 1000));
        place.put("Photos/b.jpg", &noise(2, 1000));
        put_on(drive, "Cam/a again.jpg", &noise(1, 1000));
        put_on(drive, "Cam/b again.jpg", &noise(2, 1000));
    });
    let before = tree(&b.place);
    // The owner: the dated folder below Drives.
    let plan = b.plan(&b.owner, json!({}));
    let id = plan["id"].as_i64().unwrap();
    assert_eq!(b.press(&b.owner, id).code, 200);
    let job = wait_copy(&b.server, &b.owner, id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        (job["copied"].as_i64(), job["skipped"].as_i64()),
        (Some(0), Some(2)),
        "{job}"
    );
    assert!(!b.root("Drives").exists(), "no folder was made: {job}");
    assert_eq!(job["listsKept"], true, "{job}");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("no folder was made"),
        "{job}"
    );
    let skipped = b.list(id, "skipped");
    assert!(skipped.contains("Cam/a again.jpg"), "{skipped}");
    // Family: "<own folder>/From <drive> <day>" is not made either.
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    let plan = b.plan(&asha, json!({}));
    assert!(
        plan["target"]
            .as_str()
            .unwrap()
            .starts_with("Kids/Asha/From Test Drive"),
        "{plan}"
    );
    let id = plan["id"].as_i64().unwrap();
    assert_eq!(b.press(&asha, id).code, 200);
    let job = wait_copy(&b.server, &asha, id);
    assert_eq!(job["state"], "done", "{job}");
    // Nothing new anywhere in the Archive: no folder, no list, no part-file.
    tree_check(&b.place, &before, &[]);
}

/// Design review 2b R3, NIT A: the drives list shared by every person's answer holds only
/// facts of the drives; each person's own copy (and default target) is added for that person
/// alone. The owner still sees the newest copy of anyone; family only their own.
#[test]
fn the_shared_drives_list_holds_only_drive_facts() {
    let b = bench(None, |place, drive| {
        place.put("Kids/Asha/a.jpg", &noise(1, 1000));
        place.put("Kids/Ravi/r.jpg", &noise(2, 1000));
        put_on(drive, "Cam/b.jpg", &noise(5, 1000));
    });
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    let ravi = b.server.person(&b.owner, "Ravi", "family", &["Kids/Ravi"]);
    let plan = b.plan(&asha, json!({}));
    let id = plan["id"].as_i64().unwrap();
    assert_eq!(b.press(&asha, id).code, 200);
    assert_eq!(wait_copy(&b.server, &asha, id)["state"], "done");
    // The list every answer is made from: no copy in it, so none can go to the wrong person.
    tidydrive::drives::forget_list();
    let shared = tidydrive::drives::fresh_list(&b.conn(), &b.config).unwrap();
    let part = part_of(&shared);
    assert!(part.get("copy").is_none(), "{part}");
    assert!(part.get("copyTo").is_none(), "{part}");
    assert_eq!(part["key"], "7e57d71e_fde44e5888ba");
    // Each person's own answer.
    let of = |cookie: &str| part_of(&b.server.get("/api/drives", cookie).json());
    assert_eq!(of(&asha)["copy"]["id"], id);
    assert_eq!(of(&b.owner)["copy"]["id"], id);
    assert_eq!(of(&ravi)["copy"], Value::Null);
}

/// Design review 3a #5: the record of the folders a copy made goes when the copy's own row is
/// forgotten (a drive not seen for a long time); the rows of a copy that stays, stay.
#[test]
fn the_folders_a_forgotten_copy_made_are_forgotten_with_it() {
    let b = bench(None, |place, drive| {
        place.put("Photos/p.jpg", &noise(1, 1000));
        put_on(drive, "a.jpg", &noise(5, 1000));
    });
    let conn = b.conn();
    let old = tidydrive::db::now() - 40 * 86_400;
    conn.execute(
        "INSERT INTO drive_copies(id,scan,drive,part,label,path,who,state,target,created,finished,files,bytes)
         VALUES(901,0,'0ldd15c','sdc1','Cam','/x','Sam','done',X'4472697665732f43616d',?1,?1,0,0)",
        [old],
    )
    .unwrap();
    for (copy, path) in [(901, "Drives/Cam"), (902, "Photos/From Cam")] {
        conn.execute(
            "INSERT INTO drive_copy_folders(copy,path,dev,ino) VALUES(?1,?2,1,2)",
            rusqlite::params![copy, path.as_bytes().to_vec()],
        )
        .unwrap();
    }
    let left = || -> Vec<i64> {
        conn.prepare("SELECT copy FROM drive_copy_folders ORDER BY copy")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    // The drives list is asked again at most once a second.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while left() != [902] && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert_eq!(b.server.get("/api/drives", &b.owner).code, 200);
    }
    assert_eq!(left(), [902]);
}

/// Design review 3a #16 (must-fix b): a picked folder that went to the Safe Bin after the
/// Plan refuses the job when it starts, and nothing is made at the old path.
#[test]
fn a_picked_folder_that_went_to_the_safe_bin_refuses_the_job() {
    let mut b = bench(None, |place, drive| {
        place.put("Photos/Trip 2019/a.jpg", &noise(1, 1000));
        put_on(drive, "Cam/b.jpg", &noise(5, 1000));
    });
    let plan = b.plan(
        &b.owner,
        json!({"into": {"dir": b.dir("Photos/Trip 2019")}}),
    );
    let id = plan["id"].as_i64().unwrap();
    b.conn()
        .execute("UPDATE drive_copies SET state='waiting' WHERE id=?1", [id])
        .unwrap();
    plant_binned(
        &b.place,
        &[b"Photos/Trip 2019"],
        &[None],
        30,
        tidydrive::db::now(),
    );
    b.restart();
    let job = wait_copy(&b.server, &b.owner, id);
    assert_eq!(job["state"], "failed", "{job}");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("not there any more"),
        "{job}"
    );
    assert!(!b.root("Photos/Trip 2019").exists());
}
