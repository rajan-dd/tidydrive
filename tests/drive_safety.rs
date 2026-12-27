//! The drive safety update: a drive that was not closed properly, a scan that finds nothing,
//! two drives with the same number, and files that are online only (OneDrive). The drives are
//! plain folders the test build calls mounts of their own. Made-up names only (file 13).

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
use std::time::Duration;

const UUID: &str = "7e57d71e";
/// The words of a drive whose files may not all show.
const NOT_CLOSED: &str = "not closed properly";
const CANNOT_TELL: &str = "cannot tell whether this drive was closed properly";
const TWINS: &str = "cannot be told apart";

struct Bench {
    place: Place,
    drives: Vec<PathBuf>,
    helper: FakeDrives,
    server: Server,
    owner: String,
    path: PathBuf,
    port: u16,
}

/// One part as the host's helper lists it: its disk's name, serial and part number in the id.
fn part(disk: &str, serial: &str, path: &Path, fstype: &str) -> Value {
    let mut p = test_part(path, "mounted-ro", fstype);
    p["id"] = json!(format!("{disk}-{serial}/{disk}1"));
    p["incomplete"] = json!(false);
    p
}

/// A drive of the helper's list with one part.
fn drive(part: &Value) -> Value {
    let id = part["id"].as_str().unwrap().split('/').next().unwrap();
    json!({"id": id, "model": "Test Model", "vendor": "Test", "size": 64_000_000_000i64,
           "health": {"state": "good", "text": "Healthy"}, "can_eject": true, "parts": [part]})
}

fn up(port: u16) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(std::time::Instant::now() < end, "the server did not start");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn mounts(drives: &[PathBuf]) -> String {
    let all: Vec<String> = drives.iter().map(|d| d.display().to_string()).collect();
    all.join("|")
}

/// The program with the drives' folders "Cam 1", "Cam 2"..., each filled by `fill`.
fn bench(n: usize, fill: impl Fn(usize, &Path)) -> Bench {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 5000));
    place.put("Photos/b.jpg", &noise(2, 6000));
    let top = place.dir.path().join("drives");
    let drives: Vec<PathBuf> = (0..n).map(|i| top.join(format!("Cam {}", i + 1))).collect();
    for (i, d) in drives.iter().enumerate() {
        std::fs::create_dir_all(d).unwrap();
        fill(i, d);
    }
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![part("sdi", "SER1", &drives[0], "exfat")]);
    helper.drives.lock().unwrap()[0]["id"] = json!("sdi-SER1");
    let port = free_port();
    let (path, _) = config_file(
        &place,
        "data",
        port,
        "",
        &format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            socket.display(),
            top.display()
        ),
    );
    let server = launch(&path, port, &[("TIDYDRIVE_FAKE_MOUNT", mounts(&drives))]);
    up(port);
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        drives,
        helper,
        server,
        owner,
        path,
        port,
    }
}

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

