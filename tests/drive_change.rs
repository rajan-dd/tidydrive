//! T8 (brief 18 section 2): changes on a drive. The write probe once per mount (a), the drive's
//! identity before every change (b), its Safe Bin found by handle (c), the per-drive lock (g),
//! the READ ME (r), and the instant actions: new folder, new file, rename, rename many and a
//! move inside the drive. The drive here is a plain folder the test build is told is a mount
//! of its own (TIDYDRIVE_FAKE_MOUNT); the loop images of every format are in
//! scripts/test-drive-changes.sh. Made-up names only (file 13).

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
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const KEY: &str = "7e57d71e_fde44e5888ba";
const README: &str = "TidyDrive keeps deleted files of this drive here so they can be put back. Empty it from TidyDrive, not by hand.\r\n";

struct Bench {
    place: Place,
    drive: PathBuf,
    helper: FakeDrives,
    server: Server,
    owner: String,
    _config: tidydrive::config::Config,
}

fn bench_with(state: &str, fstype: &str, env: &[(&str, String)], fill: impl Fn(&Path)) -> Bench {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 1000));
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(&drive).unwrap();
    fill(&drive);
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, state, fstype)]);
    let mut env: Vec<(&str, String)> = env.to_vec();
    env.push(("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string()));
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        &format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            socket.display(),
            drives.display()
        ),
        &env,
    );
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        drive,
        helper,
        server,
        owner,
        _config: config,
    }
}

fn bench(fill: impl Fn(&Path)) -> Bench {
    bench_with("mounted-rw", "exfat", &[], fill)
}

fn on_drive(rel: &str) -> Value {
    json!({"place": format!("drive:{KEY}"), "rel": hex_of(rel.as_bytes())})
}

impl Bench {
    fn plan(&self, req: Value) -> Reply {
        self.server
            .post("/api/files/plan", &self.owner, &req.to_string())
    }

    /// Plan, then run, as the page does; the run's answer.
    fn act(&self, req: Value) -> Reply {
        let plan = self.plan(req);
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        let plan = plan.json();
        self.server.post(
            "/api/files/run",
            &self.owner,
            &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
        )
    }

    fn bin(&self) -> PathBuf {
        self.drive.join(".tidydrive-safebin")
    }

    fn names_in_bin(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.bin())
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    fn history(&self) -> Vec<Value> {
        self.server.get("/api/history", &self.owner).json()["lines"]
            .as_array()
            .unwrap()
            .clone()
    }
}

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

/// (a, r) Allow changes probes the new mount at once: the drive gets its Safe Bin with the
/// READ ME, the probe's own names are gone again, and the Drives page says "ok".
#[test]
fn allow_changes_probes_the_drive_and_makes_its_bin_with_the_note() {
    let b = bench_with("mounted-ro", "exfat", &[], |d| {
        put_on(d, "Cam/a.jpg", b"aaaa")
    });
    assert!(!b.bin().exists());
    assert_eq!(
        part_of(&b.server.get("/api/drives", &b.owner).json())["changes"],
        "unchecked"
    );
    b.helper.set("state", json!("mounted-rw"));
    let r = b.server.post(
        "/api/drives/allow-changes",
        &b.owner,
        &json!({"part": KEY}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(r.json()["text"], "Changes were allowed on Test Drive.");
    assert_eq!(b.names_in_bin(), vec!["READ ME.txt"]);
    assert_eq!(
        std::fs::read_to_string(b.bin().join("READ ME.txt")).unwrap(),
        README
    );
    assert_eq!(
        part_of(&b.server.get("/api/drives", &b.owner).json())["changes"],
        "ok"
    );
    let note = std::fs::read_to_string(b.place.dir.path().join("data/drive-probes.jsonl"))
        .unwrap_or_default();
    assert!(
        !note.contains(KEY),
        "the probe's names are let go of: {note}"
    );
    // The drive's files are as they were.
    assert_eq!(std::fs::read(b.drive.join("Cam/a.jpg")).unwrap(), b"aaaa");
}

/// (r) An existing READ ME.txt is never replaced; (c) a bin that is a link is refused and
/// nothing is written through it.
#[test]
fn a_bin_that_is_a_link_is_refused_and_a_readme_there_is_kept() {
    let b = bench(|d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
    });
    let elsewhere = b.place.dir.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, b.bin()).unwrap();
    let r = b.act(json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"Trip")}));
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(
        text(&r).contains("Safe Bin folder is not a plain folder"),
        "{}",
        text(&r)
    );
    assert!(!b.drive.join("Trip").exists());
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);

    let c = bench(|d| {
        put_on(d, ".tidydrive-safebin/READ ME.txt", b"my own words");
    });
    let r = c.act(json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"Trip")}));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(
        std::fs::read(c.bin().join("READ ME.txt")).unwrap(),
        b"my own words"
    );
}

