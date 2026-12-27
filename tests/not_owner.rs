//! A program that is not the owner of the files (12, section DH): the kernel answers the question
//! whether another program has a file open for writing only to the file's owner. Where an original
//! leaves its place because it was copied (a merge, a move between a drive and the Archive), it
//! then stays, and the words say why. A copy and a plain rename take nothing away that is not
//! kept, so they go on.
//!
//! The gate runs as an ordinary user, who cannot give files away: there a failpoint of the test
//! build answers as for a file of another user. Run as root with
//! `TIDYDRIVE_TEST_USERS=<user>:<other>` (two spare numbers) the same tests are real: the files
//! belong to `other`, everybody may write to them and to their folders, and the program runs as
//! `user` with no rights of root:
//!
//!   TIDYDRIVE_TEST_USERS=61200:61201 cargo test --features testing --test not_owner

mod common;
#[path = "common/drives.rs"]
mod drive_kit;
#[path = "common/server.rs"]
mod running;

use common::*;
use drive_kit::*;
use running::*;
use serde_json::{Value, json};
use std::os::unix::fs::{PermissionsExt, chown};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const KEY: &str = "7e57d71e_fde44e5888ba";
/// The words of a file that stays because another user owns it.
const WHY: &str = "another user owns it, so TidyDrive's user cannot tell whether another program is writing to it";

struct Bench {
    place: Place,
    drive: PathBuf,
    server: Server,
    owner: String,
    _helper: FakeDrives,
}

/// The two users of a real run, when asked for.
fn users() -> Option<(u32, u32)> {
    let both = std::env::var("TIDYDRIVE_TEST_USERS").ok()?;
    let (user, other) = both.split_once(':').expect("<user>:<other>");
    Some((user.parse().unwrap(), other.parse().unwrap()))
}

/// Gives everything at and below `at` to `uid`, with `more` added to its mode.
fn give(at: &Path, uid: u32, more: u32) {
    chown(at, Some(uid), Some(uid)).unwrap();
    let mode = at.metadata().unwrap().permissions().mode() | more;
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode)).unwrap();
    if at.is_dir() {
        for e in std::fs::read_dir(at).unwrap() {
            give(&e.unwrap().path(), uid, more);
        }
    }
}

/// The program on `path`, as a user who owns none of the files.
fn launch_not_owner(place: &Place, path: &PathBuf, port: u16, drive: &Path) -> Server {
    let fake = drive.display().to_string();
    let Some((user, other)) = users() else {
        let env = [
            ("TIDYDRIVE_FAKE_MOUNT", fake),
            ("TIDYDRIVE_FAILSTEP", "lease_not_owner:1+".to_string()),
        ];
        return launch(path, port, &env);
    };
    let top = place.dir.path();
    std::fs::set_permissions(top, std::fs::Permissions::from_mode(0o755)).unwrap();
    give(&place.root(), other, 0o666);
    give(drive.parent().unwrap(), other, 0o666);
    give(&top.join("data"), user, 0);
    give(&top.join("drives.sock"), user, 0);
    give(path, user, 0);
    let log = path.with_extension("log");
    let ids = [format!("--reuid={user}"), format!("--regid={user}")];
    let child = Command::new("setpriv")
        .args(ids)
        .args(["--clear-groups", "--inh-caps=-all", "--bounding-set=-all"])
        .args(["--no-new-privs", env!("CARGO_BIN_EXE_tidydrive")])
        .args(["serve", "--config"])
        .arg(path)
        .env("TIDYDRIVE_FAKE_MOUNT", fake)
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    Server { child, port, log }
}

fn bench() -> Bench {
    let place = Place::new();
    place.put("Keep/x.txt", &noise(1, 1000));
    for i in 0..3 {
        place.put(&format!("Other/f{i}.bin"), &noise(100 + i, 2000));
    }
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    put_on(&drive, "Cam/a.jpg", &noise(70, 5000));
    put_on(&drive, "Cam/Roll/1.jpg", &noise(71, 2000));
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-rw", "ext4")]);
    let port = free_port();
    let (path, _config) = config_file(
        &place,
        "data",
        port,
        "",
        &format!(
            "[safety]\nsnapshots='off'\nowner_name='Sam'\n[drives]\nsocket='{}'\nroot='{}'\n",
            socket.display(),
            drives.display()
        ),
    );
    let server = launch_not_owner(&place, &path, port, &drive);
    let end = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        let log = std::fs::read_to_string(&server.log).unwrap();
        assert!(Instant::now() < end, "{log}");
        std::thread::sleep(Duration::from_millis(50));
    }
    if let Some((user, _)) = users() {
        let status = format!("/proc/{}/status", server.child.id());
        let status = std::fs::read_to_string(status).unwrap();
        assert!(
            status.contains(&format!("Uid:\t{user}\t{user}")),
            "{status}"
        );
        assert!(status.contains("CapEff:\t0000000000000000"), "{status}");
    }
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        drive,
        server,
        owner,
        _helper: helper,
    }
}

fn on_drive(rel: &str) -> Value {
    json!({"place": format!("drive:{KEY}"), "rel": hex_of(rel.as_bytes())})
}

fn in_archive(rel: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(rel.as_bytes())})
}

impl Bench {
    fn ask(&self, path: &str, body: &Value) -> Value {
        let r = self.server.post(path, &self.owner, &body.to_string());
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
        r.json()
    }

    fn end_of(&self, path: &str) -> Value {
        self.server.wait_for(&self.owner, path, |j| {
            matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
        })
    }

