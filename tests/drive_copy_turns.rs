//! Copy to Archive when things change under it: a file filled after the list was made, an error
//! after the part-file was made, ticks that bring nothing, a drive changed while TidyDrive was
//! stopped, and two drives of one name. The drives are plain folders the test build calls mounts
//! of their own. Made-up names only (file 13).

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

struct Bench {
    place: Place,
    drives: Vec<PathBuf>,
    server: Server,
    owner: String,
    path: PathBuf,
    port: u16,
    helper: FakeDrives,
}

fn up(port: u16) {
    let end = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn mounts(drives: &[PathBuf]) -> (&'static str, String) {
    let all: Vec<String> = drives.iter().map(|d| d.display().to_string()).collect();
    ("TIDYDRIVE_FAKE_MOUNT", all.join("|"))
}

/// The program with `n` drives, all named "Test Drive", each with its own numbers. `fill` puts
/// what the Archive holds (None) and what each drive holds. The Archive is scanned.
fn bench(
    n: usize,
    env: &[(&'static str, &str)],
    fill: impl Fn(&Place, Option<(usize, &Path)>),
) -> Bench {
    let place = Place::new();
    fill(&place, None);
    let top = place.dir.path().join("drives");
    let drives: Vec<PathBuf> = (0..n).map(|i| top.join(format!("Drive {i}"))).collect();
    let mut listed = Vec::new();
    for (i, d) in drives.iter().enumerate() {
        std::fs::create_dir_all(d).unwrap();
        fill(&place, Some((i, d)));
        let mut p = test_part(d, "mounted-ro", "exfat");
        p["id"] = json!(format!("sd{i}-SER{i}/sd{i}1"));
        p["uuid"] = json!(format!("7E57D71{i}"));
        listed.push(
            json!({"id": format!("sd{i}-SER{i}"), "model": "Test Model", "vendor": "Test",
            "size": 64_000_000_000i64, "health": {"state": "good", "text": "Healthy"},
            "can_eject": true, "parts": [p]}),
        );
    }
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, Vec::new());
    *helper.drives.lock().unwrap() = Value::Array(listed);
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
    let mut all = vec![mounts(&drives)];
    all.extend(env.iter().map(|(k, v)| (*k, v.to_string())));
    let server = launch(&path, port, &all);
    up(port);
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        drives,
        server,
        owner,
        path,
        port,
        helper,
    }
}

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

impl Bench {
    fn part(&self, i: usize) -> Value {
        self.server.get("/api/drives", &self.owner).json()["drives"][i]["parts"][0].clone()
    }
    fn post(&self, path: &str, body: Value) -> Reply {
        self.server.post(path, &self.owner, &body.to_string())
    }
    fn plan(&self, i: usize, more: Value) -> Value {
        let mut body = json!({"part": self.part(i)["key"]});
        for (k, v) in more.as_object().unwrap() {
            body[k] = v.clone();
        }
        let r = self.post("/api/drives/plan", body);
        assert_eq!(r.code, 200, "{}", text(&r));
        r.json()
    }
    fn press(&self, plan: &Value) -> Value {
        let r = self.post("/api/drives/copy", json!({"id": plan["id"]}));
        assert_eq!(r.code, 200, "{}", text(&r));
        r.json()
    }
    fn wait(&self, plan: &Value) -> Value {
        wait_copy(&self.server, &self.owner, plan["id"].as_i64().unwrap())
    }
    fn job(&self, plan: &Value) -> Value {
        self.server
            .get(&format!("/api/drives/copy/{}", plan["id"]), &self.owner)
            .json()
    }
    fn db(&self) -> rusqlite::Connection {
        let db =
            rusqlite::Connection::open(self.place.dir.path().join("data/tidydrive.db")).unwrap();
        db.busy_timeout(Duration::from_secs(20)).unwrap();
        db
    }
}

/// DRIVES-5: a file that was empty when the drive was listed, and that a program filled before
/// its turn came, is copied. It was called empty by the old list, and left out in silence.
#[test]
fn a_file_empty_when_listed_and_full_at_its_turn_is_copied() {
    // The first file is in the Archive already: the copy waits 4 s as it makes sure of that.
    let b = bench(
        1,
        &[("TIDYDRIVE_SLOW", "proof_claim:4000")],
        |place, drive| match drive {
            None => {
                place.put("Photos/a.jpg", &noise(1, 5000));
            }
            Some((_, d)) => {
                put_on(d, "a.jpg", &noise(1, 5000));
                put_on(d, "filled.txt", b"");
                put_on(d, "still empty.txt", b"");
            }
        },
    );
    let plan = b.plan(0, json!({}));
    b.press(&plan);
    let end = Instant::now() + Duration::from_secs(20);
    while b.job(&plan)["step"] != "copy" {
        assert!(Instant::now() < end, "the drive was not listed");
        std::thread::sleep(Duration::from_millis(20));
    }
    put_on(&b.drives[0], "filled.txt", &noise(7, 3000));
    assert_eq!(
        b.job(&plan)["state"],
        "running",
        "NOT RUN: the copy was too quick"
    );
    let job = b.wait(&plan);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["copied"], 1, "{job}");
    assert_eq!(job["copiedBytes"], 3000, "{job}");
    let into = b.place.root().join(job["target"].as_str().unwrap());
    assert_eq!(
        std::fs::read(into.join("filled.txt")).unwrap(),
        noise(7, 3000)
    );
    let empty: Vec<Vec<u8>> = b
        .db()
        .prepare("SELECT rel FROM drive_files WHERE state='empty'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(empty, [b"still empty.txt".to_vec()]);
}

/// DRIVES-6: an error after a file was copied into its part-file, as its name is looked for in the
/// Archive's folder, takes the part-file away. It stayed among the person's files for good, as
/// soon as another file followed.
#[test]
fn an_error_after_the_part_file_was_made_leaves_none() {
    use std::os::unix::fs::PermissionsExt;
    let b = bench(1, &[], |place, drive| match drive {
        None => {
            place.put("Photos/p.jpg", &noise(1, 1000));
            place.put("Photos/Cam/old.jpg", &noise(2, 1100));
        }
        Some((_, d)) => {
            put_on(d, "Cam/a.jpg", &noise(5, 2000));
            put_on(d, "Cam/b.jpg", &noise(6, 2100));
            put_on(d, "z.jpg", &noise(7, 2200));
        }
    });
    let photos = tidydrive::db::dir_at(&b.db(), 1, b"Photos")
        .unwrap()
        .unwrap();
    let plan = b.plan(0, json!({"into": {"dir": photos, "new": []}}));
    // The folder opens, but no name in it can be looked at.
    let cam = b.place.root().join("Photos/Cam");
    std::fs::set_permissions(&cam, std::fs::Permissions::from_mode(0o600)).unwrap();
    let looks = std::fs::metadata(cam.join("old.jpg")).is_ok();
    b.press(&plan);
    let job = b.wait(&plan);
    std::fs::set_permissions(&cam, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        !looks,
        "NOT RUN: a folder of mode 600 can be looked into here (root?)"
    );
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["copied"], 1, "{job}");
    assert_eq!(job["failed"], 2, "{job}");
    let names: Vec<String> = files_below(&b.place.root().join("Photos"))
        .iter()
        .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert!(
        names.iter().all(|n| !n.starts_with(".tidydrive-part-")),
        "a part-file stays: {names:?}"
    );
    assert_eq!(names.len(), 3, "{names:?}");
}