/// (a) A probe that fails marks the drive "cannot be changed safely" for this mount: every
/// change is refused in words and nothing is made.
#[test]
fn a_failed_probe_refuses_every_change() {
    let b = bench_with(
        "mounted-rw",
        "vfat",
        &[("TIDYDRIVE_FAILSTEP", "drive_probe_exist:1".into())],
        |d| put_on(d, "Cam/a.jpg", b"aaaa"),
    );
    let r = b.act(json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"Trip")}));
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(
        text(&r).contains("cannot be changed safely"),
        "{}",
        text(&r)
    );
    assert!(!b.drive.join("Trip").exists());
    // The Plan says so too from now on, and the Drives page.
    let p = b.plan(json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"Trip")}));
    assert_eq!(p.code, 409, "{}", text(&p));
    assert_eq!(
        part_of(&b.server.get("/api/drives", &b.owner).json())["changes"],
        "unsafe"
    );
    assert_eq!(
        b.names_in_bin(),
        vec!["READ ME.txt"],
        "no probe name is left"
    );
}

/// The instant actions on a drive: new folder, new file, rename, rename many, move inside the
/// drive. Each writes a History line that names the drive's place; nothing of the Archive
/// changes.
#[test]
fn new_rename_and_move_inside_a_drive() {
    let b = bench(|d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/b.jpg", b"bbbb");
        put_on(d, "Cam/c.jpg", b"cccc");
    });
    let archive_before = tree(&b.place);
    let r = b.act(json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"Trip")}));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(b.drive.join("Trip").is_dir());
    let r =
        b.act(json!({"action": "new_file", "to": on_drive("Trip"), "name": hex_of(b"notes.txt")}));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(std::fs::read(b.drive.join("Trip/notes.txt")).unwrap(), b"");
    // A name Windows cannot hold is refused before anything is written (k).
    let r = b.plan(json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"a:b")}));
    assert_eq!(r.code, 409, "{}", text(&r));
    // Names in other capitals are one name on a Windows format (k): refused for a new name.
    let r = b.plan(json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"TRIP")}));
    assert_eq!(r.code, 409, "{}", text(&r));
    let r = b.act(
        json!({"action": "rename", "things": [on_drive("Cam/a.jpg")], "name": hex_of(b"a2.jpg")}),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(std::fs::read(b.drive.join("Cam/a2.jpg")).unwrap(), b"aaaa");
    let r = b.act(json!({
        "action": "rename_many",
        "things": [on_drive("Cam/b.jpg"), on_drive("Cam/c.jpg")],
        "names": [hex_of(b"b2.jpg"), hex_of(b"c2.jpg")],
    }));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(b.drive.join("Cam/b2.jpg").is_file() && b.drive.join("Cam/c2.jpg").is_file());
    let r = b
        .act(json!({"action": "move", "things": [on_drive("Cam/a2.jpg")], "to": on_drive("Trip")}));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(std::fs::read(b.drive.join("Trip/a2.jpg")).unwrap(), b"aaaa");
    // History names the drive's place on every line; Undo is not offered on a drive yet.
    let lines: Vec<Value> = b
        .history()
        .into_iter()
        .filter(|l| l["detail"]["action"].is_string())
        .collect();
    assert_eq!(lines.len(), 5, "{lines:?}");
    for l in &lines {
        assert_eq!(l["detail"]["place"], format!("drive:{KEY}"), "{l}");
    }
    // The Archive is as it was.
    tree_check(&b.place, &archive_before, &[]);
}