    /// Plans and presses a file action, and waits for its job when it is one.
    fn act(&self, req: Value) -> Value {
        let plan = self.ask("/api/files/plan", &req);
        let run = json!({"id": plan["id"], "confirm": plan["button"]});
        let out = self.ask("/api/files/run", &run);
        match out["job"].as_i64() {
            Some(id) => self.end_of(&format!("/api/files/jobs/{id}")),
            None => out,
        }
    }

    /// The one line of a move across, which must say that the originals stayed, and why.
    fn moved_across(&self) -> String {
        let history = self.server.get("/api/history", &self.owner).json();
        let line = (history["lines"].as_array().unwrap().iter())
            .find(|l| l["kind"] == "moved_across")
            .expect("a moved_across line");
        let text = line["text"].as_str().unwrap().to_string();
        let stayed = "The originals stayed where they were";
        assert!(text.contains(stayed), "{text}");
        assert!(text.contains(WHY), "{text}");
        text
    }

    fn dir(&self, name: &str) -> i64 {
        let tree = self.server.get("/api/tree/0", &self.owner).json();
        (tree["children"].as_array().unwrap().iter())
            .find(|c| c["name"] == name)
            .and_then(|c| c["id"].as_i64())
            .unwrap_or_else(|| panic!("no {name} in {tree}"))
    }

    fn has(&self, path: &str) -> Vec<u8> {
        std::fs::read(self.place.root().join(path)).unwrap_or_default()
    }

    fn drive_has(&self, path: &str) -> Vec<u8> {
        std::fs::read(self.drive.join(path)).unwrap_or_default()
    }
}

#[test]
fn a_merge_leaves_the_originals_of_another_owner_where_they_are() {
    let b = bench();
    let ask = json!({"kind": "merge", "dir": b.dir("Keep"), "other": b.dir("Other"), "days": 30});
    let plan = b.ask("/api/copy/plan", &ask);
    let run = json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
    b.ask("/api/copy/run", &run);
    let job = b.end_of(&format!("/api/copy/jobs/{}", plan["id"]));
    assert_eq!(job["state"], "done", "{job}");
    for i in 0..3 {
        assert_eq!(b.has(&format!("Other/f{i}.bin")), noise(100 + i, 2000));
        assert_eq!(b.has(&format!("Keep/f{i}.bin")), noise(100 + i, 2000));
    }
    let text = job["message"].as_str().unwrap();
    assert!(text.contains("stayed in Other"), "{text}");
    assert!(text.contains("but no file of Other went"), "{text}");
    assert!(text.contains(WHY), "{text}");
}

#[test]
fn a_move_to_a_drive_leaves_the_originals_of_another_owner_where_they_are() {
    let b = bench();
    let things = [in_archive("Other"), in_archive("Keep")];
    let job = b.act(json!({"action": "move", "things": things, "to": on_drive("Cam")}));
    assert_eq!(job["state"], "done", "{job}");
    for i in 0..3 {
        assert_eq!(b.has(&format!("Other/f{i}.bin")), noise(100 + i, 2000));
        assert_eq!(
            b.drive_has(&format!("Cam/Other/f{i}.bin")),
            noise(100 + i, 2000)
        );
    }
    assert_eq!(b.has("Keep/x.txt"), noise(1, 1000));
    b.moved_across();
}

#[test]
fn a_move_from_a_drive_leaves_the_originals_of_another_owner_where_they_are() {
    let b = bench();
    let things = [on_drive("Cam/a.jpg"), on_drive("Cam/Roll")];
    let job = b.act(json!({"action": "move", "things": things, "to": in_archive("Keep")}));
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(b.drive_has("Cam/a.jpg"), noise(70, 5000));
    assert_eq!(b.drive_has("Cam/Roll/1.jpg"), noise(71, 2000));
    assert_eq!(b.has("Keep/a.jpg"), noise(70, 5000));
    b.moved_across();
}

#[test]
fn a_copy_and_a_plain_rename_of_files_of_another_owner_go_on() {
    let b = bench();
    let copy = json!({"action": "copy", "things": [in_archive("Other")], "to": in_archive("Keep")});
    let job = b.act(copy);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(b.has("Keep/Other/f0.bin"), noise(100, 2000));
    b.act(
        json!({"action": "move", "things": [in_archive("Other/f1.bin")],
                 "to": in_archive("Keep")}),
    );
    assert_eq!(b.has("Keep/f1.bin"), noise(101, 2000));
    assert!(!b.place.root().join("Other/f1.bin").exists());
}

/// A delete that moved nothing says so, on a drive too, and why.
#[test]
fn a_delete_of_files_of_another_owner_says_that_nothing_was_moved() {
    let b = bench();
    for thing in [on_drive("Cam/a.jpg"), in_archive("Other")] {
        let ask = json!({"ask": {"kind": "things", "things": [thing]}, "days": 30});
        let plan = b.ask("/api/cleanup/plan", &ask);
        let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
        let out = b.ask("/api/cleanup/run", &run);
        let text = match out["job"].as_i64() {
            Some(id) => b.end_of(&format!("/api/files/jobs/{id}"))["message"].clone(),
            None => out["text"].clone(),
        };
        let text = text.as_str().unwrap();
        assert!(text.starts_with("Nothing was moved"), "{text}");
        assert!(text.contains(WHY), "{text}");
    }
    assert_eq!(b.drive_has("Cam/a.jpg"), noise(70, 5000));
    assert_eq!(b.has("Other/f0.bin"), noise(100, 2000));
}