fn hexs(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| hex_of(n.as_bytes())).collect()
}

/// A folder closed to reading; it must be opened again for the test to clean up. Fails when it
/// can be read all the same (root), as then nothing is shown.
fn close(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert!(
        std::fs::read_dir(dir).is_err(),
        "NOT RUN: a folder of mode 000 can be read here (root?)"
    );
}
fn open(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// DRIVES-3: ticks below a folder that cannot be read, and a tick of something that is gone, are
/// named and said. The copy ended "done", with a row for neither.
#[test]
fn ticks_that_brought_nothing_are_named_and_said() {
    let b = bench(1, &[], |place, drive| match drive {
        None => {
            place.put("Photos/p.jpg", &noise(1, 1000));
        }
        Some((_, d)) => {
            put_on(d, "Here/a.jpg", &noise(5, 2000));
            put_on(d, "Here/not ticked.jpg", &noise(6, 2100));
            put_on(d, "Old/Deep/x.jpg", &noise(7, 2200));
            put_on(d, "Gone/b.jpg", &noise(8, 2300));
        }
    });
    let ticks = ["Here/a.jpg", "Old/Deep/x.jpg", "Gone/b.jpg"];
    let plan = b.plan(0, json!({"pick": {"include": hexs(&ticks)}}));
    std::fs::remove_file(b.drives[0].join("Gone/b.jpg")).unwrap();
    close(&b.drives[0].join("Old"));
    b.press(&plan);
    let job = b.wait(&plan);
    open(&b.drives[0].join("Old"));
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["copied"], 1, "{job}");
    assert_eq!(job["notCopied"], true, "{job}");
    let into = b.place.root().join(job["target"].as_str().unwrap());
    let not = std::fs::read_to_string(into.join("not-copied.csv")).unwrap_or_default();
    assert!(not.contains("Old,could not be read; not copied"), "{not}");
    assert!(not.contains("Old/Deep/x.jpg,"), "{not}");
    assert!(not.contains("Gone/b.jpg,"), "{not}");
    assert!(!not.contains("Here"), "{not}");
    let said = job["message"].as_str().unwrap();
    assert!(
        said.contains("1 folder or name on the drive could not be read; not copied."),
        "{said}"
    );
    assert!(
        said.contains("Nothing to copy was found for 1 thing you ticked: Gone/b.jpg."),
        "{said}"
    );
    assert!(
        said.contains("1 thing you ticked is in a folder that could not be read, so not copied: Old/Deep/x.jpg."),
        "{said}"
    );
}