/// (b) A drive the helper no longer lists as the one of the Plan is never written to: another
/// stick in its place, or the same one gone read-only, refuses the run in words.
#[test]
fn a_plan_runs_only_on_the_drive_it_was_made_for() {
    let b = bench(|d| put_on(d, "Cam/a.jpg", b"aaaa"));
    let req = json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"Trip")});
    let plan = b.plan(req.clone()).json();
    // Another stick with the same label in the same folder: another UUID.
    b.helper.set("uuid", json!("0BADF00D"));
    let r = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(!b.drive.join("Trip").exists());
    b.helper.set("uuid", json!("7E57D71E"));
    let plan = b.plan(req.clone()).json();
    b.helper.drives.lock().unwrap()[0]["parts"][0]["can_allow_changes"] = json!(true);
    b.helper.set("state", json!("mounted-ro"));
    let r = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(text(&r).contains("Allow changes"), "{}", text(&r));
    assert!(!b.drive.join("Trip").exists());
    // A part with no UUID of its own is only read (M3).
    b.helper.set("state", json!("mounted-rw"));
    b.helper.set("uuid", json!(""));
    let r = b.server.post(
        "/api/files/plan",
        &b.owner,
        &json!({"action": "new_folder", "to": {"place": "drive:sdb1", "rel": ""}, "name": hex_of(b"Trip")}).to_string(),
    );
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(text(&r).contains("no number of its own"), "{}", text(&r));
    assert!(!b.drive.join("Trip").exists());
}

/// (g) A small write and an Eject never cross: Eject waits for the drive's lock that a change
/// holds (here made slow on purpose), and goes after it.
#[test]
fn eject_waits_for_a_change_that_holds_the_drive() {
    let b = bench_with(
        "mounted-rw",
        "exfat",
        &[("TIDYDRIVE_SLOW", "drive_locked:2000".into())],
        |d| put_on(d, "Cam/a.jpg", b"aaaa"),
    );
    // The probe now, so the slow lock below is the change's own.
    let plan = b
        .plan(json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"Trip")}))
        .json();
    let (made, r, waited) = std::thread::scope(|sc| {
        let change = sc.spawn(|| {
            b.server.post(
                "/api/files/run",
                &b.owner,
                &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
            )
        });
        std::thread::sleep(Duration::from_millis(500));
        let started = Instant::now();
        let r = b.server.post(
            "/api/drives/eject",
            &b.owner,
            &json!({"disk": "usb-Test_Model_TESTSERIAL01"}).to_string(),
        );
        (change.join().unwrap(), r, started.elapsed())
    });
    assert_eq!(made.code, 200, "{}", text(&made));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(
        waited >= Duration::from_millis(1200),
        "Eject did not wait: {waited:?}"
    );
    assert!(b.drive.join("Trip").is_dir());
    // The eject came after the change: the helper was asked to eject once, after the write.
    assert!(
        b.helper
            .asked
            .lock()
            .unwrap()
            .iter()
            .any(|a| a["op"] == "eject")
    );
}

