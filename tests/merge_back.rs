//! The way back of a merge: Undo merge and Put back after later renames, by a person whose
//! folders changed, after a part-way end, after a stop of the program at any step, and after
//! the time in the Safe Bin. Every file that went comes back, or the words say what did not.

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod running;

use common::*;
use running::*;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tidydrive::config::Config;
use tidydrive::safe::Who;

const SAFETY: &str = "[safety]\nsnapshots='off'\nowner_name='Sam'\n";
const DAY: i64 = 86_400;

/// A merge of Other into Keep on a running server.
struct Merged {
    place: Place,
    config: Config,
    path: PathBuf,
    port: u16,
    server: Option<Server>,
    owner: String,
    before: Vec<String>,
    id: i64,
    job: Value,
}

/// Every file of the Archive outside the Safe Bin.
fn live(place: &Place) -> Vec<String> {
    (fix::tree(place).into_iter())
        .filter(|(_, e)| e.kind != "Directory")
        .map(|(p, _)| String::from_utf8(p).unwrap())
        .collect()
}

fn up(server: &Server) {
    let end = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", server.port)).is_err() {
        assert!(Instant::now() < end, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Until the pass over the changed folders is done and no scan runs.
fn settled(config: &Config) {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        if !tidydrive::scan::owed::pass_due(&conn).unwrap()
            && tidydrive::scan::unfinished(&conn).unwrap().is_none()
        {
            return;
        }
        assert!(Instant::now() < end, "the pass did not end in 30 s");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn said(r: &Reply) -> String {
    format!("{} {}", r.code, String::from_utf8_lossy(&r.body))
}

fn id_of(server: &Server, cookie: &str, path: &str) -> i64 {
    let mut tree = server.get("/api/tree/0", cookie).json();
    let mut id = 0;
    for name in path.split('/') {
        id = (tree["children"].as_array().unwrap().iter())
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in {tree}"))["id"]
            .as_i64()
            .unwrap();
        tree = server.get(&format!("/api/tree/{id}"), cookie).json();
    }
    id
}

/// Two files of Keep and four of Other, one of them in both under another name and album.
fn planted() -> Place {
    let place = Place::new();
    place.put("Keep/x.txt", &noise(1, 1000));
    place.put("Keep/Old/IMG_1.jpg", &noise(50, 3000));
    for i in 0..3u64 {
        place.put(&format!("Other/f{i}.bin"), &noise(100 + i, 2000));
    }
    place.put("Other/Trip 2019/Mira on the beach.jpg", &noise(50, 3000));
    place
}

/// The merge, by the way of the pages, with the new name `name`; `env` is for the server.
fn merged(place: Place, name: Option<&str>, env: &[(&str, String)]) -> Merged {
    let before = live(&place);
    let port = free_port();
    let (path, config) = config_file(&place, "data", port, "", SAFETY);
    let server = launch(&path, port, env);
    up(&server);
    let owner = server.login();
    server.scan(&owner);
    let ask = json!({"kind": "merge", "dir": id_of(&server, &owner, "Keep"),
        "other": id_of(&server, &owner, "Other"), "name": name, "days": 30});
    let plan = server.post("/api/copy/plan", &owner, &ask.to_string());
    assert_eq!(plan.code, 200, "{}", said(&plan));
    let plan = plan.json();
    let press = json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
    let run = server.post("/api/copy/run", &owner, &press.to_string());
    assert_eq!(run.code, 200, "{}", said(&run));
    let id = plan["id"].as_i64().unwrap();
    let job = server.wait_for(&owner, &format!("/api/copy/jobs/{id}"), |j| {
        matches!(j["state"].as_str(), Some("done" | "failed"))
    });
    settled(&config);
    Merged {
        place,
        config,
        path,
        port,
        server: Some(server),
        owner,
        before,
        id,
        job,
    }
}

impl Merged {
    /// Whether the merge's line in History has its button.
    fn offered(&self) -> Value {
        let lines = self.server().get("/api/history", &self.owner).json();
        (lines["lines"].as_array().unwrap().iter())
            .find(|l| l["kind"] == "merged")
            .unwrap()["open"]
            .clone()
    }
    fn server(&self) -> &Server {
        self.server.as_ref().unwrap()
    }
    fn undo(&self) -> Reply {
        let ask = json!({"id": self.id}).to_string();
        self.server().post("/api/copy/undo", &self.owner, &ask)
    }
    fn put_back(&self) -> Reply {
        let ask = json!({"batch": self.job["batch"]}).to_string();
        (self.server()).post("/api/safebin/put-back", &self.owner, &ask)
    }
    fn rename(&self, from: &str, to: &str) {
        let ask = json!({"action": "rename", "name": hex::encode(to),
            "things": [{"place": "archive", "rel": hex::encode(from)}]});
        let plan = (self.server()).post("/api/files/plan", &self.owner, &ask.to_string());
        assert_eq!(plan.code, 200, "{}", said(&plan));
        let press = json!({"id": plan.json()["id"], "confirm": plan.json()["button"]});
        let run = (self.server()).post("/api/files/run", &self.owner, &press.to_string());
        assert_eq!(run.code, 200, "{}", said(&run));
        settled(&self.config);
    }
    /// The program stops and starts again, without the failpoint of before.
    fn again(&mut self) {
        self.server = None;
        self.server = Some(launch(&self.path, self.port, &[]));
        up(self.server());
        self.owner = self.server().login();
    }
    /// What was in Other is there again, every file, under its own name; nothing waits.
    fn all_back(&self, what: &str) {
        let now = live(&self.place);
        let gone: Vec<_> = (self.before.iter())
            .filter(|f| f.starts_with("Other/") && !now.contains(f))
            .collect();
        assert!(gone.is_empty(), "{what}: not back {gone:?} in {now:#?}");
        let twice = now.iter().any(|f| f.contains("(restored)"));
        assert!(!twice, "{what}: {now:#?}");
    }
    fn conn(&self) -> rusqlite::Connection {
        tidydrive::db::open(&self.config.db_path()).unwrap()
    }
    fn result(&self) -> Value {
        let r: String = (self.conn())
            .query_row("SELECT result FROM copy_jobs WHERE id=?1", [self.id], |r| {
                r.get(0)
            })
            .unwrap();
        serde_json::from_str(&r).unwrap()
    }
    /// Asks for Undo merge of a server that stops dead while it does it.
    fn undo_cut(&mut self, point: &str) {
        self.server = None;
        let env = [("TIDYDRIVE_FAILPOINT", point.to_string())];
        let server = launch(&self.path, self.port, &env);
        up(&server);
        let cookie = server.login();
        self.server = Some(server);
        let host = self.server().host();
        let body = json!({"id": self.id}).to_string();
        let text = format!(
            "POST /api/copy/undo HTTP/1.1\r\nConnection: close\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\nCookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let mut s = std::net::TcpStream::connect(&host).unwrap();
        std::io::Write::write_all(&mut s, text.as_bytes()).unwrap();
        let mut got = Vec::new();
        let _ = std::io::Read::read_to_end(&mut s, &mut got);
        let got = String::from_utf8_lossy(&got).into_owned();
        assert!(got.is_empty(), "{point} was not reached: {got}");
        let end = Instant::now() + Duration::from_secs(20);
        while (self.server.as_mut().unwrap().child.try_wait().unwrap()).is_none() {
            assert!(Instant::now() < end, "the program still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// The nightly removal, day by day until the time of the merge's batch is over.
fn days_pass(config: &Config, last: i64) -> (i64, i64) {
    let (engine, clock) = fix::engine(config);
    let start = chrono::Utc::now().timestamp();
    let (mut purged, mut held) = (0, 0);
    for d in 0..=last {
        clock.set(start + d * DAY);
        let o = engine.purge_due().unwrap();
        purged += o.purged;
        held += o.held;
    }
    (purged, held)
}

/// MERGE-2: the merged folder took the other folder's name. The other folder is there again
/// under it after Undo, and nothing of it lands in the folder that stayed.
#[test]
fn undo_brings_the_other_folder_back_when_the_merged_one_took_its_name() {
    let m = merged(planted(), Some("Other"), &[]);
    let r = m.undo();
    assert_eq!(r.code, 200, "{}", said(&r));
    m.all_back(&said(&r));
    assert!(m.place.root().join("Keep/x.txt").exists());
}

/// MERGE-2: an older batch from the old Other goes back to Other after that Undo too, and an
/// index that says the place of the program before does not hold its items at the start.
#[test]
fn an_older_batch_of_the_folder_that_went_keeps_its_place_too() {
    let place = planted();
    place.put("Other/old.txt", &noise(7, 800));
    let now = chrono::Utc::now().timestamp() - DAY;
    let old = fix::plant_binned(&place, &[b"Other/old.txt"], &[Some(b"Keep/x.txt")], 90, now);
    let mut m = merged(place, Some("Other"), &[]);
    assert_eq!(m.undo().code, 200);
    let at = |m: &Merged| -> (Vec<u8>, Option<String>) {
        (m.conn())
            .query_row(
                "SELECT path,held FROM bin_items WHERE batch=?1",
                [&old.batch],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    };
    assert_eq!(at(&m), (b"Other/old.txt".to_vec(), None), "in the index");
    // As the program before wrote it down.
    (m.conn())
        .execute(
            "UPDATE bin_items SET path=CAST('Keep/old.txt' AS BLOB) WHERE batch=?1",
            [&old.batch],
        )
        .unwrap();
    m.again();
    assert_eq!(at(&m), (b"Other/old.txt".to_vec(), None), "after a start");
    let ask = json!({"batch": old.batch}).to_string();
    let r = (m.server()).post("/api/safebin/put-back", &m.owner, &ask);
    assert_eq!(r.code, 200, "{}", said(&r));
    assert!(m.place.root().join("Other/old.txt").exists());
}

/// Undo merge cut at each of its steps: after the next start one more press ends it, and every
/// file is back, whichever name the merged folder had.
#[test]
fn undo_merge_stopped_at_any_step_ends_whole_with_one_more_press() {
    let steps: [(Option<&str>, &[&str]); 3] = [
        (None, &["put_back_rename:1", "merge_undo_back:1"]),
        (
            Some("Both"),
            &[
                "merge_undo_noted:1",
                "put_back_rename:1",
                "merge_undo_back:1",
            ],
        ),
        (
            Some("Other"),
            &[
                "merge_undo_rename:1",
                "merge_undo_rename_done:1",
                "merge_undo_noted:1",
                "merge_undo_followed:1",
                "after_put_back_rename:2",
                "merge_undo_back:1",
            ],
        ),
    ];
    for (name, points) in steps {
        for point in points {
            let what = format!("{name:?} {point}");
            let mut m = merged(planted(), name, &[]);
            m.undo_cut(point);
            m.again();
            assert_eq!(m.offered(), true, "{what}: History still offers Undo merge");
            let r = m.undo();
            assert_eq!(r.code, 200, "{what}: {}", said(&r));
            assert_eq!(m.offered(), false, "{what}");
            m.all_back(&what);
            assert!(m.place.root().join("Keep/x.txt").exists(), "{what}");
            assert!(m.result()["undone"].is_i64(), "{what}: {}", m.result());
            let told = (fix::history_texts(&m.config).iter())
                .filter(|t| t.contains("undid the merge of Other into Keep"))
                .count();
            assert_eq!(told, 1, "{what}");
            settled(&m.config);
            let tree = m.server().get("/api/tree/0", &m.owner).json();
            let names: Vec<&str> = (tree["children"].as_array().unwrap().iter())
                .map(|c| c["name"].as_str().unwrap())
                .collect();
            assert_eq!(names, ["Keep", "Other"], "{what}");
            let held: i64 = (m.conn())
                .query_row("SELECT count(*) FROM bin_items WHERE held<>''", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(held, 0, "{what}: things held");
        }
    }
}

/// The same end when the merged folder got another name since, so no name goes back: a stop just
/// before the record is ended by one more press. While the name can still go back, files that
/// were put back by hand are no undone merge.
#[test]
fn undo_merge_stopped_before_its_record_ends_when_there_was_no_name_to_give_back() {
    let mut m = merged(planted(), Some("Both"), &[]);
    let root = m.place.root();
    std::fs::rename(root.join("Both"), root.join("Work")).unwrap();
    m.undo_cut("merge_undo_back:1");
    m.again();
    let r = m.undo();
    assert_eq!(r.code, 200, "{}", said(&r));
    m.all_back(&said(&r));
    assert!(m.result()["undone"].is_i64(), "{}", m.result());
    assert_eq!(m.undo().code, 409, "once");

    let m = merged(planted(), Some("Both"), &[]);
    m.place.put("Keep/new.txt", b"new");
    assert_eq!(m.put_back().code, 200);
    let r = m.undo();
    assert_eq!(r.code, 409, "{}", said(&r));
    assert!(m.result().get("undone").is_none(), "{}", m.result());
}

/// MERGE-2b: the person gives the merged folder its old name back by hand. Undo merge and Put
/// back each bring the other folder back then.
#[test]
fn the_other_folder_comes_back_after_the_old_name_was_given_back_by_hand() {
    for undo in [true, false] {
        let m = merged(planted(), Some("Other"), &[]);
        m.rename("Other", "Keep");
        let r = if undo { m.undo() } else { m.put_back() };
        assert_eq!(r.code, 200, "{}", said(&r));
        m.all_back(&said(&r));
        assert!(m.place.root().join("Keep/f0.bin").exists());
    }
}

/// MERGE-3: the merged folder got one more name since, in TidyDrive or in Windows. Undo merge and
/// Put back each bring the other folder back; the merged folder keeps its newest name.
#[test]
fn the_other_folder_comes_back_after_the_merged_folder_got_another_name() {
    for (undo, windows) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut m = merged(planted(), Some("Both"), &[]);
        let root = m.place.root();
        if windows {
            std::fs::rename(root.join("Both"), root.join("Work")).unwrap();
        } else {
            m.rename("Both", "Work");
        }
        let r = if undo { m.undo() } else { m.put_back() };
        assert_eq!(r.code, 200, "windows {windows}: {}", said(&r));
        if undo {
            assert!(
                said(&r).contains("keeps the name it has now"),
                "{}",
                said(&r)
            );
        }
        m.all_back(&said(&r));
        assert!(root.join("Work/x.txt").exists() && root.join("Work/f0.bin").exists());
        assert!(!root.join("Keep").exists() && !root.join("Both").exists());
        // Nothing of it goes for good later.
        m.server = None;
        let now = live(&m.place);
        assert_eq!(days_pass(&m.config, 32).0, 0);
        assert_eq!(live(&m.place), now);
    }
}

/// MERGE-4: a new folder that has the merged name now is not the merge's, and keeps its name.
#[test]
fn undo_leaves_a_new_folder_of_the_merged_name_alone() {
    let m = merged(planted(), Some("Both"), &[]);
    let root = m.place.root();
    std::fs::rename(root.join("Both"), root.join("Work")).unwrap();
    m.place.put("Both/tax.pdf", b"new");
    let r = m.undo();
    assert_eq!(r.code, 200, "{}", said(&r));
    assert!(root.join("Both/tax.pdf").exists(), "{:?}", live(&m.place));
    assert!(root.join("Work/x.txt").exists() && !root.join("Keep").exists());
    m.all_back(&said(&r));
}

/// Both names are taken, so nothing can be renamed or put back rightly: the words name the way.
#[test]
fn undo_names_the_way_when_the_old_name_is_taken_and_the_merged_folder_has_the_other_name() {
    let m = merged(planted(), Some("Other"), &[]);
    m.place.put("Keep/new.txt", b"new");
    let (u, b) = (m.undo(), m.put_back());
    assert_eq!((u.code, b.code), (409, 409), "{} {}", said(&u), said(&b));
    assert!(
        said(&u).contains("Give one of the two folders"),
        "{}",
        said(&u)
    );
    std::fs::rename(m.place.root().join("Keep"), m.place.root().join("Work")).unwrap();
    let r = m.undo();
    assert_eq!(r.code, 200, "{}", said(&r));
    m.all_back(&said(&r));
}

/// The device number of the Archive can be another one after a restart. A rename of a merge, or
/// of its Undo, that was made just before the stop is known all the same.
#[test]
fn a_rename_made_before_a_stop_is_known_when_the_device_number_changed() {
    let other_device = |m: &Merged, at: &str| {
        let n = (m.conn())
            .execute(
                &format!(
                    "UPDATE copy_jobs SET result=json_set(result,'$.{at}.dev',1) WHERE json_extract(result,'$.{at}.ino') IS NOT NULL"
                ),
                [],
            )
            .unwrap();
        assert_eq!(n, 1, "{at}");
    };
    let mut m = merged(planted(), Some("Both"), &[]);
    other_device(&m, "renaming");
    m.undo_cut("merge_undo_rename_done:1");
    other_device(&m, "renamingBack");
    m.again();
    assert!(m.result().get("renamed").is_none(), "{}", m.result());
    // The records followed at the start: things with a kept copy in Both name Keep again.
    let left: i64 = (m.conn())
        .query_row(
            "SELECT count(*) FROM bin_items WHERE CAST(keeper AS TEXT) LIKE 'Both/%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
    let r = m.undo();
    assert_eq!(r.code, 200, "{}", said(&r));
    m.all_back(&said(&r));
}

/// The folders of the People list, by the engine, after `ask` was done to a merge of the owner's
/// Work and of Asha's own folder.
struct Own {
    place: Place,
    config: Config,
    conn: rusqlite::Connection,
    engine: tidydrive::safe::Engine,
}

impl Own {
    fn new() -> Own {
        let place = Place::new();
        place.put("Work/bank.pdf", &noise(1, 1500));
        place.put("Asha/a.jpg", &noise(2, 1500));
        let config = place.config(&fix::safety_extra(""));
        let conn = place.scan(&config);
        let (engine, clock) = fix::engine(&config);
        clock.set(chrono::Utc::now().timestamp());
        Own {
            place,
            config,
            conn,
            engine,
        }
    }
    fn dir(&self, path: &str) -> i64 {
        let root = tidydrive::scan::root_id(&self.conn, &self.config).unwrap();
        (tidydrive::db::dir_at(&self.conn, root, path.as_bytes()).unwrap()).unwrap()
    }
    fn person(&self, folder: &str) {
        (self.conn)
            .execute(
                "INSERT INTO people(name,password,folders,created,role) VALUES('Asha','x',?1,0,'family')",
                [json!([folder]).to_string()],
            )
            .unwrap();
    }
    fn folders(&self) -> String {
        (self.conn)
            .query_row("SELECT folders FROM people", [], |r| r.get(0))
            .unwrap()
    }
    fn plan(&self, name: Option<&str>) -> anyhow::Result<(i64, tidydrive::safe::copy::CopyPlan)> {
        let (keep, other) = (self.dir("Work"), self.dir("Asha"));
        (self.engine).plan_merge(&self.conn, &Who::Owner, keep, other, name, 30)
    }
    fn run(&self) {
        let gate = self.place.gate(&self.config);
        self.engine.run_copy_queue(&self.conn, &gate).unwrap();
    }
}

/// MERGE-1: the merged folder cannot take a name that a person's folders, the shared folders or
/// a mark use: the owner's folder would be theirs then, after an Undo merge too.
#[test]
fn a_merged_folder_never_takes_a_name_that_is_a_persons_folder() {
    let w = Own::new();
    assert!(w.plan(None).unwrap().1.names.contains(&"Asha".to_string()));
    w.person("Asha");
    let e = w.plan(Some("Asha")).unwrap_err().to_string();
    assert!(e.contains("used by the folders of Asha"), "{e}");
    let (_, plan) = w.plan(None).unwrap();
    assert!(!plan.names.contains(&"Asha".to_string()), "not offered");
    // The shared folders, and a mark on something in it.
    w.conn.execute("DELETE FROM people", []).unwrap();
    tidydrive::db::set_setting(&w.conn, "shared_folders", "[\"Asha/Trip 2019\"]").unwrap();
    let e = w.plan(Some("Asha")).unwrap_err().to_string();
    assert!(e.contains("used by the shared folders"), "{e}");
    tidydrive::db::set_setting(&w.conn, "shared_folders", "[]").unwrap();
    (w.conn)
        .execute(
            "INSERT INTO leave_marks(mark_key,path,label,set_by,created)
             VALUES('k',CAST('Asha/Trip 2019' AS BLOB),'Leave','Sam',0)",
            [],
        )
        .unwrap();
    let e = w.plan(Some("Asha")).unwrap_err().to_string();
    assert!(e.contains("used by a Leave alone mark"), "{e}");
}

/// MERGE-1: given to a person after the press, so the rename is not made and the merge stands.
#[test]
fn a_merge_keeps_the_old_name_when_the_new_one_became_a_persons_folder_since() {
    let w = Own::new();
    let (job, plan) = w.plan(Some("Asha")).unwrap();
    (w.engine)
        .start_copy(&w.conn, &Who::Owner, job, &plan.button)
        .unwrap();
    w.person("Asha");
    w.run();
    assert!(w.place.root().join("Work/a.jpg").exists());
    assert_eq!(w.folders(), "[\"Asha\"]");
    let said: String = (w.conn)
        .query_row("SELECT message FROM copy_jobs", [], |r| r.get(0))
        .unwrap();
    assert!(said.contains("could not be renamed to Asha"), "{said}");
}

/// MERGE-1: a merge the program before this one made so: its Undo cannot know whose folder the
/// entry was, and says where to look. One made now says nothing.
#[test]
fn undo_of_an_older_merge_says_to_look_at_people() {
    for older in [true, false] {
        let w = Own::new();
        let (job, plan) = w.plan(Some("Asha")).unwrap();
        (w.engine)
            .start_copy(&w.conn, &Who::Owner, job, &plan.button)
            .unwrap();
        w.run();
        w.person("Asha");
        if older {
            (w.conn)
                .execute(
                    "UPDATE copy_jobs SET result=json_remove(result,'$.nameWasFree')",
                    [],
                )
                .unwrap();
        }
        let text = w.engine.undo_merge(&w.conn, &Who::Owner, job).unwrap();
        let asked = text.contains("Look at People: the folders of Asha name Work now.");
        assert_eq!(asked, older, "{text}");
    }
}

/// MERGE-5: the Safe Bin move of a merge ends part-way (a disk error). The words say what went,
/// and Undo merge brings it back; so it does for one an earlier program ended without the batch
/// in its record. When nothing went yet, the words are those of before.
#[test]
fn a_merge_cut_in_its_safe_bin_move_says_what_went_and_can_be_undone() {
    for older in [false, true] {
        let env = [("TIDYDRIVE_FAILSTEP", "rename_not:2".to_string())];
        let m = merged(planted(), None, &env);
        let text = m.job["message"].as_str().unwrap();
        assert_eq!(m.job["state"], "failed", "{text}");
        assert!(live(&m.place).len() < m.before.len() + 3, "something went");
        assert!(!text.contains("Nothing was removed"), "{text}");
        assert!(text.contains("1 file of Other went"), "{text}");
        if older {
            (m.conn())
                .execute(
                    "UPDATE copy_jobs SET result=json_remove(result,'$.batch','$.moved','$.stayed','$.binCut')",
                    [],
                )
                .unwrap();
        }
        let r = m.undo();
        assert_eq!(r.code, 200, "{}", said(&r));
        m.all_back(&said(&r));
    }
    let env = [("TIDYDRIVE_FAILSTEP", "rename_not:1".to_string())];
    let m = merged(planted(), None, &env);
    let text = m.job["message"].as_str().unwrap();
    assert!(text.contains("Nothing was removed."), "{text}");
    assert_eq!(m.undo().code, 409);
    m.all_back(text);
}

/// S-3 of the review of P6: the disk is full just after a rename into the Safe Bin, so the
/// manifest cannot say that the thing went. The words of the merge still do, at the first thing
/// too, and Undo merge brings it back without a restart.
#[test]
fn a_merge_whose_safe_bin_books_could_not_be_written_says_what_went() {
    for (nth, files) in [(1, "1 file"), (2, "2 files")] {
        for older in [false, true] {
            let env = [("TIDYDRIVE_FAILSTEP", format!("moved_line:{nth}"))];
            let m = merged(planted(), None, &env);
            let text = m.job["message"].as_str().unwrap();
            assert_eq!(m.job["state"], "failed", "{text}");
            assert!(text.contains("could not be written"), "{text}");
            assert!(!text.contains("Nothing was removed"), "{text}");
            assert!(text.contains(&format!("{files} of Other went")), "{text}");
            if older {
                (m.conn())
                    .execute(
                        "UPDATE copy_jobs SET result=json_remove(result,'$.batch','$.moved','$.stayed','$.binCut')",
                        [],
                    )
                    .unwrap();
            }
            let r = m.undo();
            assert_eq!(r.code, 200, "{}", said(&r));
            m.all_back(&said(&r));
            assert!(m.result()["undone"].is_i64(), "{}", m.result());
        }
    }
}

/// MERGE-7: a family member whose folders are others now cannot rename the merged folder by an
/// Undo of their old merge. The owner's Undo still does all of it; a person who still has the
/// folders undoes it as before.
#[test]
fn undo_by_a_person_who_lost_the_folder_changes_nothing_and_the_owners_still_works() {
    for (name, lost) in [(Some("Both"), true), (None, true), (Some("Both"), false)] {
        let place = Place::new();
        place.put("Kids/K/k.jpg", &noise(1, 1500));
        place.put("Kids/A/a.jpg", &noise(2, 1500));
        let config = place.config(&fix::safety_extra(""));
        let conn = place.scan(&config);
        let root = tidydrive::scan::root_id(&conn, &config).unwrap();
        let (engine, clock) = fix::engine(&config);
        clock.set(chrono::Utc::now().timestamp());
        conn.execute(
            "INSERT INTO people(name,password,folders,created,role) VALUES('Asha','x','[\"Kids\"]',0,'family')",
            [],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        let asha = |folder: &str| Who::Family {
            id,
            name: "Asha".into(),
            folders: vec![folder.as_bytes().to_vec()],
        };
        let dir = |p: &str| (tidydrive::db::dir_at(&conn, root, p.as_bytes()).unwrap()).unwrap();
        let (keep, other) = (dir("Kids/K"), dir("Kids/A"));
        let (job, plan) = engine
            .plan_merge(&conn, &asha("Kids"), keep, other, name, 30)
            .unwrap();
        engine
            .start_copy(&conn, &asha("Kids"), job, &plan.button)
            .unwrap();
        engine.run_copy_queue(&conn, &place.gate(&config)).unwrap();
        let there = live(&place);
        let what = format!("{name:?} {lost}");
        if lost {
            conn.execute("UPDATE people SET folders='[\"Spare\"]' WHERE id=?1", [id])
                .unwrap();
            let e = engine.undo_merge(&conn, &asha("Spare"), job).unwrap_err();
            assert!(
                e.to_string().contains("only Sam can undo it"),
                "{what}: {e}"
            );
            assert_eq!(live(&place), there, "{what}: nothing changed");
            engine.undo_merge(&conn, &Who::Owner, job).unwrap();
        } else {
            engine.undo_merge(&conn, &asha("Kids"), job).unwrap();
        }
        assert_eq!(
            live(&place),
            ["Kids/A/a.jpg", "Kids/K/a.jpg", "Kids/K/k.jpg"],
            "{what}"
        );
    }
}

/// N-5 of the review of P6: when a person's folders do hold the merge and only a setting is in the
/// way of the old name, their Undo says that reason, in the words of a plain rename.
#[test]
fn undo_by_a_person_says_the_setting_that_is_in_the_way() {
    let place = Place::new();
    place.put("Kids/K/k.jpg", &noise(1, 1500));
    place.put("Kids/A/a.jpg", &noise(2, 1500));
    let config = place.config(&fix::safety_extra(""));
    let conn = place.scan(&config);
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let (engine, clock) = fix::engine(&config);
    clock.set(chrono::Utc::now().timestamp());
    let person =
        "INSERT INTO people(name,password,folders,created,role) VALUES(?1,'x',?2,0,'family')";
    conn.execute(person, ["Asha", "[\"Kids\"]"]).unwrap();
    let asha = Who::Family {
        id: conn.last_insert_rowid(),
        name: "Asha".into(),
        folders: vec![b"Kids".to_vec()],
    };
    let dir = |p: &str| (tidydrive::db::dir_at(&conn, root, p.as_bytes()).unwrap()).unwrap();
    let (job, plan) = engine
        .plan_merge(&conn, &asha, dir("Kids/K"), dir("Kids/A"), Some("Both"), 30)
        .unwrap();
    engine.start_copy(&conn, &asha, job, &plan.button).unwrap();
    engine.run_copy_queue(&conn, &place.gate(&config)).unwrap();
    conn.execute(person, ["Ravi", "[\"Kids/Both\"]"]).unwrap();
    let there = live(&place);
    let e = engine
        .undo_merge(&conn, &asha, job)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("TidyDrive's settings name this folder")
            && e.contains("Only Sam can undo this merge"),
        "{e}"
    );
    assert!(!e.contains("not all in folders you may change"), "{e}");
    assert!(!e.contains("Ravi"), "{e}");
    assert_eq!(live(&place), there, "nothing changed");
    engine.undo_merge(&conn, &Who::Owner, job).unwrap();
    assert_eq!(
        live(&place),
        ["Kids/A/a.jpg", "Kids/K/a.jpg", "Kids/K/k.jpg"]
    );
}

/// MERGE-10: Undo pressed after the time in the Safe Bin. What went for good is said, and the
/// copies are not called copies then; when nothing is left it is refused before the name goes
/// back, and History offers no button for it.
#[test]
fn a_late_undo_says_what_was_removed_for_good() {
    for held in [true, false] {
        let mut m = merged(planted(), Some("Both"), &[]);
        assert_eq!(m.offered(), true);
        if held {
            m.place.put("Both/f0.bin", b"changed by a person");
        }
        m.server = None;
        let (purged, stay) = days_pass(&m.config, 32);
        assert_eq!((purged, stay), if held { (4, 1) } else { (5, 0) });
        let now = live(&m.place);
        m.again();
        assert_eq!(m.offered(), held);
        let r = m.undo();
        let text = said(&r);
        if held {
            assert_eq!(r.code, 200, "{text}");
            assert!(text.contains("Put back 1 file."), "{text}");
            assert!(text.contains("3 files of Other cannot come back"), "{text}");
            assert!(!text.contains("they are copies"), "{text}");
            assert!(m.place.root().join("Other/f0.bin").exists());
        } else {
            assert_eq!(r.code, 409, "{text}");
            assert!(
                text.contains("4 files of Other left the Safe Bin for good"),
                "{text}"
            );
            assert_eq!(live(&m.place), now, "nothing changed");
        }
    }
}

/// An older thing in the Safe Bin whose kept copy is in Other, a merge of Other into Keep under
/// the name Other, and what `after` does then. Days pass until its time is over. Gives its state
/// and why it is held; whenever it went, a file with the same content must stand in the Archive.
fn kept_in_other(undo: bool, after: impl Fn(&Place)) -> (String, String) {
    let mira = noise(50, 3000);
    let place = Place::new();
    place.put("Keep/x.txt", &noise(1, 1000));
    if undo {
        // Then the merge copies no Mira.jpg, and only Other has it at that name.
        place.put("Keep/Old/IMG_1.jpg", &mira);
    }
    place.put("Other/Trip/Mira.jpg", &mira);
    place.put("Other/f0.bin", &noise(2, 1000));
    place.put("Photos/Mira.jpg", &mira);
    let now = chrono::Utc::now().timestamp();
    let kept: &[u8] = b"Other/Trip/Mira.jpg";
    let old = fix::plant_binned(&place, &[b"Photos/Mira.jpg"], &[Some(kept)], 30, now - 10);
    let config = place.config(&fix::safety_extra(""));
    let conn = place.scan(&config);
    let (engine, clock) = fix::engine(&config);
    clock.set(now);
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let dir = |p: &str| (tidydrive::db::dir_at(&conn, root, p.as_bytes()).unwrap()).unwrap();
    let (id, plan) = engine
        .plan_merge(
            &conn,
            &Who::Owner,
            dir("Keep"),
            dir("Other"),
            Some("Other"),
            30,
        )
        .unwrap();
    engine
        .start_copy(&conn, &Who::Owner, id, &plan.button)
        .unwrap();
    engine.run_copy_queue(&conn, &place.gate(&config)).unwrap();
    if undo {
        engine.undo_merge(&conn, &Who::Owner, id).unwrap();
        assert!(place.root().join("Other/Trip/Mira.jpg").exists());
        assert!(!place.root().join("Keep/Trip/Mira.jpg").exists());
        let kept = engine.kept_one(&conn, &Who::Owner, &old.batch, 0).unwrap();
        assert_eq!(kept.path.as_deref(), Some("Other/Trip/Mira.jpg"));
        assert_eq!(engine.safety_line().unwrap().keepers_missing, 0);
    }
    after(&place);
    for d in 0..33 {
        clock.set(now + d * DAY);
        engine.purge_due().unwrap();
    }
    let (state, held): (String, Option<String>) = conn
        .query_row(
            "SELECT state,held FROM bin_items WHERE batch=?1",
            [&old.batch],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let want = blake3::hash(&mira).to_hex().to_string();
    let stands = (fix::tree(&place).iter())
        .any(|(p, e)| !p.starts_with(b"Keep/Old") && e.content.as_deref() == Some(&want));
    assert!(
        state != "purged" || stands,
        "it went and no kept copy is there"
    );
    (state, held.unwrap_or_default())
}

/// S-2 of the review of P6: after Undo merge the kept copy of an older thing is at its old place
/// again, and is found and read there.
#[test]
fn a_kept_copy_in_the_other_folder_is_found_after_undo() {
    let (state, held) = kept_in_other(true, |_| {});
    assert_eq!(state, "purged", "{held}");
    // Something else at the place where the renames alone lead does not hide it.
    let (state, held) = kept_in_other(true, |p| p.put("Keep/Trip/Mira.jpg", b"another"));
    assert_eq!(state, "purged", "{held}");
}

/// The same thing stays, held, when no place that is looked at has its content.
#[test]
fn a_thing_whose_kept_copy_went_after_undo_is_held() {
    let kept = "Other/Trip/Mira.jpg";
    let (state, held) = kept_in_other(true, |p| p.put(kept, b"changed"));
    assert_eq!(state, "in_bin");
    assert!(held.contains("Other/Trip/Mira.jpg, has changed"), "{held}");
    let gone = |p: &Place| std::fs::remove_file(p.root().join(kept)).unwrap();
    let (state, held) = kept_in_other(true, gone);
    assert_eq!(state, "in_bin");
    assert!(held.contains("is gone"), "{held}");
    let (state, held) = kept_in_other(true, |p| {
        gone(p);
        p.put("Keep/Trip/Mira.jpg", b"another");
    });
    assert_eq!(state, "in_bin");
    assert!(held.contains("has changed"), "{held}");
    // A folder or a link at the place is no kept copy.
    let (state, held) = kept_in_other(true, |p| {
        gone(p);
        std::os::unix::fs::symlink(p.root().join("Keep/Old/IMG_1.jpg"), p.root().join(kept))
            .unwrap();
    });
    assert_eq!(state, "in_bin");
    assert!(held.contains("its kept copy"), "{held}");
}

/// Without an Undo the copy is truly in the merged folder that has the name, and goes with it
/// when that gets one more name.
#[test]
fn a_kept_copy_in_the_merged_folder_goes_with_it() {
    let (state, held) = kept_in_other(false, |_| {});
    assert_eq!(state, "purged", "{held}");
    let holiday = |p: &Place| {
        let root = p.root();
        std::fs::rename(root.join("Other"), root.join("Holiday")).unwrap();
        let line = json!({"at": chrono::Utc::now().timestamp(),
            "from": hex::encode("Other"), "to": hex::encode("Holiday")});
        let file = root.join(".tidydrive-safebin/renames.jsonl");
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("{text}{line}\n")).unwrap();
    };
    let (state, held) = kept_in_other(false, holiday);
    assert_eq!(state, "purged", "{held}");
}

/// The same for what an earlier merge left that holds nothing: its folder goes for good only
/// while its empty file has its empty twin, in the folder that stayed then.
#[test]
fn the_empty_twins_of_an_earlier_merge_are_found_after_undo() {
    for twin_there in [true, false] {
        let place = Place::new();
        place.put("Keep/x.txt", &noise(1, 1000));
        place.put("Other/f0.bin", &noise(2, 1000));
        place.put("Other/empty.txt", b"");
        place.put("Old/f1.bin", &noise(3, 1000));
        place.put("Old/empty.txt", b"");
        let now = chrono::Utc::now().timestamp();
        let config = place.config(&fix::safety_extra(""));
        let conn = place.scan(&config);
        let (engine, clock) = fix::engine(&config);
        clock.set(now);
        let root = tidydrive::scan::root_id(&conn, &config).unwrap();
        let merge = |keep: &str, other: &str, name: Option<&str>| -> i64 {
            let dir =
                |p: &str| (tidydrive::db::dir_at(&conn, root, p.as_bytes()).unwrap()).unwrap();
            let (keep, other) = (dir(keep), dir(other));
            let (id, plan) = engine
                .plan_merge(&conn, &Who::Owner, keep, other, name, 30)
                .unwrap();
            engine
                .start_copy(&conn, &Who::Owner, id, &plan.button)
                .unwrap();
            engine.run_copy_queue(&conn, &place.gate(&config)).unwrap();
            id
        };
        merge("Other", "Old", None);
        let second = merge("Keep", "Other", Some("Other"));
        engine.undo_merge(&conn, &Who::Owner, second).unwrap();
        // The copy of it that the second merge made goes; the twin in Other is what counts.
        std::fs::remove_file(place.root().join("Keep/empty.txt")).unwrap();
        if !twin_there {
            std::fs::remove_file(place.root().join("Other/empty.txt")).unwrap();
        }
        for d in 0..33 {
            clock.set(now + d * DAY);
            engine.purge_due().unwrap();
        }
        let (state, held): (String, Option<String>) = conn
            .query_row(
                "SELECT state,held FROM bin_items WHERE path=CAST('Old' AS BLOB)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        if twin_there {
            assert_eq!(state, "purged", "{held:?}");
        } else {
            assert_eq!(state, "in_bin");
            assert!(held.unwrap().contains("has no empty twin"));
        }
    }
}
