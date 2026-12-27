//! Item 9 of the small fixes: ticks on part of a folder of a drive (a ticked folder with
//! something unticked inside, ticks in several folders) for delete, move and copy, as in the
//! Archive: whole things around what was unticked, found on the drive one name at a time, the
//! layout kept for a copy and a move, never through a link. The drive is a plain folder the test
//! build calls a mount of its own; made-up names only (file 13).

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
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const KEY: &str = "7e57d71e_fde44e5888ba";

struct Bench {
    place: Place,
    drive: PathBuf,
    helper: FakeDrives,
    server: Server,
    owner: String,
    path: PathBuf,
    port: u16,
    env: Vec<(&'static str, String)>,
}

fn up(port: u16) {
    let end = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn bench_as(fstype: &str, first: &[(&'static str, String)], fill: impl Fn(&Path)) -> Bench {
    bench_root(fstype, "", first, fill)
}

/// A bench whose config has more lines in its `[root]` table (hidden folders, for one).
fn bench_root(
    fstype: &str,
    root_lines: &str,
    first: &[(&'static str, String)],
    fill: impl Fn(&Path),
) -> Bench {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 1000));
    for i in 0..8 {
        place.put(&format!("Trip/{i}.jpg"), &noise(10 + i, 3000));
    }
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(drive.join("Cam")).unwrap();
    fill(&drive);
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-rw", fstype)]);
    let port = free_port();
    let (path, _config) = config_file(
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
    if !root_lines.is_empty() {
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("[root]\n", &format!("[root]\n{root_lines}\n"));
        std::fs::write(&path, text).unwrap();
    }
    let mut env = vec![("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())];
    env.extend(first.iter().cloned());
    let server = launch(&path, port, &env);
    up(port);
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        drive,
        helper,
        server,
        owner,
        path,
        port,
        env,
    }
}

fn bench(first: &[(&'static str, String)], fill: impl Fn(&Path)) -> Bench {
    bench_as("exfat", first, fill)
}

fn on_drive(rel: &str) -> Value {
    json!({"place": format!("drive:{KEY}"), "rel": hex_of(rel.as_bytes())})
}

fn in_archive(rel: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(rel.as_bytes())})
}

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

impl Bench {
    fn plan(&self, req: Value) -> Reply {
        self.server
            .post("/api/files/plan", &self.owner, &req.to_string())
    }

    /// Plan and press; the job's id.
    fn start(&self, req: Value) -> i64 {
        let plan = self.plan(req);
        assert_eq!(plan.code, 200, "{}", text(&plan));
        let plan = plan.json();
        assert!(plan["problem"].as_str().unwrap_or("").is_empty(), "{plan}");
        let r = self.server.post(
            "/api/files/run",
            &self.owner,
            &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", text(&r));
        r.json()["job"].as_i64().expect("a copy is a job")
    }

    fn job(&self, id: i64) -> Value {
        self.server
            .get(&format!("/api/files/jobs/{id}"), &self.owner)
            .json()
    }

    fn wait_job(&self, id: i64, done: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..800 {
            let j = self.job(id);
            if done(&j) {
                return j;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the job did not get there: {}", self.job(id));
    }

    fn wait_end(&self, id: i64) -> Value {
        self.wait_job(id, |j| {
            matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
        })
    }

    fn history(&self) -> Vec<Value> {
        self.server.get("/api/history", &self.owner).json()["lines"]
            .as_array()
            .unwrap()
            .clone()
    }

    /// The program has stopped at its failpoint. A test that takes the drive away at the restart
    /// waits for this first: on a slow machine the job would else find its drive gone and wait.
    fn crashed(&mut self) {
        let end = Instant::now() + Duration::from_secs(60);
        while self.server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the failpoint was not reached");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn restart_after_crash(&mut self) {
        self.crashed();
        let _ = self.server.child.wait();
        self.server = launch(&self.path, self.port, &self.env);
        up(self.port);
        self.owner = self.server.login();
    }

    /// The drive opens for changes when the helper is asked to, not before: else the worker's
    /// look could let a waiting job go on before the press, which is then rightly refused.
    fn allow_changes(&self) -> Reply {
        self.helper
            .opens
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.server.post(
            "/api/drives/allow-changes",
            &self.owner,
            &json!({"part": "sdb1"}).to_string(),
        )
    }
}

fn pick(base: Value, on: &[&str], off: &[&str]) -> Value {
    let list = |l: &[&str]| l.iter().map(|p| on_drive(p)).collect::<Vec<_>>();
    json!({"base": base, "include": list(on), "exclude": list(off)})
}

impl Bench {
    fn delete_plan(&self, pick: Value) -> Reply {
        self.server.post(
            "/api/cleanup/plan",
            &self.owner,
            &json!({"ask": {"kind": "things", "pick": pick}, "days": 30}).to_string(),
        )
    }

    fn press_delete(&self, plan: &Reply) -> Value {
        assert_eq!(plan.code, 200, "{}", text(plan));
        let plan = plan.json();
        let mut run = json!({"plan": plan["id"], "confirm": plan["button"]});
        if plan["typed"] == true {
            run["typed"] = json!("MOVE");
        }
        let r = self
            .server
            .post("/api/cleanup/run", &self.owner, &run.to_string());
        assert_eq!(r.code, 200, "{}", text(&r));
        self.wait_end(r.json()["job"].as_i64().expect("a job"))
    }

    fn line(&self, kind: &str) -> Value {
        let lines = self.history();
        lines
            .iter()
            .find(|l| l["kind"] == kind)
            .unwrap_or_else(|| panic!("no {kind} line: {lines:?}"))
            .clone()
    }

    /// Undo of a History line; waits for its job when it has one.
    fn undo(&self, line: &Value) -> Reply {
        let r = self.server.post(
            "/api/files/undo",
            &self.owner,
            &json!({"seq": line["seq"]}).to_string(),
        );
        if r.code == 200
            && let Some(id) = r.json()["job"].as_i64()
        {
            let job = self.wait_end(id);
            assert_eq!(job["state"], "done", "{job}");
        }
        r
    }

    fn there(&self, rel: &str) -> bool {
        self.drive.join(rel).symlink_metadata().is_ok()
    }

    /// The names in a folder of the drive, sorted.
    fn names(&self, rel: &str) -> Vec<String> {
        let mut n: Vec<String> = std::fs::read_dir(self.drive.join(rel))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !rel.is_empty() || !n.starts_with(".tidydrive"))
            .collect();
        n.sort();
        n
    }

    fn stop(&self, id: i64) {
        let r = self.server.post(
            "/api/files/jobs/stop",
            &self.owner,
            &json!({"id": id}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", text(&r));
    }

    fn moves(&self) -> usize {
        self.history()
            .iter()
            .filter(|l| l["kind"] == "moved_to")
            .count()
    }
}

/// Cam/Work with a file, a folder and a folder inside it.
fn work(d: &Path) {
    put_on(d, "Cam/Work/a.txt", b"aaaa");
    put_on(d, "Cam/Work/b.txt", b"bb");
    put_on(d, "Cam/Work/Sub/c.txt", b"cccccc");
    put_on(d, "Cam/Work/Sub/d.txt", b"d");
    put_on(d, "Cam/Work/Sub/Deep/e.txt", b"eeeee");
    put_on(d, "Cam/Photos/p.jpg", b"ppp");
    std::fs::create_dir_all(d.join("Kids")).unwrap();
}

/// Delete: what is around an unticked file goes to the drive's Safe Bin, and the unticked file
/// stays with its folders; a thing ticked again inside an unticked folder goes too.
#[test]
fn a_partly_ticked_folder_is_deleted_around_what_was_unticked() {
    let b = bench(&[], work);
    let plan = b.delete_plan(pick(
        on_drive("Cam"),
        &["Cam/Work", "Cam/Work/Sub/Deep"],
        &["Cam/Work/Sub", "Cam/Work/b.txt"],
    ));
    let job = b.press_delete(&plan);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(b.names("Cam/Work"), ["Sub", "b.txt"]);
    assert_eq!(b.names("Cam/Work/Sub"), ["c.txt", "d.txt"]);
    assert_eq!(plan.json()["files"], 2, "{}", text(&plan));
    // Ticks in two folders are one delete.
    let plan = b.delete_plan(pick(
        on_drive("Cam"),
        &["Cam/Work/Sub/c.txt", "Cam/Photos/p.jpg"],
        &[],
    ));
    assert_eq!(b.press_delete(&plan)["state"], "done");
    assert_eq!(b.names("Cam/Work/Sub"), ["d.txt"]);
    assert!(b.names("Cam/Photos").is_empty());
}

/// Move inside the drive: the layout is kept, what was unticked stays, one History line, and its
/// Undo puts each thing back in its own folder and takes the folders it made away.
#[test]
fn a_partly_ticked_move_inside_a_drive_keeps_the_layout_and_is_undone() {
    let b = bench(&[], work);
    let before = files_below(&b.drive.join("Cam"));
    let id = b.start(json!({"action": "move", "to": on_drive("Kids"),
        "pick": pick(on_drive("Cam"), &["Cam/Work"], &["Cam/Work/Sub/c.txt"])}));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(b.names("Cam/Work"), ["Sub"]);
    assert_eq!(b.names("Cam/Work/Sub"), ["c.txt"]);
    assert_eq!(b.names("Kids"), ["Work"]);
    assert_eq!(b.names("Kids/Work"), ["Sub", "a.txt", "b.txt"]);
    assert_eq!(b.names("Kids/Work/Sub"), ["Deep", "d.txt"]);
    assert_eq!(
        std::fs::read(b.drive.join("Kids/Work/Sub/Deep/e.txt")).unwrap(),
        b"eeeee"
    );
    assert_eq!(b.moves(), 1);
    let line = b.line("moved_to");
    assert_eq!(line["detail"]["place"], format!("drive:{KEY}"), "{line}");
    assert_eq!(line["detail"]["items"].as_array().unwrap().len(), 4);
    assert!(line["text"].as_str().unwrap().contains("on Test Drive"));
    let r = b.undo(&line);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(files_below(&b.drive.join("Cam")), before);
    assert!(b.names("Kids").is_empty(), "{:?}", b.names("Kids"));
    assert_eq!(b.line("undone")["detail"]["whole"], true);
    // Nothing of the Archive followed a drive's path.
    assert!(b.place.root().join("Photos/a.jpg").exists());
}

/// Ticks in several folders, a folder of the layout and a name that are there already: things go
/// into that folder, the taken name arrives as (2), nothing is replaced, and the folder that was
/// there stays after the Undo.
#[test]
fn ticks_in_several_folders_move_into_folders_that_are_there() {
    let b = bench(&[], |d| {
        work(d);
        put_on(d, "Kids/Work/a.txt", b"old");
    });
    let id = b.start(json!({"action": "move", "to": on_drive("Kids"),
        "pick": pick(on_drive("Cam"), &["Cam/Work/a.txt", "Cam/Photos/p.jpg"], &[])}));
    assert_eq!(b.wait_end(id)["state"], "done");
    assert_eq!(b.names("Kids/Work"), ["a (2).txt", "a.txt"]);
    assert_eq!(b.names("Kids/Photos"), ["p.jpg"]);
    assert_eq!(
        std::fs::read(b.drive.join("Kids/Work/a.txt")).unwrap(),
        b"old"
    );
    let r = b.undo(&b.line("moved_to"));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(b.names("Kids"), ["Work"]);
    assert_eq!(b.names("Kids/Work"), ["a.txt"]);
    assert_eq!(
        std::fs::read(b.drive.join("Cam/Work/a.txt")).unwrap(),
        b"aaaa"
    );
    // Into the folder they are in already: refused, never numbered.
    let r = b.plan(json!({"action": "move", "to": on_drive("Cam"),
        "pick": pick(on_drive("Cam"), &["Cam/Work/a.txt", "Cam/Photos/p.jpg"], &[])}));
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(text(&r).contains("in that folder already"), "{}", text(&r));
}

/// An Undo whose old name is taken now moves nothing, and says which name.
#[test]
fn an_undo_on_a_drive_whose_old_name_is_taken_moves_nothing() {
    let b = bench(&[], work);
    let id = b.start(json!({"action": "move", "to": on_drive("Kids"),
        "pick": pick(on_drive("Cam"), &["Cam/Work/a.txt", "Cam/Photos/p.jpg"], &[])}));
    assert_eq!(b.wait_end(id)["state"], "done");
    put_on(&b.drive, "Cam/Work/A.TXT", b"new");
    let r = b.server.post(
        "/api/files/undo",
        &b.owner,
        &json!({"seq": b.line("moved_to")["seq"]}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = b.wait_end(r.json()["job"].as_i64().unwrap());
    assert_eq!(job["state"], "failed", "{job}");
    let said = job["message"].as_str().unwrap();
    assert!(said.contains("A.TXT"), "{said}");
    assert!(said.contains("nothing was changed"), "{said}");
    assert!(b.there("Kids/Photos/p.jpg") && b.there("Kids/Work/a.txt"));
}

/// More things than an instant move takes, on one drive: a job (was: "a later version").
#[test]
fn a_move_of_many_things_inside_a_drive_is_a_job() {
    let b = bench(&[], |d| {
        for i in 0..230 {
            put_on(d, &format!("Cam/Work/{i:03}.txt"), &[i as u8; 3]);
        }
        std::fs::create_dir_all(d.join("Kids")).unwrap();
    });
    let things: Vec<Value> = (0..230)
        .map(|i| on_drive(&format!("Cam/Work/{i:03}.txt")))
        .collect();
    let id = b.start(json!({"action": "move", "things": things, "to": on_drive("Kids")}));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert!(b.names("Cam/Work").is_empty());
    assert_eq!(b.names("Kids").len(), 230);
}

/// Move from the drive into the Archive: the layout is kept there, the originals go to the
/// drive's own Safe Bin, what was unticked stays, and the Undo puts them back.
#[test]
fn a_partly_ticked_move_from_a_drive_into_the_archive_keeps_the_layout() {
    let b = bench(&[], work);
    let id = b.start(json!({"action": "move", "to": in_archive("Trip"),
        "pick": pick(on_drive("Cam"), &["Cam/Work"], &["Cam/Work/Sub/c.txt"])}));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    let root = b.place.root();
    assert_eq!(
        std::fs::read(root.join("Trip/Work/a.txt")).unwrap(),
        b"aaaa"
    );
    assert_eq!(
        std::fs::read(root.join("Trip/Work/Sub/Deep/e.txt")).unwrap(),
        b"eeeee"
    );
    assert!(!root.join("Trip/Work/Sub/c.txt").exists());
    assert_eq!(b.names("Cam/Work/Sub"), ["c.txt"]);
    assert_eq!(b.names("Cam/Work"), ["Sub"]);
    let r = b.undo(&b.line("moved_across"));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(b.names("Cam/Work"), ["Sub", "a.txt", "b.txt"]);
    assert_eq!(b.names("Cam/Work/Sub"), ["Deep", "c.txt", "d.txt"]);
}

/// Copy inside the drive: the layout is kept, the unticked file is not copied, nothing leaves.
#[test]
fn a_partly_ticked_copy_inside_a_drive_keeps_the_layout() {
    let b = bench(&[], work);
    let before = files_below(&b.drive.join("Cam"));
    let id = b.start(json!({"action": "copy", "to": on_drive("Kids"),
        "pick": pick(on_drive("Cam"), &["Cam/Work"], &["Cam/Work/Sub/c.txt"])}));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(b.names("Kids/Work"), ["Sub", "a.txt", "b.txt"]);
    assert_eq!(b.names("Kids/Work/Sub"), ["Deep", "d.txt"]);
    assert_eq!(files_below(&b.drive.join("Cam")), before);
    let r = b.undo(&b.line("copied_to"));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(!b.there("Kids/Work/a.txt"));
    assert_eq!(files_below(&b.drive.join("Cam")), before);
}

/// A link beside what was unticked is never followed: the action is refused, nothing changes.
#[test]
fn a_link_inside_a_partly_ticked_folder_refuses_the_action() {
    let b = bench(&[], |d| {
        work(d);
        put_on(d, "Elsewhere/secret.txt", b"s");
        std::os::unix::fs::symlink("../../Elsewhere", d.join("Cam/Work/link")).unwrap();
    });
    let before = files_below(&b.drive.join("Cam/Photos"));
    let p = pick(on_drive("Cam"), &["Cam/Work"], &["Cam/Work/a.txt"]);
    for r in [
        b.delete_plan(p.clone()),
        b.plan(json!({"action": "move", "to": on_drive("Kids"), "pick": p})),
        b.plan(json!({"action": "copy", "to": on_drive("Kids"), "pick": p})),
    ] {
        assert_eq!(r.code, 409, "{}", text(&r));
        assert!(text(&r).to_lowercase().contains("link"), "{}", text(&r));
    }
    assert!(b.there("Elsewhere/secret.txt") && b.there("Cam/Work/b.txt"));
    assert_eq!(files_below(&b.drive.join("Cam/Photos")), before);
}

/// Things of the Archive and of the drive in one choice, and the drive's own top: refused.
#[test]
fn ticks_of_two_places_and_the_top_are_refused() {
    let b = bench(&[], work);
    let mut p = pick(on_drive(""), &["Cam/Work"], &["Cam/Work/a.txt"]);
    p["exclude"] = json!([in_archive("Photos/a.jpg")]);
    let r = b.delete_plan(p);
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(text(&r).contains("not both"), "{}", text(&r));
    let r = b.delete_plan(pick(on_drive(""), &[""], &["Cam/Work"]));
    assert_eq!(r.code, 409, "{}", text(&r));
    let r = b.delete_plan(pick(
        on_drive("Cam"),
        &["Cam/Photos"],
        &["Cam/Photos/p.jpg"],
    ));
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(text(&r).contains("nothing would go"), "{}", text(&r));
    assert!(b.there("Cam/Photos/p.jpg"));
}

/// The rules of a drive stay: one that is read-only takes no ticked change, in the words of a
/// whole choice, whatever is ticked. One that can take changes says how to allow them; one in a
/// format that never can does not send the person to a button that is not there.
#[test]
fn a_read_only_drive_takes_no_ticked_change() {
    let b = bench(&[], work);
    b.helper.set("state", json!("mounted-ro"));
    let p = pick(on_drive("Cam"), &["Cam/Work"], &["Cam/Work/a.txt"]);
    for (can, words) in [
        (
            true,
            "Allow changes on this drive first (More > Drives and shares).",
        ),
        (false, "This drive's format can only be read."),
    ] {
        b.helper.set("can_allow_changes", json!(can));
        for r in [
            b.delete_plan(p.clone()),
            b.plan(json!({"action": "move", "to": on_drive("Kids"), "pick": p})),
            b.plan(json!({"action": "copy", "to": on_drive("Kids"), "pick": p})),
        ] {
            assert_eq!(r.code, 409, "{}", text(&r));
            assert_eq!(r.json()["error"], words);
        }
    }
    assert_eq!(b.names("Cam/Work"), ["Sub", "a.txt", "b.txt"]);
}

/// Stop in the middle of a move inside a drive: what moved stays moved and is in the one History
/// line, whose Undo moves back exactly that.
#[test]
fn stop_in_a_move_inside_a_drive_keeps_what_moved() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_move:400".into())], work);
    let id = b.start(json!({"action": "move", "to": on_drive("Kids"),
        "pick": pick(on_drive("Cam"), &["Cam/Work"], &["Cam/Work/Sub/c.txt"])}));
    b.wait_job(id, |_| b.there("Kids/Work"));
    b.stop(id);
    let job = b.wait_end(id);
    assert_eq!(job["state"], "stopped", "{job}");
    let line = b.line("moved_to");
    let went = line["detail"]["items"].as_array().unwrap().len();
    assert!((1..4).contains(&went), "{line}");
    assert_eq!(line["detail"]["partly"], true, "{line}");
    let r = b.undo(&line);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(b.names("Cam/Work"), ["Sub", "a.txt", "b.txt"]);
    assert_eq!(b.names("Cam/Work/Sub"), ["Deep", "c.txt", "d.txt"]);
}

/// The program stops dead right after a rename, before it was written down: the next start takes
/// that thing as moved, ends the rest, and there is one History line of all of them.
#[test]
fn a_move_inside_a_drive_goes_on_after_a_restart() {
    let mut b = bench(
        &[("TIDYDRIVE_FAILPOINT", "drive_move_renamed:2".into())],
        work,
    );
    let plan = b
        .plan(json!({"action": "move", "to": on_drive("Kids"),
            "pick": pick(on_drive("Cam"), &["Cam/Work"], &["Cam/Work/Sub/c.txt"])}))
        .json();
    let r = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    let id = r.json()["job"].as_i64().unwrap();
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    b.restart_after_crash();
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(b.names("Kids/Work"), ["Sub", "a.txt", "b.txt"]);
    assert_eq!(b.names("Cam/Work"), ["Sub"]);
    assert_eq!(b.moves(), 1);
    let line = b.line("moved_to");
    assert_eq!(line["detail"]["items"].as_array().unwrap().len(), 4);
    let r = b.undo(&line);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(b.names("Cam/Work"), ["Sub", "a.txt", "b.txt"]);
    assert!(b.names("Kids").is_empty(), "{:?}", b.names("Kids"));
}

/// The drive goes away in the middle of a move inside it: the job waits as "The drive is gone",
/// and goes on when the drive is back and changes are allowed.
#[test]
fn a_drive_pulled_mid_move_waits_and_goes_on() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_move:1500".into())], work);
    let id = b.start(json!({"action": "move", "to": on_drive("Kids"),
        "pick": pick(on_drive("Cam"), &["Cam/Work"], &["Cam/Work/Sub/c.txt"])}));
    b.wait_job(id, |_| b.there("Kids/Work"));
    b.helper.set("state", json!("mounted-ro"));
    let job = b.wait_job(id, |j| j["state"] == "waiting");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("The drive is gone"),
        "{job}"
    );
    let r = b.allow_changes();
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(b.names("Cam/Work"), ["Sub"]);
    assert_eq!(b.names("Kids/Work/Sub"), ["Deep", "d.txt"]);
    assert_eq!(b.moves(), 1);
    assert_eq!(
        b.line("moved_to")["detail"]["items"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
}

/// Stop while such a job waits for its drive: what moved stays moved, and is said in History.
#[test]
fn stop_ends_a_move_that_waits_for_its_drive() {
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_move:1500".into())], work);
    let id = b.start(json!({"action": "move", "to": on_drive("Kids"),
        "pick": pick(on_drive("Cam"), &["Cam/Work"], &["Cam/Work/Sub/c.txt"])}));
    b.wait_job(id, |_| b.there("Kids/Work"));
    b.helper.set("state", json!("mounted-ro"));
    b.wait_job(id, |j| j["state"] == "waiting");
    b.stop(id);
    let job = b.wait_end(id);
    assert_eq!(job["state"], "stopped", "{job}");
    let line = b.line("moved_to");
    let went = line["detail"]["items"].as_array().unwrap().len();
    assert!((1..4).contains(&went), "{line}");
    assert_eq!(line["detail"]["partly"], true, "{line}");
    assert!(
        line["text"].as_str().unwrap().contains("stayed where"),
        "{line}"
    );
}

/// Renamed, the program stopped before that was written down, and something new has the old name
/// by then: the move is told as done, and the new thing is not touched. On exFAT a folder is
/// known only as a folder, so the new name is what tells.
#[test]
fn a_finished_move_is_told_as_done_when_its_old_name_is_taken_again() {
    for (fs, folders) in [("ext4", false), ("exfat", false), ("exfat", true)] {
        let mut b = bench_as(
            fs,
            &[("TIDYDRIVE_FAILPOINT", "drive_move_renamed:1".into())],
            work,
        );
        let things = if folders {
            ["Cam/Work/Sub", "Cam/Photos"]
        } else {
            ["Cam/Work/a.txt", "Cam/Photos/p.jpg"]
        };
        let plan = b
            .plan(json!({"action": "move", "to": on_drive("Kids"),
                "pick": pick(on_drive("Cam"), &things, &[])}))
            .json();
        let press = json!({"id": plan["id"], "confirm": plan["button"]}).to_string();
        let r = b.server.post("/api/files/run", &b.owner, &press);
        let id = r.json()["job"].as_i64().unwrap();
        b.crashed();
        let first = if b.there(things[0]) {
            things[1]
        } else {
            things[0]
        };
        let new = if folders {
            format!("{first}/new.txt")
        } else {
            first.to_string()
        };
        put_on(&b.drive, &new, b"another file");
        b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
        b.restart_after_crash();
        let job = b.wait_end(id);
        assert_eq!(job["state"], "done", "{fs}: {job}");
        let line = b.line("moved_to");
        assert_eq!(
            line["detail"]["items"].as_array().unwrap().len(),
            2,
            "{fs}: {line}"
        );
        assert!(!line["text"].as_str().unwrap().contains("stayed"), "{line}");
        assert_eq!(std::fs::read(b.drive.join(&new)).unwrap(), b"another file");
    }
}

/// Review 2: begun, the drive pulled, and the person copied the folder over by hand before it came
/// back. On exFAT both may be the folder: neither is touched, and it is not told as done.
#[test]
fn a_move_with_one_like_it_at_both_names_is_not_told_as_done() {
    let mut b = bench_as(
        "exfat",
        &[("TIDYDRIVE_FAILPOINT", "drive_move_renamed:1".into())],
        work,
    );
    let plan = b
        .plan(json!({"action": "move", "to": on_drive("Kids"),
            "pick": pick(on_drive("Cam"), &["Cam/Work/Sub", "Cam/Photos"], &[])}))
        .json();
    let press = json!({"id": plan["id"], "confirm": plan["button"]}).to_string();
    let r = b.server.post("/api/files/run", &b.owner, &press);
    let id = r.json()["job"].as_i64().unwrap();
    b.crashed();
    let (first, to) = if b.there("Cam/Work/Sub") {
        ("Cam/Photos", "Kids/Photos")
    } else {
        ("Cam/Work/Sub", "Kids/Sub")
    };
    let to = if b.there(to) {
        to.to_string()
    } else {
        to.replace("Kids/Sub", "Kids/Work/Sub")
    };
    // Both as after a mount: other inodes than the Plan saw.
    put_on(&b.drive, &format!("{first}/mine.txt"), b"mine");
    std::fs::create_dir(b.drive.join("hand")).unwrap();
    std::fs::remove_dir_all(b.drive.join(&to)).unwrap();
    std::fs::rename(b.drive.join("hand"), b.drive.join(&to)).unwrap();
    b.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    b.restart_after_crash();
    let job = b.wait_end(id);
    assert_eq!(job["state"], "done", "{job}");
    let line = b.line("moved_to");
    assert_eq!(
        line["detail"]["items"].as_array().unwrap().len(),
        1,
        "{line}"
    );
    assert!(
        line["text"]
            .as_str()
            .unwrap()
            .contains("one like it stands at its new place too"),
        "{line}"
    );
    assert!(b.there(&format!("{first}/mine.txt")) && b.there(&to));
}