/// Route plan section 3 row 3: a drive action cut by a stop of the program writes its steps
/// as `doing_at` / `did_at`, so nothing of the Archive ever follows a drive's path (here the
/// Archive holds the same paths), and its History line says what was done on the drive.
#[test]
fn a_drive_action_cut_off_never_moves_an_archive_record() {
    let place = Place::new();
    place.put("Cam/b.jpg", &noise(1, 1000));
    place.put("Cam/c.jpg", &noise(2, 1000));
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    put_on(&drive, "Cam/b.jpg", b"bbbb");
    put_on(&drive, "Cam/c.jpg", b"cccc");
    let socket = place.dir.path().join("drives.sock");
    let _helper = fake_drives(&socket, vec![test_part(&drive, "mounted-rw", "exfat")]);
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
    first.push(("TIDYDRIVE_FAILPOINT", "files_did:2".to_string()));
    let mut server = launch(&path, port, &first);
    let up = |port: u16| {
        let end = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < end, "the server did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    up(port);
    let owner = server.login();
    server.scan(&owner);
    let plan = server
        .post(
            "/api/files/plan",
            &owner,
            &json!({
                "action": "rename_many",
                "things": [on_drive("Cam/b.jpg"), on_drive("Cam/c.jpg")],
                "names": [hex_of(b"b2.jpg"), hex_of(b"c2.jpg")],
            })
            .to_string(),
        )
        .json();
    // The second rename is done on the drive, and the program stops before it is written.
    let body = json!({"id": plan["id"], "confirm": plan["button"]}).to_string();
    let host = server.host();
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    use std::io::Write as _;
    write!(
        s,
        "POST /api/files/run HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\nCookie: {owner}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(s);
    assert!(drive.join("Cam/b2.jpg").exists() && drive.join("Cam/c2.jpg").exists());
    // The journal holds no step an older program would read as an Archive path.
    let id = plan["id"].as_i64().unwrap();
    let journal =
        std::fs::read_to_string(place.dir.path().join(format!("data/jobs/{id}.log"))).unwrap();
    assert!(
        journal.contains("\"doing_at\"") && journal.contains("\"did_at\""),
        "{journal}"
    );
    assert!(
        !journal.contains("\"doing\"") && !journal.contains("\"did\""),
        "{journal}"
    );
    server = launch(&path, port, &env);
    up(port);
    let owner = server.login();
    // The Archive's index still has its own Cam/b.jpg and Cam/c.jpg under their names.
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let names: Vec<Vec<u8>> = conn
        .prepare("SELECT f.name FROM files f JOIN dirs d ON d.id=f.dir_id WHERE d.name=?1 AND f.status<>'gone' ORDER BY f.name")
        .unwrap()
        .query_map([b"Cam".to_vec()], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(names, vec![b"b.jpg".to_vec(), b"c.jpg".to_vec()]);
    assert!(place.root().join("Cam/b.jpg").exists());
    let line = server.get("/api/history", &owner).json()["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["detail"]["action"] == "rename_many")
        .cloned()
        .expect("the part done is in History");
    assert_eq!(line["detail"]["place"], format!("drive:{KEY}"), "{line}");
    drop(server);
}

fn notes(b: &Bench, rel: &str) -> Vec<(String, Option<String>)> {
    let got = b.server.get(
        &format!(
            "/api/place/list?place=drive:{KEY}&rel={}",
            hex_of(rel.as_bytes())
        ),
        &b.owner,
    );
    assert_eq!(got.code, 200, "{}", text(&got));
    let mut out: Vec<(String, Option<String>)> = got.json()["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["name"].as_str().unwrap().to_string(),
                r["note"].as_str().map(str::to_string),
            )
        })
        .collect();
    out.sort();
    out
}

fn scan_drive(b: &Bench) {
    let r = b.server.post(
        "/api/drives/scan",
        &b.owner,
        &json!({"part": KEY}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let scan = wait_scan(&b.server, &b.owner);
    assert_eq!(scan["state"], "done", "{scan}");
}

/// (m) After any change on a drive a row has a true word or none: a folder TidyDrive changed
/// gets no words until a scan that began after the change has finished, and a file changed by
/// hand (same size, another time) loses its word at once. The drive's own Safe Bin is never
/// scanned.
#[test]
fn a_drive_row_never_shows_a_stale_word() {
    let b = bench(|d| {
        put_on(d, "Cam/DCIM/a.jpg", &noise(1, 1000));
        put_on(d, "Cam/DCIM/n.jpg", &noise(7, 1000));
        put_on(d, "Cam/Other/1.jpg", &noise(8, 1000));
        put_on(d, "Cam/Other/2.jpg", &noise(9, 1000));
    });
    scan_drive(&b);
    assert_eq!(
        notes(&b, "Cam/DCIM"),
        vec![
            ("a.jpg".into(), Some("in the Archive".into())),
            ("n.jpg".into(), Some("new".into()))
        ]
    );
    // A rename and a delete in DCIM: no word in it at all.
    let r = b.act(json!({"action": "rename", "things": [on_drive("Cam/DCIM/a.jpg")], "name": hex_of(b"b.jpg")}));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(
        notes(&b, "Cam/DCIM").iter().all(|(_, n)| n.is_none()),
        "{:?}",
        notes(&b, "Cam/DCIM")
    );
    // A file replaced by hand with the same size and another time: no word for it.
    std::fs::write(b.drive.join("Cam/Other/1.jpg"), noise(10, 1000)).unwrap();
    let f = std::fs::File::options()
        .write(true)
        .open(b.drive.join("Cam/Other/1.jpg"))
        .unwrap();
    f.set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_500_000_000))
        .unwrap();
    let other = notes(&b, "Cam/Other");
    assert_eq!(
        other,
        vec![("1.jpg".into(), None), ("2.jpg".into(), Some("new".into()))]
    );
    // A scan brings true words back; the drive's own Safe Bin is not in it.
    let r = b.act(json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"Trip")}));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(b.drive.join(".tidydrive-safebin").is_dir());
    std::thread::sleep(Duration::from_millis(1100));
    scan_drive(&b);
    assert_eq!(
        notes(&b, "Cam/DCIM"),
        vec![
            ("b.jpg".into(), Some("in the Archive".into())),
            ("n.jpg".into(), Some("new".into()))
        ]
    );
    let scan = part_of(&b.server.get("/api/drives", &b.owner).json())["scan"].clone();
    assert_eq!(
        scan["files"], 4,
        "the drive's Safe Bin is passed by: {scan}"
    );
}