impl Bench {
    fn restart(&mut self) {
        self.restart_with(&[]);
    }
    fn restart_with(&mut self, more: &[(&'static str, String)]) {
        let _ = self.server.child.kill();
        let _ = self.server.child.wait();
        let mut env = vec![("TIDYDRIVE_FAKE_MOUNT", mounts(&self.drives))];
        env.extend_from_slice(more);
        self.server = launch(&self.path, self.port, &env);
        up(self.port);
        self.owner = self.server.login();
    }
    /// What is plugged in from now on, each part a drive of its own.
    fn plug(&self, parts: &[Value]) {
        *self.helper.drives.lock().unwrap() = Value::Array(parts.iter().map(drive).collect());
        std::thread::sleep(std::time::Duration::from_millis(1100));
    }
    fn list(&self) -> Value {
        self.server.get("/api/drives", &self.owner).json()
    }
    /// The part whose id starts with `disk` in the program's list now.
    fn part(&self, disk: &str) -> Value {
        self.list()["drives"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|d| d["parts"].as_array().unwrap().clone())
            .find(|p| p["id"].as_str().unwrap().starts_with(disk))
            .unwrap_or_else(|| panic!("{disk} is not listed"))
    }
    fn key(&self, disk: &str) -> String {
        self.part(disk)["key"].as_str().unwrap().to_string()
    }
    fn post(&self, path: &str, body: Value) -> Reply {
        self.server.post(path, &self.owner, &body.to_string())
    }
    fn scan(&self, disk: &str) -> Value {
        let r = self.post("/api/drives/scan", json!({"part": self.key(disk)}));
        assert_eq!(r.code, 200, "{}", text(&r));
        for _ in 0..600 {
            let s = self.part(disk)["scan"].clone();
            if matches!(s["state"].as_str(), Some("done" | "failed" | "stopped")) {
                assert_eq!(s["state"], "done", "{s}");
                return s;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("the scan did not end");
    }
    /// A scan with `meanwhile` done while its first file is read (the server waits there, see
    /// `SLOW_READ`); how it ended.
    fn scan_while(&self, disk: &str, meanwhile: impl FnOnce()) -> Value {
        let r = self.post("/api/drives/scan", json!({"part": self.key(disk)}));
        assert_eq!(r.code, 200, "{}", text(&r));
        let mut meanwhile = Some(meanwhile);
        for _ in 0..600 {
            let step: String = self
                .db()
                .query_row(
                    "SELECT state||' '||step FROM drive_scans ORDER BY id DESC LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            if step == "running compare"
                && let Some(f) = meanwhile.take()
            {
                f();
            }
            if ["done", "failed", "stopped"]
                .iter()
                .any(|s| step.starts_with(s))
            {
                assert!(meanwhile.is_none(), "it ended before the test could act");
                std::thread::sleep(std::time::Duration::from_millis(1100));
                return self.part(disk)["scan"].clone();
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("the scan did not end");
    }
    fn plan(&self, disk: &str) -> Value {
        let r = self.post("/api/drives/plan", json!({"part": self.key(disk)}));
        assert_eq!(r.code, 200, "{}", text(&r));
        r.json()
    }
    fn copy(&self, disk: &str) -> Value {
        let id = self.plan(disk)["id"].as_i64().unwrap();
        let r = self.post("/api/drives/copy", json!({"id": id}));
        assert_eq!(r.code, 200, "{}", text(&r));
        wait_copy(&self.server, &self.owner, id)
    }
    fn names(&self, place: &str) -> Reply {
        self.server
            .get(&format!("/api/place/list?place={place}&rel="), &self.owner)
    }
    fn db(&self) -> rusqlite::Connection {
        let db =
            rusqlite::Connection::open(self.place.dir.path().join("data/tidydrive.db")).unwrap();
        db.busy_timeout(std::time::Duration::from_secs(20)).unwrap();
        db
    }
    /// The Archive's files with this name, anywhere in it.
    fn in_archive(&self, name: &str) -> Vec<Vec<u8>> {
        files_below(&self.place.root())
            .into_iter()
            .filter(|(p, _)| p.file_name().unwrap() == name)
            .map(|(_, b)| b)
            .collect()
    }
}

/// Everything the Archive has, and nothing else.
fn all_known(_: usize, d: &Path) {
    put_on(d, "DCIM/a.jpg", &noise(1, 5000));
    put_on(d, "DCIM/b.jpg", &noise(2, 6000));
}

fn no_claim(s: &Value) {
    assert_eq!(s["nothingNew"], false, "{s}");
    assert_eq!(s["all"], false, "{s}");
}

// ---- Ruling 1: a drive that was not closed properly, and empty scans ----

#[test]
fn a_drive_not_closed_properly_is_never_all_in_the_archive() {
    let b = bench(1, all_known);
    // Closed properly: the words are given, so the test below proves something.
    let s = b.scan("sdi");
    assert_eq!(
        (&s["nothingNew"], &s["all"]),
        (&json!(true), &json!(true)),
        "{s}"
    );
    let mut p = part("sdi", "SER1", &b.drives[0], "exfat");
    for fs in ["xfs", "btrfs", "ext3", "ext4", "f2fs", "ntfs", "hfsplus"] {
        p["fstype"] = json!(fs);
        p["incomplete"] = json!(true);
        b.plug(&[p.clone()]);
        let was = b.part("sdi");
        no_claim(&was["scan"]);
        assert!(
            was["mayMiss"]
                .as_str()
                .is_some_and(|w| w.contains(NOT_CLOSED)),
            "{fs}: {was}"
        );
    }
    let s = b.scan("sdi");
    no_claim(&s);
    let plan = b.plan("sdi");
    let said = plan.to_string();
    assert!(said.contains(NOT_CLOSED), "{said}");
    assert!(!said.contains("Nothing to copy"), "{said}");
    let c = b.copy("sdi");
    let said = c["message"].as_str().unwrap();
    assert!(said.contains(NOT_CLOSED), "{said}");
    assert!(!said.starts_with("Nothing new"), "{said}");
    // The scan was made while it was so: a drive that is well again needs a new one.
    p["incomplete"] = json!(false);
    b.plug(&[p]);
    no_claim(&b.part("sdi")["scan"]);
    let s = b.scan("sdi");
    assert_eq!(s["all"], true, "{s}");
}

/// The words of a drive the kernel could not read all of.
const DAMAGED: &str = "could not be read";
/// Each file that is read in full takes this long more.
const SLOW_READ: (&str, &str) = ("TIDYDRIVE_SLOW", "drive_file_read:1500");

#[test]
fn a_drive_with_read_errors_is_never_all_in_the_archive() {
    let mut b = bench(1, all_known);
    let mut p = part("sdi", "SER1", &b.drives[0], "vfat");
    p["read_errors"] = json!(0);
    b.plug(&[p.clone()]);
    let s = b.scan("sdi");
    assert_eq!(s["all"], true, "{s}");
    // A folder that could not be read since: the check before is not good any more either.
    p["read_errors"] = json!(2);
    b.plug(&[p.clone()]);
    let now = b.part("sdi");
    assert!(now["mayMiss"].as_str().unwrap().contains(DAMAGED), "{now}");
    no_claim(&now["scan"]);
    no_claim(&b.scan("sdi"));
    let c = b.copy("sdi");
    let said = c["message"].as_str().unwrap();
    assert!(said.contains(DAMAGED), "{said}");
    assert!(!said.starts_with("Nothing new"), "{said}");
    // Plugged in again, the count begins again: what was found while it was so stays as it is.
    p["read_errors"] = json!(0);
    b.plug(&[p.clone()]);
    no_claim(&b.part("sdi")["scan"]);
    let s = b.scan("sdi");
    assert_eq!(s["all"], true, "{s}");
    // The kernel's log cannot be read: nobody can tell.
    p["read_errors"] = Value::Null;
    b.plug(&[p.clone()]);
    no_claim(&b.part("sdi")["scan"]);
    // An error that comes while the scan reads is seen at its end, and stays with the scan.
    p["read_errors"] = json!(0);
    b.restart_with(&[(SLOW_READ.0, SLOW_READ.1.into())]);
    b.plug(&[p.clone()]);
    let s = b.scan_while("sdi", || {
        let mut p = p.clone();
        p["read_errors"] = json!(1);
        *b.helper.drives.lock().unwrap() = json!([drive(&p)]);
    });
    assert_eq!(s["state"], "done", "{s}");
    no_claim(&s);
    b.plug(&[p]);
    no_claim(&b.part("sdi")["scan"]);
}

#[test]
fn a_copy_that_met_read_errors_does_not_say_that_all_is_in_the_archive() {
    let mut b = bench(1, all_known);
    let mut p = part("sdi", "SER1", &b.drives[0], "vfat");
    p["read_errors"] = json!(0);
    b.restart_with(&[("TIDYDRIVE_SLOW", "drive_copy_begins:3000".into())]);
    b.plug(&[p.clone()]);
    let id = b.plan("sdi")["id"].as_i64().unwrap();
    let r = b.post("/api/drives/copy", json!({"id": id}));
    assert_eq!(r.code, 200, "{}", text(&r));
    std::thread::sleep(std::time::Duration::from_millis(1500));
    p["read_errors"] = json!(3);
    *b.helper.drives.lock().unwrap() = json!([drive(&p)]);
    let c = wait_copy(&b.server, &b.owner, id);
    let said = c["message"].as_str().unwrap();
    assert!(said.contains(DAMAGED), "{said}");
    p["read_errors"] = json!(0);
    b.plug(&[p]);
    no_claim(&b.part("sdi")["scan"]);
}

/// The words when the drive is not the one of the start any more.
const SWAPPED: &str = "changed for another one";

#[test]
fn a_scan_ends_when_another_card_is_in_the_reader() {
    let mut b = bench(1, all_known);
    let count = b.place.dir.path().join("diskseq");
    std::fs::write(&count, "7\n").unwrap();
    b.restart_with(&[
        (SLOW_READ.0, SLOW_READ.1.into()),
        ("TIDYDRIVE_FAKE_DISKSEQ", count.display().to_string()),
    ]);
    // The same count to the end: nothing is said, so the end below is because of the count.
    let s = b.scan_while("sdi", || ());
    assert_eq!(
        (&s["state"], &s["all"]),
        (&json!("done"), &json!(true)),
        "{s}"
    );
    let s = b.scan_while("sdi", || std::fs::write(&count, "8\n").unwrap());
    assert_eq!(s["state"], "failed", "{s}");
    assert!(s["message"].as_str().unwrap().contains(SWAPPED), "{s}");
    no_claim(&s);
    // The drive went, and no other came.
    let s = b.scan_while("sdi", || std::fs::remove_file(&count).unwrap());
    assert_eq!(s["state"], "failed", "{s}");
    assert!(s["message"].as_str().unwrap().contains(SWAPPED), "{s}");
}

#[test]
fn a_copy_ends_and_keeps_nothing_read_of_another_card() {
    let mut b = bench(1, |i, d| {
        all_known(i, d);
        put_on(d, "DCIM/c.jpg", &noise(3, 7000));
    });
    let count = b.place.dir.path().join("diskseq");
    std::fs::write(&count, "7\n").unwrap();
    b.restart_with(&[
        ("TIDYDRIVE_SLOW", "drive_copy_begins:3000".into()),
        ("TIDYDRIVE_FAKE_DISKSEQ", count.display().to_string()),
    ]);
    let copy = |change: bool| {
        let id = b.plan("sdi")["id"].as_i64().unwrap();
        let r = b.post("/api/drives/copy", json!({"id": id}));
        assert_eq!(r.code, 200, "{}", text(&r));
        std::thread::sleep(std::time::Duration::from_millis(1500));
        if change {
            std::fs::write(&count, "8\n").unwrap();
        }
        wait_copy(&b.server, &b.owner, id)
    };
    let c = copy(true);
    assert_eq!(c["state"], "stopped", "{c}");
    assert!(c["message"].as_str().unwrap().contains(SWAPPED), "{c}");
    assert!(b.in_archive("c.jpg").is_empty(), "kept what it read");
    no_claim(&b.part("sdi")["scan"]);
    let c = copy(false);
    assert_eq!(c["state"], "done", "{c}");
    assert_eq!(b.in_archive("c.jpg"), [noise(3, 7000)]);
}

#[test]
fn an_old_helper_that_does_not_say_is_not_taken_for_a_yes() {
    let b = bench(1, all_known);
    let mut p = part("sdi", "SER1", &b.drives[0], "exfat");
    p.as_object_mut().unwrap().remove("incomplete");
    for fs in ["xfs", "btrfs", "ext3", "ext4", "f2fs", "ntfs", "hfsplus"] {
        p["fstype"] = json!(fs);
        b.plug(&[p.clone()]);
        let now = b.part("sdi");
        assert!(
            now["mayMiss"]
                .as_str()
                .is_some_and(|w| w.contains(CANNOT_TELL)),
            "{fs}: {now}"
        );
    }
    no_claim(&b.scan("sdi"));
    let c = b.copy("sdi");
    assert!(c["message"].as_str().unwrap().contains(CANNOT_TELL), "{c}");
    // Formats that keep nothing back in a journal need no such word.
    for fs in ["vfat", "exfat", "ext2", "iso9660", "udf"] {
        p["fstype"] = json!(fs);
        b.plug(&[p.clone()]);
        assert_eq!(b.part("sdi")["mayMiss"], "", "{fs}");
    }
    assert_eq!(b.scan("sdi")["all"], true);
}

#[test]
fn a_scan_by_the_version_before_says_nothing_of_a_drive_with_a_journal() {
    let b = bench(1, all_known);
    let mut p = part("sdi", "SER1", &b.drives[0], "ntfs");
    b.plug(&[p.clone()]);
    assert_eq!(b.scan("sdi")["all"], true);
    // As the version before left it: the column was not there.
    b.db()
        .execute("UPDATE drive_scans SET incomplete=NULL", [])
        .unwrap();
    b.plug(&[p.clone()]);
    no_claim(&b.part("sdi")["scan"]);
    let inside = b
        .server
        .get(
            &format!("/api/drives/inside?part={}", b.key("sdi")),
            &b.owner,
        )
        .json();
    assert_eq!(inside["whole"], false, "{inside}");
    p["fstype"] = json!("exfat");
    b.plug(&[p]);
    assert_eq!(b.part("sdi")["scan"]["all"], true);
}

#[test]
fn a_scan_that_finds_no_files_never_counts_as_everything() {
    let b = bench(1, |_, d| std::fs::create_dir_all(d.join("Empty")).unwrap());
    let s = b.scan("sdi");
    assert_eq!(s["files"], 0);
    no_claim(&s);
    let plan = b.plan("sdi");
    let said = plan["problem"].as_str().unwrap_or("");
    assert!(said.contains("found no files on this drive"), "{plan}");
    let c = b.copy("sdi");
    let said = c["message"].as_str().unwrap();
    assert!(said.contains("No files were found on Test Drive"), "{said}");
    assert!(!said.contains("in the Archive"), "{said}");
    no_claim(&b.part("sdi")["scan"]);
}

#[test]
fn a_scan_with_an_unread_folder_never_counts_as_everything() {
    use std::os::unix::fs::PermissionsExt;
    let b = bench(1, |_, d| {
        all_known(0, d);
        put_on(d, "Private/c.jpg", &noise(1, 5000));
        let shut = std::fs::Permissions::from_mode(0o000);
        std::fs::set_permissions(d.join("Private"), shut).unwrap();
    });
    let s = b.scan("sdi");
    assert_eq!(s["unread"], 1, "{s}");
    no_claim(&s);
    let back = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(b.drives[0].join("Private"), back).unwrap();
}

// ---- Ruling 2: two drives with the same number ----

/// The first drive holds what the Archive has, its clone something more.
fn clones(i: usize, d: &Path) {
    all_known(0, d);
    if i == 1 {
        put_on(d, "DCIM/second.jpg", &noise(9, 7000));
    } else {
        put_on(d, "DCIM/first.jpg", &noise(1, 5000));
    }
}

#[test]
fn two_drives_with_the_same_number_are_two_drives() {
    let b = bench(2, clones);
    let one = part("sdi", "SER1", &b.drives[0], "exfat");
    let two = part("sdj", "SER2", &b.drives[1], "exfat");
    b.plug(&[one.clone(), two.clone()]);
    let (k1, k2) = (b.key("sdi"), b.key("sdj"));
    assert_ne!(k1, k2, "identity is never the UUID alone");
    assert_ne!(k1, UUID);
    // The page can say that another drive has the same number.
    assert_eq!(b.part("sdj")["sameNumber"], true);
    // List and preview: each shows its own files.
    for (k, mine, other) in [
        (&k1, "first.jpg", "second.jpg"),
        (&k2, "second.jpg", "first.jpg"),
    ] {
        let r = b.server.get(
            &format!("/api/place/list?place=drive:{k}&rel={}", hex_of(b"DCIM")),
            &b.owner,
        );
        assert!(text(&r).contains(mine), "{}", text(&r));
        assert!(!text(&r).contains(other), "{}", text(&r));
    }
    let v = b.server.get(
        &format!(
            "/api/view?place=drive:{k2}&rel={}&download=1",
            hex_of(b"DCIM/second.jpg")
        ),
        &b.owner,
    );
    assert_eq!(v.body, noise(9, 7000));
    // Scan: the first is all known, and the second is not said to be so.
    assert_eq!(b.scan("sdi")["all"], true);
    assert!(b.part("sdj")["scan"].is_null(), "the clone was not scanned");
    let s = b.scan("sdj");
    assert_eq!(s["newFiles"], 1, "{s}");
    assert_eq!(
        b.part("sdi")["scan"]["all"],
        true,
        "nor is the first one's word lost"
    );
    // Copy: the file that is only on the second arrives.
    let c = b.copy("sdj");
    assert_eq!(c["copied"], 1, "{c}");
    assert_eq!(b.in_archive("second.jpg"), vec![noise(9, 7000)]);
    assert!(b.part("sdi")["copy"].is_null());
    // Allow changes and Eject name the exact partition and disk.
    let r = b.post("/api/drives/allow-changes", json!({"part": k2}));
    assert_eq!(r.code, 200, "{}", text(&r));
    let r = b.post("/api/drives/eject", json!({"disk": "sdj-SER2"}));
    assert_eq!(r.code, 200, "{}", text(&r));
    let asked = b.helper.asked.lock().unwrap().clone();
    assert!(asked.contains(&json!({"op": "allow_changes", "part": "sdj-SER2/sdj1"})));
    assert!(!asked.iter().any(|a| a["part"] == "sdi-SER1/sdi1"));
}

#[test]
fn one_after_the_other_the_clone_has_none_of_the_first_ones_words() {
    let b = bench(2, clones);
    assert_eq!(b.scan("sdi")["all"], true);
    let k1 = b.key("sdi");
    // The first is unplugged, its clone plugged in at the same place.
    b.plug(&[part("sdi", "SER2", &b.drives[1], "exfat")]);
    let now = b.part("sdi");
    assert!(now["scan"].is_null() && now["copy"].is_null(), "{now}");
    assert_ne!(now["key"], json!(k1));
    // What still names the first one is refused, and nothing of the clone is shown for it.
    let r = b.names(&format!("drive:{k1}"));
    assert_ne!(r.code, 200, "{}", text(&r));
    for (path, body) in [
        ("/api/drives/scan", json!({"part": k1})),
        ("/api/drives/plan", json!({"part": k1})),
        ("/api/drives/allow-changes", json!({"part": k1})),
    ] {
        assert_ne!(b.post(path, body).code, 200, "{path}");
    }
}

#[test]
fn a_copy_planned_for_one_drive_never_reads_its_clone() {
    let b = bench(2, clones);
    let id = b.plan("sdi")["id"].as_i64().unwrap();
    // The clone, mounted where the first one was.
    b.plug(&[part("sdi", "SER2", &b.drives[0], "exfat")]);
    let r = b.post("/api/drives/copy", json!({"id": id}));
    if r.code == 200 {
        let c = wait_copy(&b.server, &b.owner, id);
        assert_eq!(
            (&c["state"], &c["copied"]),
            (&json!("failed"), &json!(0)),
            "{c}"
        );
    }
    assert!(b.in_archive("first.jpg").is_empty());
}

#[test]
fn drives_that_cannot_be_told_apart_are_refused_in_words() {
    let b = bench(2, clones);
    // The same number and the same maker's serial, as some cheap cases give all their drives.
    b.plug(&[
        part("sdi", "SAME", &b.drives[0], "exfat"),
        part("sdj", "SAME", &b.drives[1], "exfat"),
    ]);
    let p = b.part("sdj");
    assert!(p["twin"].as_str().is_some_and(|w| w.contains(TWINS)), "{p}");
    assert!(p["scan"].is_null());
    let mut answers = Vec::new();
    for part in [p["key"].clone(), json!("sdj-SAME/sdj1")] {
        for path in ["scan", "plan", "allow-changes", "read-only"] {
            answers.push(b.post(&format!("/api/drives/{path}"), json!({"part": part})));
        }
    }
    answers.push(b.names(&format!("drive:{}", p["key"].as_str().unwrap())));
    for r in answers {
        assert_ne!(r.code, 200);
        assert!(text(&r).contains(TWINS), "{}", text(&r));
    }
    let asked = b.helper.asked.lock().unwrap().clone();
    assert!(
        asked
            .iter()
            .all(|a| a["op"] == "list" || a["op"] == "shares"),
        "{asked:?}"
    );
    // One of them can still be taken out, by its own disk.
    let r = b.post("/api/drives/eject", json!({"disk": "sdj-SAME"}));
    assert_eq!(r.code, 200, "{}", text(&r));
}

#[test]
fn rows_kept_by_the_uuid_alone_go_to_the_drive_they_were_made_for() {
    let mut b = bench(2, clones);
    assert_eq!(b.scan("sdi")["all"], true);
    // As the version before kept them: by the UUID alone, with the helper's id of the part.
    {
        let db = b.db();
        db.execute("UPDATE drive_scans SET drive=?1", [UUID])
            .unwrap();
        db.execute(
            "INSERT INTO drive_scans(drive,part,label,path,who,state,created,files,have_files,proved,left_n)
             VALUES('0be7ce11','','Test Drive','/x','Sam','done',1,1,1,1,0)",
            [],
        )
        .unwrap();
    }
    b.restart();
    // The clone gets nothing of it; the drive it was made for does.
    b.plug(&[part("sdi", "SER2", &b.drives[1], "exfat")]);
    assert!(b.part("sdi")["scan"].is_null());
    b.plug(&[part("sdk", "SER1", &b.drives[0], "exfat")]);
    assert_eq!(
        b.part("sdk")["scan"]["all"],
        true,
        "also under another device name"
    );
    // A place, a Safe Bin or an Undo named by the UUID alone: nobody can say which drive.
    let r = b.names(&format!("drive:{UUID}"));
    assert_ne!(r.code, 200);
    assert!(text(&r).contains("which drive"), "{}", text(&r));
    // A row that does not say which drive it was made for stays with nobody.
    let mut p = part("sdi", "SER1", &b.drives[0], "exfat");
    p["uuid"] = json!("0BE7CE11");
    b.plug(&[p]);
    assert!(b.part("sdi")["scan"].is_null());
}

/// Review round 1: a clone that comes after the first drive, where the serial does not tell them
/// apart: none at all, or the one of the dock both stood in.
#[test]
fn a_clone_the_serial_does_not_tell_apart_gets_none_of_the_first_ones_words() {
    let b = bench(2, clones);
    let bare = |disk: &str, i: usize| {
        let mut p = part(disk, "x", &b.drives[i], "exfat");
        p["id"] = json!(format!("{disk}/{disk}1"));
        p
    };
    b.plug(&[bare("sdi", 0)]);
    assert_eq!(b.scan("sdi")["all"], true);
    b.copy("sdi");
    assert!(b.part("sdi")["copy"].is_object());
    // Plugged in again, or another drive: nobody can say.
    b.plug(&[bare("sdk", 1)]);
    let now = b.part("sdk");
    assert!(now["scan"].is_null() && now["copy"].is_null(), "{now}");
    let lost = now["checkLost"].as_str().unwrap();
    assert!(lost.contains("gives no serial number"), "{now}");
    let listed = text(&b.server.get(
        &format!(
            "/api/place/list?place=drive:{}&rel={}",
            b.key("sdk"),
            hex_of(b"DCIM")
        ),
        &b.owner,
    ));
    assert!(!listed.contains("in the Archive"), "{listed}");
    assert_eq!(b.scan("sdk")["newFiles"], 1);
    assert!(b.part("sdk")["checkLost"].is_null());

    // One serial for all: the disk's size tells, or how full it is.
    b.plug(&[part("sdi", "DOCK", &b.drives[0], "exfat")]);
    assert_eq!(b.scan("sdi")["all"], true);
    let other_plug = || {
        b.db()
            .execute(
                "UPDATE drive_scans SET mark=json_set(mark,'$.plug','another|plug')",
                [],
            )
            .unwrap()
    };
    other_plug();
    b.plug(&[part("sdi", "DOCK", &b.drives[0], "exfat")]);
    assert_eq!(b.part("sdi")["scan"]["all"], true, "the same drive again");
    b.copy("sdi");
    assert!(b.part("sdi")["copy"].is_object());
    b.db()
        .execute_batch(
            "UPDATE drive_scans SET mark=json_set(mark,'$.plug','another|plug');
             UPDATE drive_copies SET mark=json_set(mark,'$.plug','another|plug') WHERE mark IS NOT NULL;",
        )
        .unwrap();
    for (field, value) in [("used", 4_000_000_001i64), ("size", 63_000_000_000)] {
        let mut p = part("sdi", "DOCK", &b.drives[1], "exfat");
        p[field] = json!(value);
        b.plug(&[p]);
        let now = b.part("sdi");
        assert!(
            now["scan"].is_null() && now["copy"].is_null(),
            "{field}: {now}"
        );
        assert!(now["checkLost"].is_string(), "{field}: {now}");
    }
}

/// A plan made for a drive without a serial is never run on what is plugged in after it.
#[test]
fn a_plan_for_a_drive_without_a_serial_ends_with_its_plug_in() {
    let b = bench(2, clones);
    let bare = |disk: &str, i: usize, state: &str| {
        let mut p = part(disk, "x", &b.drives[i], "exfat");
        p["id"] = json!(format!("{disk}/{disk}1"));
        p["state"] = json!(state);
        p
    };
    b.plug(&[bare("sdi", 0, "mounted-rw")]);
    let place = format!("drive:{}", b.key("sdi"));
    let plan = |action: &str, more: Value| {
        let mut body =
            json!({"action": action, "things": [{"place": place, "rel": hex_of(b"DCIM/a.jpg")}]});
        for (k, v) in more.as_object().unwrap() {
            body[k] = v.clone();
        }
        let r = b.post("/api/files/plan", body);
        assert_eq!(r.code, 200, "{}", text(&r));
        r.json()
    };
    let run = |p: &Value| {
        b.post(
            "/api/files/run",
            json!({"id": p["id"], "confirm": p["button"]}),
        )
    };
    let first = plan("rename", json!({"name": hex_of(b"one.jpg")}));
    let r = run(&first);
    assert_eq!(r.code, 200, "{}", text(&r));
    let seq: i64 = b
        .db()
        .query_row(
            "SELECT max(seq) FROM history WHERE json_extract(detail,'$.action')='rename'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let copy = b.plan("sdi")["id"].as_i64().unwrap();
    let kept = b.post(
        "/api/files/plan",
        json!({"action": "rename", "things": [{"place": place, "rel": hex_of(b"DCIM/b.jpg")}], "name": hex_of(b"two.jpg")}),
    );
    assert_eq!(kept.code, 200, "{}", text(&kept));
    let kept = kept.json();
    // The same files, the same number and no serial: but another plug-in.
    b.plug(&[bare("sdk", 0, "mounted-rw")]);
    b.part("sdk");
    for r in [run(&kept), b.post("/api/files/undo", json!({"seq": seq}))] {
        assert_ne!(r.code, 200, "{}", text(&r));
        assert!(text(&r).contains("cannot be sure"), "{}", text(&r));
    }
    let r = b.post("/api/drives/copy", json!({"id": copy}));
    if r.code == 200 {
        let c = wait_copy(&b.server, &b.owner, copy);
        assert_eq!(
            (&c["state"], &c["copied"]),
            (&json!("failed"), &json!(0)),
            "{c}"
        );
    }
    assert!(b.drives[0].join("DCIM/one.jpg").exists() && b.drives[0].join("DCIM/b.jpg").exists());
}

/// Back to the version before, a change on the drive there, and this version again: the change
/// still takes "all in the Archive" away.
#[test]
fn a_change_made_by_the_version_before_is_not_lost() {
    let mut b = bench(1, all_known);
    assert_eq!(b.scan("sdi")["all"], true);
    let key = b.key("sdi");
    {
        let db = b.db();
        for (drive, at) in [(UUID, 4_000_000_000i64), (key.as_str(), 1)] {
            db.execute(
                "INSERT INTO drive_changed(drive,dir,at) VALUES(?1,?2,?3)",
                rusqlite::params![drive, b"DCIM".as_slice(), at],
            )
            .unwrap();
        }
    }
    b.restart();
    b.plug(&[part("sdi", "SER1", &b.drives[0], "exfat")]);
    let s = b.part("sdi")["scan"].clone();
    no_claim(&s);
    assert_eq!(s["changed"], true, "{s}");
}

/// Two drives that cannot be told apart are two places on the pages, and open neither.
#[test]
fn drives_that_cannot_be_told_apart_are_two_lines_in_the_places() {
    let b = bench(2, clones);
    b.plug(&[
        part("sdi", "SAME", &b.drives[0], "exfat"),
        part("sdj", "SAME", &b.drives[1], "exfat"),
    ]);
    let all = b.server.get("/api/places", &b.owner).json();
    let mut ids: Vec<String> = all["places"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["kind"] == "drive")
        .map(|p| p["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids.len(), 2);
    for id in &ids {
        assert_ne!(b.names(id).code, 200, "{id}");
    }
    ids.dedup();
    assert_eq!(ids.len(), 2, "{ids:?}");
}

/// Without its journal a drive can show an old version of a file: no file of it is said to be in
/// the Archive, on any page.
#[test]
fn no_file_of_a_drive_not_closed_properly_is_said_to_be_in_the_archive() {
    let b = bench(1, all_known);
    b.scan("sdi");
    let key = b.key("sdi");
    let list = format!("/api/place/list?place=drive:{key}&rel={}", hex_of(b"DCIM"));
    let inside = format!("/api/drives/inside?part={key}&folder=DCIM");
    assert!(text(&b.server.get(&list, &b.owner)).contains("in the Archive"));
    assert_eq!(b.server.get(&inside, &b.owner).json()["proved"], true);
    let mut p = part("sdi", "SER1", &b.drives[0], "xfs");
    p["incomplete"] = json!(true);
    b.plug(&[p]);
    let said = text(&b.server.get(&list, &b.owner));
    assert!(!said.contains("in the Archive"), "{said}");
    assert_eq!(b.server.get(&inside, &b.owner).json()["proved"], false);
}

// ---- Ruling 3: online-only files ----

/// Marks a made-up file as the NTFS driver would show it: its Windows attributes.
fn attributes(path: &Path, bits: u32) {
    let ok = rustix::fs::setxattr(
        path,
        "user.tidydrive_test_ntfs",
        &bits.to_le_bytes(),
        rustix::fs::XattrFlags::empty(),
    );
    ok.expect("the test's folder takes extended attributes");
}
const ONLINE: u32 = 0x1620;

fn with_online(_: usize, d: &Path) {
    all_known(0, d);
    // A placeholder reads as zeros of the right size, and the Archive has such a file.
    put_on(d, "Docs/cloud.docx", &[0u8; 100_000]);
    attributes(&d.join("Docs/cloud.docx"), ONLINE);
    put_on(d, "Docs/recall.docx", &[0u8; 5_000]);
    attributes(&d.join("Docs/recall.docx"), 0x0040_0020);
    // Kept on the drive too: OneDrive's mark alone is no reason to pass it by.
    put_on(d, "Docs/here.docx", &noise(5, 4000));
    attributes(&d.join("Docs/here.docx"), 0x0420);
}

/// The Plan of ticked files says the same number without a scan and with one, and leaves out what
/// is online only.
#[test]
fn a_plan_of_ticked_files_leaves_out_what_is_online_only() {
    let b = bench(1, with_online);
    b.plug(&[part("sdi", "SER1", &b.drives[0], "ntfs")]);
    let plan = |rel: &str| {
        b.post(
            "/api/drives/plan",
            json!({"part": b.key("sdi"), "pick": {"include": [hex_of(rel.as_bytes())]}}),
        )
    };
    for scanned in [false, true] {
        if scanned {
            b.scan("sdi");
        }
        let r = plan("Docs");
        assert_eq!(r.code, 200, "{}", text(&r));
        assert!(
            text(&r).contains("Chosen: 1 file "),
            "{scanned}: {}",
            text(&r)
        );
        assert!(
            text(&r).contains("2 files are online only, not on this drive"),
            "{scanned}: {}",
            text(&r)
        );
        let r = plan("Docs/cloud.docx");
        assert_eq!(r.code, 409, "{scanned}: {}", text(&r));
        assert!(text(&r).contains("online only, not on this drive"));
    }
}

/// A Mac (APFS) drive: no mark tells of iCloud's files that are not on it, so one of nothing but
/// zeros is not taken for a real one. Nor is one with the Windows attribute of two meanings.
#[test]
fn a_file_of_zeros_that_no_mark_can_tell_of_is_not_taken_for_real() {
    for (fs, name) in [("apfs", "user.tidydrive_test_mac"), ("ntfs", "")] {
        let b = bench(1, |_, d| {
            all_known(0, d);
            for (rel, bytes) in [
                ("Docs/cloud.docx", vec![0u8; 100_000]),
                ("Docs/new.docx", vec![0u8; 90_001]),
                ("Docs/here.docx", noise(5, 100_000)),
            ] {
                put_on(d, rel, &bytes);
                if name.is_empty() {
                    attributes(&d.join(rel), 0x0004_0020);
                } else {
                    let none = rustix::fs::XattrFlags::empty();
                    rustix::fs::setxattr(d.join(rel), name, b"1", none).unwrap();
                }
            }
        });
        b.place.put("Photos/zeros.bin", &[0u8; 100_000]);
        b.server.scan(&b.owner);
        b.plug(&[part("sdi", "SER1", &b.drives[0], fs)]);
        let s = b.scan("sdi");
        assert_eq!(s["haveFiles"], 2, "{fs}: the two real ones only: {s}");
        let k = b.key("sdi");
        for file in ["cloud.docx", "new.docx"] {
            let rel = hex_of(format!("Docs/{file}").as_bytes());
            let r = b.server.get(
                &format!("/api/view?place=drive:{k}&rel={rel}&download=1"),
                &b.owner,
            );
            assert_ne!(r.code, 200, "{fs} {file}");
            assert!(text(&r).contains("cannot tell whether"), "{}", text(&r));
        }
        let c = b.copy("sdi");
        assert_eq!((&c["copied"], &c["skipped"]), (&json!(1), &json!(2)), "{c}");
        assert_eq!(b.in_archive("here.docx"), [noise(5, 100_000)]);
        assert!(b.in_archive("cloud.docx").is_empty() && b.in_archive("new.docx").is_empty());
        let list = String::from_utf8_lossy(&b.in_archive("not-copied.csv")[0]).into_owned();
        assert!(
            list.contains("Docs/cloud.docx") && list.contains("Docs/new.docx"),
            "{fs}: {list}"
        );
        no_claim(&b.scan("sdi"));
    }
}

/// A Mac (HFS+) drive: a file macOS compressed shows with 0 bytes. It is not counted as empty,
/// and the drive is not said to be all in the Archive. A truly empty file still is empty.
#[test]
fn a_file_macos_compressed_is_not_counted_as_empty() {
    let b = bench(1, |_, d| {
        all_known(0, d);
        put_on(d, "Apps/tool.bin", b"");
        put_on(d, "Apps/empty.txt", b"");
        rustix::fs::setxattr(
            d.join("Apps/tool.bin"),
            "user.tidydrive_test_decmpfs",
            b"fpmc",
            rustix::fs::XattrFlags::empty(),
        )
        .unwrap();
    });
    b.plug(&[part("sdi", "SER1", &b.drives[0], "hfsplus")]);
    let words = "compressed by macOS; TidyDrive can't read it; copy it on a Mac";
    let k = b.key("sdi");
    let l = text(&b.server.get(
        &format!("/api/place/list?place=drive:{k}&rel={}", hex_of(b"Apps")),
        &b.owner,
    ));
    assert_eq!(l.matches(words).count(), 1, "{l}");
    let s = b.scan("sdi");
    assert_eq!(s["unread"], 1, "{s}");
    no_claim(&s);
    let c = b.copy("sdi");
    assert!(
        !c["message"].as_str().unwrap().starts_with("Nothing new"),
        "{c}"
    );
    // The files the Archive has are shown as second names, so the copy has a folder of its own:
    // the lists are there, and the page offers no link to one it keeps itself.
    assert_eq!(
        (&c["picked"], &c["listsKept"]),
        (&json!(false), &json!(false)),
        "{c}"
    );
    let list = (b.place.root())
        .join(c["target"].as_str().unwrap())
        .join("not-copied.csv");
    let got = std::fs::read_to_string(&list).unwrap_or_else(|e| panic!("{list:?}: {e} {c}"));
    assert!(
        got.lines()
            .any(|l| l.contains("Apps/tool.bin") && l.contains(words)),
        "{got} {c}"
    );
    let one = format!("place=drive:{k}&rel={}", hex_of(b"Apps/tool.bin"));
    for more in ["", "&what=1", "&download=1"] {
        let r = b.server.get(&format!("/api/view?{one}{more}"), &b.owner);
        assert_ne!(r.code, 200, "{more}");
        assert!(text(&r).contains("compressed by macOS"), "{}", text(&r));
    }
    let r = b.post(
        "/api/zip",
        json!({"things": [{"place": format!("drive:{k}"), "rel": hex_of(b"Apps")}]}),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let zip = b.server.get(
        &format!("/api/zip/{}", r.json()["token"].as_str().unwrap()),
        &b.owner,
    );
    let body = text(&zip);
    assert!(body.contains("Files compressed by macOS"), "no word of it");
    assert_eq!(body.matches("tool.bin").count(), 1, "named only");
}

#[test]
fn an_online_only_file_is_named_and_never_read_as_its_zeros() {
    let b = bench(1, with_online);
    b.place.put("Photos/zeros.bin", &[0u8; 100_000]);
    b.server.scan(&b.owner);
    let mut p = part("sdi", "SER1", &b.drives[0], "ntfs");
    b.plug(&[p.clone()]);
    let docs = format!(
        "/api/place/list?place=drive:{}&rel={}",
        b.key("sdi"),
        hex_of(b"Docs")
    );
    let note = |name: &str| {
        let l = b.server.get(&docs, &b.owner).json();
        let rows = l["rows"].as_array().unwrap().clone();
        let row = rows.into_iter().find(|r| r["name"] == name).unwrap();
        row["note"].as_str().unwrap_or("").to_string()
    };
    assert_eq!(note("cloud.docx"), "online only, not on this drive");
    assert_eq!(note("recall.docx"), "online only, not on this drive");
    assert_eq!(note("here.docx"), "");
    // Scan: not in the Archive, not new, not empty; counted by itself.
    let s = b.scan("sdi");
    assert_eq!(s["online"], 2, "{s}");
    assert_eq!(
        (&s["haveFiles"], &s["newFiles"]),
        (&json!(2), &json!(1)),
        "{s}"
    );
    no_claim(&s);
    assert_eq!(note("cloud.docx"), "online only, not on this drive");
    // Copy: the real one arrives, the others are named as not copied.
    let c = b.copy("sdi");
    assert_eq!(c["copied"], 1, "{c}");
    let said = c["message"].as_str().unwrap();
    assert!(said.contains("2 files are online only"), "{said}");
    assert_eq!(b.in_archive("here.docx").len(), 1);
    assert!(b.in_archive("cloud.docx").is_empty() && b.in_archive("recall.docx").is_empty());
    let list = &b.in_archive("not-copied.csv")[0];
    let list = String::from_utf8_lossy(list);
    assert!(
        list.contains("Docs/cloud.docx,\"online only, not on this drive\"")
            && list.contains("Docs/recall.docx"),
        "{list}"
    );
    // All that is left on the drive is online only: still no word that all is in the Archive.
    no_claim(&b.scan("sdi"));
    // Preview, download and zip: said in words, never the zeros.
    let k = b.key("sdi");
    let one = format!("place=drive:{k}&rel={}", hex_of(b"Docs/cloud.docx"));
    for path in [
        format!("/api/view?{one}"),
        format!("/api/view?{one}&download=1"),
    ] {
        let r = b.server.get(&path, &b.owner);
        assert_ne!(r.code, 200, "{path}");
        assert!(text(&r).contains("online only"), "{}", text(&r));
    }
    // A zip has the others and names what it left out; it never holds the zeros.
    let r = b.post(
        "/api/zip",
        json!({"things": [{"place": format!("drive:{k}"), "rel": hex_of(b"Docs")}]}),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let zip = b.server.get(
        &format!("/api/zip/{}", r.json()["token"].as_str().unwrap()),
        &b.owner,
    );
    assert_eq!(zip.code, 200);
    let at = b.place.dir.path().join("out.zip");
    std::fs::write(&at, &zip.body).unwrap();
    let out = std::process::Command::new("python3")
        .args(["-I", "-c", "import sys,zipfile\nz=zipfile.ZipFile(sys.argv[1])\nfor i in z.infolist(): print(i.filename, i.file_size)\nfor i in z.infolist():\n  if i.filename.endswith('.txt'): print(z.read(i).decode())"])
        .arg(&at)
        .output()
        .unwrap();
    let inside = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(inside.contains("here.docx 4000"), "{inside}");
    assert!(
        !inside.contains("cloud.docx 100000") && !inside.contains("recall.docx 5000"),
        "{inside}"
    );
    assert!(
        inside.contains("cloud.docx") && inside.contains("online only"),
        "{inside}"
    );
    // Changes: not moved, copied, renamed or put in the drive's Safe Bin, alone or in a folder.
    p["state"] = json!("mounted-rw");
    b.plug(&[p]);
    let k = b.key("sdi");
    let on = |rel: &str| json!({"place": format!("drive:{k}"), "rel": hex_of(rel.as_bytes())});
    for rel in ["Docs/cloud.docx", "Docs"] {
        let r = b.post(
            "/api/cleanup/plan",
            json!({"ask": {"kind": "things", "things": [on(rel)]}, "days": 30}),
        );
        assert_ne!(r.code, 200, "{}", text(&r));
        assert!(text(&r).contains("online only"), "{rel}: {}", text(&r));
        for (action, to) in [
            ("move", json!({"place": "archive", "id": "d1"})),
            ("move", on("DCIM")),
        ] {
            let r = b.post(
                "/api/files/plan",
                json!({"action": action, "things": [on(rel)], "to": to}),
            );
            assert_ne!(r.code, 200, "{}", text(&r));
            assert!(text(&r).contains("online only"), "{rel}: {}", text(&r));
        }
    }
    let r = b.post(
        "/api/files/plan",
        json!({"action": "rename", "things": [on("Docs/cloud.docx")], "name": hex_of(b"c.docx")}),
    );
    assert_ne!(r.code, 200, "{}", text(&r));
    assert!(text(&r).contains("online only"), "{}", text(&r));
    // A copy inside the drive takes the real file and names the others as left out.
    let r = b.post(
        "/api/files/plan",
        json!({"action": "copy", "things": [on("Docs")], "to": on("DCIM")}),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let plan = r.json();
    let r = b.post(
        "/api/files/run",
        json!({"id": plan["id"], "confirm": plan["button"]}),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let row = |id: &Value| -> (String, String) {
        b.db()
            .query_row(
                "SELECT state, coalesce(message,'')||coalesce(result,'') FROM file_jobs WHERE id=?1",
                [id.as_i64().unwrap()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    };
    let mut end = row(&plan["id"]);
    for _ in 0..200 {
        if matches!(end.0.as_str(), "done" | "failed" | "stopped") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        end = row(&plan["id"]);
    }
    let copied = b.drives[0].join("DCIM/Docs");
    assert!(copied.join("here.docx").exists(), "{end:?}");
    assert!(!copied.join("cloud.docx").exists() && !copied.join("recall.docx").exists());
    assert!(end.1.contains("2 things were left out"), "{end:?}");
    // The job's list names each with the reason.
    let list = text(
        &b.server
            .get(&format!("/api/files/jobs/{}?lists=1", plan["id"]), &b.owner),
    );
    assert!(
        list.contains("cloud.docx") && list.contains("recall.docx") && list.contains("online only"),
        "{list}"
    );
    assert!(b.drives[0].join("Docs/cloud.docx").exists());
}

#[test]
fn a_mark_that_cannot_be_told_is_not_readable() {
    let b = bench(1, |_, d| {
        all_known(0, d);
        // A tag Windows alone understands, on a file with nothing of it on the disk.
        let odd = d.join("odd.bin");
        std::fs::File::create(&odd)
            .unwrap()
            .set_len(50_000)
            .unwrap();
        attributes(&odd, 0x0620);
        // An ordinary sparse file has no tag: it is read as it is.
        let sparse = d.join("sparse.bin");
        std::fs::File::create(&sparse)
            .unwrap()
            .set_len(40_000)
            .unwrap();
        attributes(&sparse, 0x0220);
    });
    b.plug(&[part("sdi", "SER1", &b.drives[0], "ntfs")]);
    let s = b.scan("sdi");
    assert_eq!((&s["unread"], &s["online"]), (&json!(1), &json!(0)), "{s}");
    assert_eq!(s["notRead"], json!(["odd.bin"]), "{s}");
    no_claim(&s);
    let c = b.copy("sdi");
    assert_eq!(b.in_archive("odd.bin").len(), 0, "{c}");
    assert_eq!(b.in_archive("sparse.bin"), vec![vec![0u8; 40_000]]);
}

#[test]
fn a_folder_that_is_online_only_is_named_too() {
    let b = bench(1, |_, d| {
        all_known(0, d);
        std::fs::create_dir_all(d.join("Team")).unwrap();
        attributes(&d.join("Team"), 0x0004_0410);
    });
    b.plug(&[part("sdi", "SER1", &b.drives[0], "ntfs")]);
    let s = b.scan("sdi");
    assert_eq!(s["online"], 1, "{s}");
    no_claim(&s);
}

// ---- Ruling 6: what Delete now and Empty say ----

#[test]
fn delete_now_and_empty_say_that_no_other_copy_was_checked() {
    let b = bench(1, all_known);
    let mut p = part("sdi", "SER1", &b.drives[0], "exfat");
    p["state"] = json!("mounted-rw");
    b.plug(&[p]);
    let k = b.key("sdi");
    let r = b.post(
        "/api/cleanup/plan",
        json!({"ask": {"kind": "things", "things": [{"place": format!("drive:{k}"), "rel": hex_of(b"DCIM/a.jpg")}]}, "days": 30}),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let plan = r.json();
    let mut run = json!({"plan": plan["id"], "confirm": plan["button"]});
    if plan["typed"] == true {
        run["typed"] = json!("MOVE");
    }
    let r = b.post("/api/cleanup/run", run);
    assert_eq!(r.code, 200, "{}", text(&r));
    let (mut row, mut mark) = (Value::Null, Value::Null);
    for _ in 0..200 {
        let bins = b.server.get("/api/safebin", &b.owner).json();
        if let Some(found) = bins["drives"][0]["rows"].get(0) {
            row = found.clone();
            mark = bins["drives"][0]["mark"].clone();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let words = b
        .server
        .get(
            &format!(
                "/api/safebin/delete-words/{}/{}?place=bin:{k}",
                row["batch"].as_str().unwrap(),
                row["n"]
            ),
            &b.owner,
        )
        .json();
    let no_check = "TidyDrive did not check whether another copy";
    assert!(
        words["warning"].as_str().unwrap().contains(no_check),
        "{words}"
    );
    let r = b.post(
        "/api/safebin/empty-shown",
        json!({"place": format!("bin:{k}"), "typed": "", "mark": mark, "shown": [{"batch": row["batch"], "items": [[row["n"], row["n"]]]}]}),
    );
    assert_ne!(r.code, 200);
    assert!(text(&r).contains(no_check), "{}", text(&r));
}

impl Bench {
    /// The ejected drives of the list, once there are `n`.
    fn wait_ejected(&self, who: &str, n: usize) -> Value {
        for _ in 0..100 {
            let e = self.server.get("/api/drives", who).json()["ejected"].clone();
            if e.as_array().is_some_and(|e| e.len() == n) {
                return e;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("not {n} ejected drives");
    }
}

/// "Connect again": an ejected drive that is still in its port is asked for through the helper, by
/// the owner and family, with a History line; never by a viewer, and never one the list lacks.
#[test]
fn an_ejected_drive_still_in_its_port_is_connected_again() {
    let b = bench(1, |_, d| put_on(d, "a.jpg", b"aaaa"));
    let family = b.server.person(&b.owner, "Asha", "family", &["Photos"]);
    let viewer = b.server.person(&b.owner, "Neha", "viewer", &[]);
    assert_eq!(
        b.server.get("/api/drives", &b.owner).json()["ejected"],
        json!([])
    );
    *b.helper.ejected.lock().unwrap() = vec![
        json!({"id": "2-1/0:0:0", "disk": "sdx-S", "label": "Test Backup", "vendor": "V", "model": "M", "size": 1}),
        json!({"id": "2-1/0:0:1", "disk": "sdy-S", "label": "", "vendor": "Test", "model": "Model", "size": 1}),
        json!({"id": "2-2/0:0:0", "disk": "sdz", "label": "Quiet", "vendor": "", "model": "", "size": 1, "silent": true}),
    ];
    // The list is kept for a moment, for all who look.
    let list = b.wait_ejected(&viewer, 3);
    let names: Vec<_> = (list.as_array().unwrap().iter())
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Test Backup", "Test Model", "Quiet"]);
    let ask = |who: &str, id: &str| {
        (b.server).post("/api/drives/reconnect", who, &json!({"id": id}).to_string())
    };
    assert_eq!(ask(&viewer, "2-1/0:0:0").code, 403);
    for wrong in ["sdx-S", "sdi-SER1", "", "../x"] {
        assert_eq!(ask(&b.owner, wrong).code, 409, "{wrong}");
    }
    let asked = || {
        let all = b.helper.asked.lock().unwrap();
        all.iter().filter(|a| a["op"] == "reconnect").count()
    };
    assert_eq!(asked(), 0);
    let r = ask(&b.owner, "2-1/0:0:0");
    assert_eq!((r.code, asked()), (200, 1), "{}", text(&r));
    assert!(text(&r).contains("Test Backup is connected again."));
    assert_eq!(ask(&family, "2-1/0:0:1").code, 200);
    let r = ask(&b.owner, "2-2/0:0:0");
    assert_eq!(r.code, 409);
    assert!(
        text(&r).contains("Unplug it and plug it in again"),
        "{}",
        text(&r)
    );
    b.wait_ejected(&b.owner, 1);
    let history = b.server.get("/api/history", &b.owner).json().to_string();
    assert!(history.contains("Test Backup is connected again."));
    assert!(!history.contains("Quiet is connected"));
}