/// DRIVES-3: when nothing ticked was found at all, no word sounds as if all was there.
#[test]
fn a_copy_of_ticks_that_are_all_gone_does_not_sound_whole() {
    let b = bench(1, &[], |place, drive| match drive {
        None => {
            place.put("Photos/p.jpg", &noise(1, 1000));
        }
        Some((_, d)) => {
            put_on(d, "Gone/b.jpg", &noise(8, 2300));
            put_on(d, "other.jpg", &noise(1, 1000));
        }
    });
    let plan = b.plan(0, json!({"pick": {"include": hexs(&["Gone"])}}));
    std::fs::remove_file(b.drives[0].join("Gone/b.jpg")).unwrap();
    b.press(&plan);
    let job = b.wait(&plan);
    let said = job["message"].as_str().unwrap();
    assert!(
        said.contains("nothing to copy was found in what you ticked"),
        "{job}"
    );
    assert!(said.contains("you ticked: Gone."), "{job}");
    assert!(!said.contains("already in the Archive"), "{job}");
    assert_eq!(job["notCopied"], true, "{job}");
}

/// DRIVES-3, at the Plan: after a scan that could not read a folder, a choice that holds
/// something below it is not said to be in the Archive; nor is a tick the scan never saw.
#[test]
fn a_plan_of_ticks_the_scan_could_not_read_makes_no_claim() {
    let b = bench(1, &[], |place, drive| match drive {
        None => {
            place.put("Photos/a.jpg", &noise(1, 5000));
        }
        Some((_, d)) => {
            put_on(d, "Here/a.jpg", &noise(1, 5000));
            put_on(d, "Old/Deep/x.jpg", &noise(7, 2200));
        }
    });
    close(&b.drives[0].join("Old"));
    let r = b.post("/api/drives/scan", json!({"part": b.part(0)["key"]}));
    assert_eq!(r.code, 200, "{}", text(&r));
    let scan = wait_scan(&b.server, &b.owner);
    open(&b.drives[0].join("Old"));
    assert_eq!(scan["unread"], 1, "{scan}");
    let all_there = b.plan(0, json!({"pick": {"include": hexs(&["Here"])}}));
    assert!(
        all_there["problem"]
            .as_str()
            .is_some_and(|p| p.contains("was in the Archive")),
        "NOT RUN: the claim is not made where it is true: {all_there}"
    );
    let below = b.plan(0, json!({"pick": {"include": hexs(&["Here", "Old/Deep"])}}));
    assert_eq!(below["problem"], Value::Null, "{below}");
    assert_eq!(below["unread"], 1, "{below}");
    assert_eq!(
        below["files"], 0,
        "an unread folder is no new file: {below}"
    );
    put_on(&b.drives[0], "New/later.jpg", &noise(9, 2400));
    let newer = b.plan(0, json!({"pick": {"include": hexs(&["Here", "New"])}}));
    assert_eq!(newer["problem"], Value::Null, "{newer}");
    assert!(
        newer["lines"]
            .to_string()
            .contains("1 thing you ticked was not in the last check: New"),
        "{newer}"
    );
    b.press(&newer);
    let job = b.wait(&newer);
    assert_eq!(job["copied"], 1, "{job}");
}