fn seq_of(b: &Bench, action: &str) -> i64 {
    b.history()
        .iter()
        .find(|l| l["detail"]["action"] == action && l["kind"] != "undone")
        .unwrap_or_else(|| panic!("no {action} line"))["seq"]
        .as_i64()
        .unwrap()
}

fn undo(b: &Bench, seq: i64) -> Reply {
    b.server.post(
        "/api/files/undo",
        &b.owner,
        &json!({"seq": seq}).to_string(),
    )
}

/// (l) Undo of every instant change on a drive: a rename, Rename many and a move go back; a
/// new folder goes to the drive's own Safe Bin. Undo is refused in words when the drive is
/// read-only or away, or holds something Undo did not make, and nothing changes then.
#[test]
fn undo_on_a_drive() {
    let b = bench(|d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/b.jpg", b"bbbb");
        put_on(d, "Cam/c.jpg", b"cccc");
    });
    let ok = |r: Reply| assert_eq!(r.code, 200, "{}", text(&r));
    ok(b.act(
        json!({"action": "rename", "things": [on_drive("Cam/a.jpg")], "name": hex_of(b"a2.jpg")}),
    ));
    ok(b.act(
        json!({"action": "rename_many", "things": [on_drive("Cam/b.jpg"), on_drive("Cam/c.jpg")],
                    "names": [hex_of(b"b2.jpg"), hex_of(b"c2.jpg")]}),
    ));
    ok(b.act(json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"Trip")})));
    ok(b.act(
        json!({"action": "move", "things": [on_drive("Cam/a2.jpg")], "to": on_drive("Trip")}),
    ));
    ok(b.act(json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"Empty")})));
    // Read-only: refused in words, nothing moves back.
    b.helper.drives.lock().unwrap()[0]["parts"][0]["can_allow_changes"] = json!(true);
    b.helper.set("state", json!("mounted-ro"));
    let r = undo(&b, seq_of(&b, "move"));
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(b.drive.join("Trip/a2.jpg").exists());
    b.helper.set("state", json!("mounted-rw"));
    ok(undo(&b, seq_of(&b, "move")));
    assert!(b.drive.join("Cam/a2.jpg").exists() && !b.drive.join("Trip/a2.jpg").exists());
    ok(undo(&b, seq_of(&b, "rename")));
    assert_eq!(std::fs::read(b.drive.join("Cam/a.jpg")).unwrap(), b"aaaa");
    ok(undo(&b, seq_of(&b, "rename_many")));
    assert!(b.drive.join("Cam/b.jpg").exists() && b.drive.join("Cam/c.jpg").exists());
    // "Trip" holds something Undo did not make: refused.
    put_on(&b.drive, "Trip/mine.txt", b"x");
    let trip = b
        .history()
        .iter()
        .filter(|l| l["detail"]["action"] == "new_folder")
        .map(|l| l["seq"].as_i64().unwrap())
        .min()
        .unwrap();
    let r = undo(&b, trip);
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(text(&r).contains("Undo did not make"), "{}", text(&r));
    // "Empty" goes to the drive's own Safe Bin as a job.
    let empty = b
        .history()
        .iter()
        .filter(|l| l["detail"]["action"] == "new_folder")
        .map(|l| l["seq"].as_i64().unwrap())
        .max()
        .unwrap();
    ok(undo(&b, empty));
    let end = Instant::now() + Duration::from_secs(20);
    while b.drive.join("Empty").exists() {
        assert!(Instant::now() < end, "the Undo's job did not move it");
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(300));
    let line = b
        .history()
        .into_iter()
        .find(|l| l["kind"] == "moved" && l["detail"]["of"] == empty)
        .expect("the Undo's line names the line it undoes");
    assert_eq!(line["detail"]["place"], format!("bin:{KEY}"));
    // Away: refused in words.
    b.helper.set("uuid", json!("0BADF00D"));
    let r = undo(&b, trip);
    assert_eq!(r.code, 409, "{}", text(&r));
}