impl Bench {
    /// Waits until the failpoint stopped the program dead.
    fn wait_cut(&mut self) {
        let end = Instant::now() + Duration::from_secs(30);
        while self.server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the failpoint was not reached");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn start_again(&mut self) {
        self.server = launch(&self.path, self.port, &[mounts(&self.drives)]);
        up(self.port);
        self.owner = self.server.login();
    }
    /// The states of the job's own list, by name.
    fn states(&self, plan: &Value) -> Vec<(String, String)> {
        self.db()
            .prepare(
                "SELECT rel,state FROM drive_files
                  WHERE scan=(SELECT own_scan FROM drive_copies WHERE id=?1) ORDER BY rel",
            )
            .unwrap()
            .query_map([plan["id"].as_i64().unwrap()], |r| {
                let rel: Vec<u8> = r.get(0)?;
                Ok((String::from_utf8(rel).unwrap(), r.get(1)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

/// A copy cut dead as "c.bin" is about to get its name: "a.bin" is written down as copied (the
/// match of "b.bin" takes longer than the time between two saves).
fn cut_copy() -> (Bench, Value) {
    let mut b = bench(
        1,
        &[
            ("TIDYDRIVE_FAILPOINT", "drive_copy_rename:2"),
            ("TIDYDRIVE_SLOW", "proof_claim:1500"),
        ],
        |place, drive| match drive {
            None => {
                place.put("Photos/b.jpg", &noise(2, 5000));
            }
            Some((_, d)) => {
                put_on(d, "a.bin", &noise(11, 1001));
                put_on(d, "b.bin", &noise(2, 5000));
                put_on(d, "c.bin", &noise(13, 1003));
            }
        },
    );
    // The files the Archive has are left out: these tests are of that way.
    let plan = b.plan(0, json!({"names": false}));
    b.press(&plan);
    b.wait_cut();
    let was = |n: &str, s: &str| (n.to_string(), s.to_string());
    assert_eq!(
        b.states(&plan),
        [
            was("a.bin", "copied"),
            was("b.bin", "have"),
            was("c.bin", "listed")
        ],
        "NOT RUN: the cut did not come where it should"
    );
    (b, plan)
}

/// DRIVES-1: files that came to the drive, or changed on it, while TidyDrive was stopped are
/// copied when the copy goes on. It went on with its old list and called the drive all copied.
#[test]
fn a_copy_that_goes_on_after_a_restart_lists_the_drive_again() {
    let (mut b, plan) = cut_copy();
    // The same size, another content and time; and a new file.
    put_on(&b.drives[0], "a.bin", &noise(21, 1001));
    put_on(&b.drives[0], "New/n.bin", &noise(22, 1500));
    b.start_again();
    let job = b.wait(&plan);
    assert_eq!(job["state"], "done", "{job}");
    let into = b.place.root().join(job["target"].as_str().unwrap());
    let read = |n: &str| std::fs::read(into.join(n)).ok();
    assert_eq!(read("New/n.bin"), Some(noise(22, 1500)), "{job}");
    assert_eq!(read("a.bin"), Some(noise(11, 1001)), "the first copy stays");
    assert_eq!(read("a (2).bin"), Some(noise(21, 1001)), "{job}");
    assert_eq!(read("c.bin"), Some(noise(13, 1003)));
    assert_eq!(job["copied"], 4, "{job}");
    assert_eq!(job["skipped"], 1, "{job}");
    assert_eq!(job["files"], 4, "{job}");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("1 file was copied before TidyDrive was started again"),
        "{job}"
    );
    // Every file of the drive is in the Archive by the list, and none waits beside it.
    assert!(
        b.states(&plan)
            .iter()
            .all(|(_, s)| s == "copied" || s == "have"),
        "{:?}",
        b.states(&plan)
    );
    let aside: i64 = b
        .db()
        .query_row("SELECT count(*) FROM drive_files WHERE scan<0", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(aside, 0);
}

/// What did not change is not copied again and not counted twice; a file that is gone from the
/// drive leaves the list, and its copy stays and is said.
#[test]
fn listing_again_keeps_what_is_unchanged_and_says_what_is_gone() {
    let (mut b, plan) = cut_copy();
    b.start_again();
    let job = b.wait(&plan);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        (&job["copied"], &job["skipped"]),
        (&json!(2), &json!(1)),
        "{job}"
    );
    assert!(
        !job["message"].as_str().unwrap().contains("started again"),
        "{job}"
    );
    let into = b.place.root().join(job["target"].as_str().unwrap());
    assert!(!into.join("a (2).bin").exists());

    let (mut b, plan) = cut_copy();
    std::fs::remove_file(b.drives[0].join("a.bin")).unwrap();
    b.start_again();
    let job = b.wait(&plan);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        (&job["copied"], &job["files"]),
        (&json!(2), &json!(2)),
        "{job}"
    );
    let into = b.place.root().join(job["target"].as_str().unwrap());
    assert_eq!(std::fs::read(into.join("a.bin")).unwrap(), noise(11, 1001));
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("1 file was copied before TidyDrive was started again"),
        "{job}"
    );
    assert!(b.states(&plan).iter().all(|(n, _)| n != "a.bin"));
}

/// Two drives named "Test Drive", with a file of the same name and one of their own each.
fn two_of_one_name() -> Bench {
    bench(2, &[], |place, drive| match drive {
        None => {
            place.put("Photos/p.jpg", &noise(1, 1000));
        }
        Some((i, d)) => {
            put_on(d, "same name.jpg", &noise(30 + i as u64, 2000 + i));
            put_on(d, &format!("only {i}.jpg"), &noise(40 + i as u64, 3000 + i));
        }
    })
}

/// The names of the files in a folder of the Archive, without the lists.
fn names_in(b: &Bench, target: &str) -> Vec<String> {
    let mut names: Vec<String> = files_below(&b.place.root().join(target))
        .iter()
        .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
        .filter(|n| !n.ends_with(".csv"))
        .collect();
    names.sort();
    names
}

const OTHER_FOLDER: &str = "The folder named in the Plan was taken by then";

/// Two drives with the same file, copied one right after the other: what the first copy brought
/// has no findings yet, and the second drive's folder shows it as a second name all the same. It
/// was left out, with the words that the Archive has no file with this content.
#[test]
fn a_second_drive_right_after_the_first_gets_second_names_of_what_that_one_brought() {
    use std::os::unix::fs::MetadataExt;
    let b = bench(
        2,
        &[("TIDYDRIVE_SLOW", "pass_findings:10000")],
        |_, drive| {
            if let Some((_, d)) = drive {
                put_on(d, "same.jpg", &noise(1, 5000));
            }
        },
    );
    let first = b.plan(0, json!({}));
    b.press(&first);
    let job1 = b.wait(&first);
    assert_eq!(
        (&job1["state"], &job1["copied"]),
        (&json!("done"), &json!(1))
    );
    let second = b.plan(1, json!({}));
    b.press(&second);
    let job2 = b.wait(&second);
    let added: i64 = b
        .db()
        .query_row("SELECT count(*) FROM files WHERE status='added'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(added > 0, "NOT RUN: the findings were worked out already");
    assert_eq!(
        (&job2["state"], &job2["copied"], &job2["linked"]),
        (&json!("done"), &json!(0), &json!(1)),
        "{job2}"
    );
    let ino = |job: &Value| {
        let at = b.place.root().join(job["target"].as_str().unwrap());
        std::fs::metadata(at.join("same.jpg")).unwrap().ino()
    };
    assert_eq!(ino(&job1), ino(&job2));
}

/// DRIVES-10: two drives of one name, both planned before either is copied, get a folder each.
/// Both Plans named the same new folder, and the second copy went into the first one's.
#[test]
fn two_drives_of_one_name_planned_together_get_a_folder_each() {
    let b = two_of_one_name();
    let (first, second) = (b.plan(0, json!({})), b.plan(1, json!({})));
    let named = first["target"].as_str().unwrap().to_string();
    assert_eq!(
        second["target"],
        json!(named),
        "NOT RUN: the Plans name two folders"
    );
    let (one, two) = (b.press(&first), b.press(&second));
    let (job1, job2) = (b.wait(&first), b.wait(&second));
    assert_eq!(
        (&job1["state"], &job2["state"]),
        (&json!("done"), &json!("done")),
        "{job1} {job2}"
    );
    assert_eq!(job1["target"], json!(named), "{job1}");
    let other = format!("{named} (2)");
    assert_eq!(job2["target"], json!(other), "{job2}");
    assert_eq!(names_in(&b, &named), ["only 0.jpg", "same name.jpg"]);
    assert_eq!(names_in(&b, &other), ["only 1.jpg", "same name.jpg"]);
    // Said at the press and at the end, for that one only.
    assert_eq!(
        (&one["target"], &one["otherFolder"]),
        (&json!(named), &json!(false))
    );
    assert_eq!(
        (&two["target"], &two["otherFolder"]),
        (&json!(other), &json!(true))
    );
    assert!(
        !job1["message"].as_str().unwrap().contains(OTHER_FOLDER),
        "{job1}"
    );
    assert!(
        job2["message"].as_str().unwrap().contains(OTHER_FOLDER),
        "{job2}"
    );
}

/// DRIVES-10: the same when the folder came between the press and the start of the job, and when
/// a person made it after the Plan: what is in it stays alone.
#[test]
fn a_folder_that_came_after_the_plan_is_not_taken_for_the_copys_own() {
    let b = two_of_one_name();
    let plan = b.plan(0, json!({}));
    let named = plan["target"].as_str().unwrap().to_string();
    b.place.put(&format!("{named}/mine.txt"), b"a person's own");
    b.press(&plan);
    let job = b.wait(&plan);
    assert_eq!(job["target"], json!(format!("{named} (2)")), "{job}");
    assert_eq!(names_in(&b, &named), ["mine.txt"]);

    // Pressed, but not begun as TidyDrive was stopped (its row says so); the folder comes then.
    let mut b = two_of_one_name();
    let plan = b.plan(0, json!({}));
    let named = plan["target"].as_str().unwrap().to_string();
    b.server.child.kill().unwrap();
    b.server.child.wait().unwrap();
    let id = plan["id"].as_i64().unwrap();
    let set = b
        .db()
        .execute("UPDATE drive_copies SET state='waiting' WHERE id=?1", [id]);
    assert_eq!(set.unwrap(), 1);
    b.place.put(&format!("{named}/mine.txt"), b"a person's own");
    b.start_again();
    let job = b.wait(&plan);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["target"], json!(format!("{named} (2)")), "{job}");
    assert_eq!(names_in(&b, &named), ["mine.txt"]);
    assert!(
        job["message"].as_str().unwrap().contains(OTHER_FOLDER),
        "{job}"
    );
    let kept: i64 = b
        .db()
        .query_row(
            "SELECT count(*) FROM settings WHERE key LIKE 'drive_copy_other_folder:%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, 0);
}

/// Review S4: what was done before the stop is looked at in the Archive again. A copy that was
/// deleted or written over while TidyDrive was stopped is made again, and so is a file the
/// Archive had and has no more; the drive was called all in the Archive without them.
#[test]
fn a_copy_gone_from_the_archive_during_the_stop_is_made_again() {
    for what in ["deleted", "written over", "the archive's own"] {
        let (mut b, plan) = cut_copy();
        let into = b.place.root().join(plan["target"].as_str().unwrap());
        let (at, held) = match what {
            "deleted" => {
                std::fs::remove_file(into.join("a.bin")).unwrap();
                ("a.bin", noise(11, 1001))
            }
            // The same size, by another program.
            "written over" => {
                std::fs::write(into.join("a.bin"), noise(77, 1001)).unwrap();
                ("a (2).bin", noise(11, 1001))
            }
            _ => {
                std::fs::remove_file(b.place.root().join("Photos/b.jpg")).unwrap();
                ("b.bin", noise(2, 5000))
            }
        };
        b.start_again();
        let job = b.wait(&plan);
        assert_eq!(job["state"], "done", "{what}: {job}");
        assert_eq!(
            std::fs::read(into.join(at)).ok(),
            Some(held),
            "{what}: {job}"
        );
        if what == "written over" {
            assert_eq!(std::fs::read(into.join("a.bin")).unwrap(), noise(77, 1001));
        }
        assert_eq!(std::fs::read(into.join("c.bin")).unwrap(), noise(13, 1003));
    }
}

/// Review S3: a file renamed on the drive while TidyDrive was stopped is found by its content
/// among what the copy brought before: it is not copied twice, and no room is asked for it.
#[test]
fn a_file_renamed_on_the_drive_during_the_stop_is_not_copied_twice() {
    let (mut b, plan) = cut_copy();
    std::fs::rename(b.drives[0].join("a.bin"), b.drives[0].join("d.bin")).unwrap();
    // Room for "c.bin" (1003 bytes) beside the 1 GB kept free, not for "d.bin" (1001) too.
    let free = ("TIDYDRIVE_FAKE_FREE", ((1i64 << 30) + 1500).to_string());
    b.server = launch(&b.path, b.port, &[mounts(&b.drives), free]);
    up(b.port);
    b.owner = b.server.login();
    let job = b.wait(&plan);
    assert_eq!(job["state"], "done", "{job}");
    let into = plan["target"].as_str().unwrap();
    assert_eq!(names_in(&b, into), ["a.bin", "c.bin"], "{job}");
    assert_eq!(
        (&job["copied"], &job["skipped"]),
        (&json!(2), &json!(2)),
        "{job}"
    );
}

/// Review R2: the same when the rights of the copy in the Archive were changed in the stop too:
/// that says nothing of what it holds, and it stays in the list of copied files.
#[test]
fn a_renamed_file_whose_copy_got_other_rights_is_not_copied_twice() {
    use std::os::unix::fs::PermissionsExt;
    let (mut b, plan) = cut_copy();
    let into = plan["target"].as_str().unwrap();
    let copy = b.place.root().join(into).join("a.bin");
    let mode = std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777;
    let other = std::fs::Permissions::from_mode(mode ^ 0o040);
    std::fs::set_permissions(&copy, other).unwrap();
    std::fs::rename(b.drives[0].join("a.bin"), b.drives[0].join("d.bin")).unwrap();
    b.start_again();
    let job = b.wait(&plan);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(names_in(&b, into), ["a.bin", "c.bin"], "{job}");
    assert_eq!(
        (&job["copied"], &job["skipped"]),
        (&json!(2), &json!(2)),
        "{job}"
    );
    let csv = std::fs::read_to_string(b.place.root().join(into).join("copied.csv")).unwrap();
    let first = csv.lines().find(|r| r.starts_with("a.bin,1001,"));
    assert!(
        first.is_some_and(|r| r.contains("the original changed since")),
        "{csv}"
    );
}

/// Review S2: copied.csv has every file the copy brought, also one whose original changed while
/// TidyDrive was stopped, with a word that says so.
#[test]
fn the_list_of_copied_files_has_those_whose_originals_changed() {
    let (mut b, plan) = cut_copy();
    put_on(&b.drives[0], "a.bin", &noise(21, 1001));
    b.start_again();
    let job = b.wait(&plan);
    let into = job["target"].as_str().unwrap();
    let csv = std::fs::read_to_string(b.place.root().join(into).join("copied.csv")).unwrap();
    let rows: Vec<&str> = csv.lines().skip(1).collect();
    assert_eq!(json!(rows.len()), job["copied"], "{csv}");
    let of = |bytes: &[u8], name: &str| {
        let start = format!("a.bin,1001,{},{into}/{name},", blake3::hash(bytes).to_hex());
        rows.iter().find(|r| r.starts_with(&start)).copied()
    };
    assert_eq!(
        of(&noise(21, 1001), "a (2).bin").map(|r| r.ends_with(',')),
        Some(true),
        "{csv}"
    );
    let first = of(&noise(11, 1001), "a.bin").unwrap_or_else(|| panic!("not listed: {csv}"));
    assert!(first.contains("the original changed since"), "{csv}");
}

/// Review S1: a copy that was begun but had made no folder yet when TidyDrive was stopped does
/// not take a folder that came meanwhile for its own: it lay beside a person's files, and an
/// equal one of them was renamed and counted as copied.
#[test]
fn a_copy_cut_before_its_folder_was_made_never_takes_one_that_came() {
    use std::os::unix::fs::MetadataExt;
    let mut b = two_of_one_name();
    let plan = b.plan(0, json!({}));
    let named = plan["target"].as_str().unwrap().to_string();
    b.server.child.kill().unwrap();
    b.server.child.wait().unwrap();
    // As a cut in the listing leaves the row.
    let set = b.db().execute(
        "UPDATE drive_copies SET state='running', step='list', started=created WHERE id=?1",
        [plan["id"].as_i64().unwrap()],
    );
    assert_eq!(set.unwrap(), 1);
    b.place.put(&format!("{named}/mine.txt"), b"a person's own");
    b.place
        .put(&format!("{named}/same name.jpg"), &noise(30, 2000));
    let mine = b.place.root().join(&named).join("same name.jpg");
    let facts = |p: &Path| {
        let m = std::fs::metadata(p).unwrap();
        (m.ino(), m.ctime(), m.ctime_nsec())
    };
    let was = facts(&mine);
    b.start_again();
    let job = b.wait(&plan);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["target"], json!(format!("{named} (2)")), "{job}");
    assert_eq!(names_in(&b, &named), ["mine.txt", "same name.jpg"]);
    assert_eq!(facts(&mine), was, "the person's file was touched");
    // (The equal file may be found in the Archive by then: it is copied, or left out.)
    let got = names_in(&b, &format!("{named} (2)"));
    assert!(got.contains(&"only 0.jpg".to_string()), "{got:?}");
}

/// Review S1 (b): the same when the folder comes while the copy runs, before its first file
/// arrives; also when the first thing to arrive is a second name.
#[test]
fn a_folder_that_comes_while_the_copy_runs_is_never_taken_for_its_own() {
    for names in [false, true] {
        // The first file is in the Archive: the copy waits 4 s as it makes sure of that.
        let b = bench(
            1,
            &[("TIDYDRIVE_SLOW", "proof_claim:4000")],
            |place, drive| match drive {
                None => {
                    place.put("Photos/a.jpg", &noise(1, 5000));
                    // Of one size, so that the scan reads both: a second name is made only of a
                    // file whose fingerprint the index has.
                    place.put("Photos/other.jpg", &noise(2, 5000));
                }
                Some((_, d)) => {
                    put_on(d, "a.jpg", &noise(1, 5000));
                    put_on(d, "z.jpg", &noise(3, 5100));
                }
            },
        );
        let plan = b.plan(0, json!({"names": names}));
        let named = plan["target"].as_str().unwrap().to_string();
        b.press(&plan);
        let end = Instant::now() + Duration::from_secs(20);
        while b.job(&plan)["step"] != "copy" {
            assert!(Instant::now() < end, "the drive was not listed");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !b.place.root().join(&named).exists(),
            "NOT RUN: the copy made its folder already"
        );
        b.place.put(&format!("{named}/mine.txt"), b"a person's own");
        let job = b.wait(&plan);
        assert_eq!(job["state"], "done", "{job}");
        assert_eq!(names_in(&b, &named), ["mine.txt"], "names: {names}: {job}");
        let other = format!("{named} (2)");
        assert_eq!(job["target"], json!(other), "names: {names}: {job}");
        let want: &[&str] = if names {
            &["a.jpg", "z.jpg"]
        } else {
            &["z.jpg"]
        };
        assert_eq!(names_in(&b, &other), want, "names: {names}: {job}");
        assert!(
            job["message"].as_str().unwrap().contains(OTHER_FOLDER),
            "{job}"
        );
    }
}

/// Review R1: a folder that comes as the last file is looked at, on a drive that brings nothing,
/// gets no lists and is not said to be the copy's. The lists are on the page when no folder was
/// made, and in the copy's own folder when second names were put in one.
#[test]
fn a_folder_that_comes_at_the_last_file_gets_no_lists() {
    for names in [false, true] {
        a_folder_that_comes_at_the_last_file(names);
    }
}

fn a_folder_that_comes_at_the_last_file(names: bool) {
    // The only file is in the Archive: the copy waits 4 s as it makes sure of that.
    let b = bench(
        1,
        &[("TIDYDRIVE_SLOW", "proof_claim:4000")],
        |place, drive| match drive {
            None => {
                place.put("Photos/a.jpg", &noise(1, 5000));
            }
            Some((_, d)) => {
                put_on(d, "a.jpg", &noise(1, 5000));
            }
        },
    );
    let plan = b.plan(0, json!({"names": names}));
    let named = plan["target"].as_str().unwrap().to_string();
    b.press(&plan);
    let end = Instant::now() + Duration::from_secs(20);
    while b.job(&plan)["step"] != "copy" {
        assert!(Instant::now() < end, "the drive was not listed");
        std::thread::sleep(Duration::from_millis(20));
    }
    // The look for the folder before the file is past, and the wait is on.
    std::thread::sleep(Duration::from_millis(1000));
    b.place.put(&format!("{named}/mine.txt"), b"a person's own");
    assert_eq!(
        b.job(&plan)["state"],
        "running",
        "NOT RUN: the copy was too quick"
    );
    let job = b.wait(&plan);
    assert_eq!(job["state"], "done", "{job}");
    let there: Vec<String> = std::fs::read_dir(b.place.root().join(&named))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(there, ["mine.txt"], "{job}");
    let said = job["message"].as_str().unwrap();
    if names {
        let other = format!("{named} (2)");
        assert_eq!(job["target"], json!(other), "{job}");
        assert_eq!(names_in(&b, &other), ["a.jpg"], "{job}");
        let list = b.place.root().join(&other).join("linked.csv");
        let list = std::fs::read_to_string(list).expect("the lists are in the copy's folder");
        assert!(list.contains("a.jpg"), "{list}");
        assert_eq!(job["listsKept"], false, "{job}");
        assert!(said.contains(OTHER_FOLDER), "{said}");
        return;
    }
    assert_eq!(job["listsKept"], true, "{job}");
    assert!(said.contains("so no folder was made"), "{said}");
}

/// Review N1: a ticked folder that is there but empty is not said to be gone.
#[test]
fn an_empty_folder_that_was_ticked_is_said_to_be_empty_or_gone() {
    let b = bench(1, &[], |place, drive| match drive {
        None => {
            place.put("Photos/p.jpg", &noise(1, 1000));
        }
        Some((_, d)) => {
            put_on(d, "Here/a.jpg", &noise(5, 2000));
            std::fs::create_dir_all(d.join("Empty")).unwrap();
        }
    });
    let plan = b.plan(0, json!({"pick": {"include": hexs(&["Here", "Empty"])}}));
    b.press(&plan);
    let job = b.wait(&plan);
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("you ticked: Empty. It may be empty, or not there any more."),
        "{job}"
    );
}

/// Review N2: after files were done a second time, no "Decided by" that counts them twice.
#[test]
fn how_files_were_decided_never_adds_up_to_more_than_the_files() {
    let (mut b, plan) = cut_copy();
    put_on(&b.drives[0], "a.bin", &noise(21, 1001));
    b.start_again();
    let job = b.wait(&plan);
    assert_eq!(job["state"], "done", "{job}");
    let by: i64 = ["size", "quick", "full"]
        .iter()
        .map(|k| job["by"][k].as_i64().unwrap())
        .sum();
    assert!(by <= 3, "three files on the drive: {job}");
}

/// Review N3: a copy that went into another folder than its Plan named, and was stopped, says it.
#[test]
fn a_stopped_copy_says_that_its_folder_is_another_one() {
    let b = bench(
        1,
        &[("TIDYDRIVE_SLOW", "proof_claim:4000")],
        |place, drive| match drive {
            None => {
                place.put("Photos/b.jpg", &noise(1, 5000));
            }
            Some((_, d)) => {
                put_on(d, "a.jpg", &noise(3, 5100));
                put_on(d, "b.jpg", &noise(1, 5000));
                put_on(d, "c.jpg", &noise(4, 5200));
            }
        },
    );
    let plan = b.plan(0, json!({}));
    let named = plan["target"].as_str().unwrap().to_string();
    b.place.put(&format!("{named}/mine.txt"), b"a person's own");
    b.press(&plan);
    let first = b.place.root().join(format!("{named} (2)/a.jpg"));
    let end = Instant::now() + Duration::from_secs(20);
    while !first.exists() {
        assert!(Instant::now() < end, "the first file did not arrive");
        std::thread::sleep(Duration::from_millis(20));
    }
    let r = b.post("/api/drives/stop", json!({"part": b.part(0)["key"]}));
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = b.wait(&plan);
    assert_eq!(job["state"], "stopped", "NOT RUN: it was too quick: {job}");
    assert!(
        job["message"].as_str().unwrap().contains(OTHER_FOLDER),
        "{job}"
    );
}

/// Review N5: a list that was being made beside the old one does not stay when the copy ends
/// with an error (here: the drive is not there any more).
#[test]
fn no_half_made_list_stays_when_the_copy_fails() {
    let (mut b, plan) = cut_copy();
    b.db()
        .execute(
            "INSERT INTO drive_files(scan,n,rel,size,mtime_ns,state) VALUES(-1,0,x'61',1,1,'listed')",
            [],
        )
        .unwrap();
    *b.helper.drives.lock().unwrap() = json!([]);
    b.start_again();
    let job = b.wait(&plan);
    assert_eq!(job["state"], "failed", "{job}");
    let aside: i64 = b
        .db()
        .query_row("SELECT count(*) FROM drive_files WHERE scan<0", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(aside, 0, "{job}");
}
