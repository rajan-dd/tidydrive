//! Copy to Archive without a Scan: each drive file is read at most once, a copy the Archive has
//! already is taken away again, fingerprints from a Scan are used, the Archive must have room
//! for the worst case, part-files from a cut are cleaned and never indexed, and a Scan writes
//! nothing anywhere.

mod common;
#[path = "common/drives.rs"]
mod drive_kit;
#[path = "common/server.rs"]
mod running;

use common::*;
use drive_kit::*;
use running::*;
use serde_json::{Value, json};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use tidydrive::config::Config;

const KEY: &str = "7e57d71e7e57d71e_fde44e5888ba";

struct Bench {
    place: Place,
    drive: PathBuf,
    server: Server,
    config: Config,
    owner: String,
    path: PathBuf,
    port: u16,
    /// What the server is told about the drive's folder (see `DriveFolder`).
    mount: Vec<(&'static str, String)>,
    _helper: FakeHelper,
}

/// The drive's folder below the place for drives. A test drive is a plain folder on the same
/// file system as the place for drives, which TidyDrive refuses as "nothing mounted there"; a
/// test build is told to take this one folder as a mount (TIDYDRIVE_FAKE_MOUNT).
enum DriveFolder {
    /// Taken as a mount.
    FakeMount,
    /// Not taken as a mount: an empty mount folder, as when the drive is gone.
    Bare,
    /// A symlink to a folder beside it, taken as a mount all the same.
    Symlink,
}

/// An Archive, one drive and a running server; `env` goes to the server (a test build reads
/// TIDYDRIVE_FAKE_FREE). The Archive is scanned before the drive is touched.
fn bench(
    archive: &[(&str, Vec<u8>)],
    on_drive: &[(&str, Vec<u8>)],
    used: i64,
    env: &[(&str, String)],
) -> Bench {
    bench_with(archive, on_drive, used, env, DriveFolder::FakeMount)
}

fn bench_with(
    archive: &[(&str, Vec<u8>)],
    on_drive: &[(&str, Vec<u8>)],
    used: i64,
    env: &[(&str, String)],
    folder: DriveFolder,
) -> Bench {
    bench_of(archive, on_drive, used, env, folder, "ntfs")
}

fn bench_of(
    archive: &[(&str, Vec<u8>)],
    on_drive: &[(&str, Vec<u8>)],
    used: i64,
    env: &[(&str, String)],
    folder: DriveFolder,
    fstype: &'static str,
) -> Bench {
    let place = Place::new();
    for (rel, content) in archive {
        place.put(rel, content);
    }
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Old Drive (7E57D71E)");
    let real = match folder {
        DriveFolder::Symlink => {
            let real = drives.join("real (7E57D71E)");
            std::fs::create_dir_all(&real).unwrap();
            std::os::unix::fs::symlink(&real, &drive).unwrap();
            real
        }
        _ => {
            std::fs::create_dir_all(&drive).unwrap();
            drive.clone()
        }
    };
    for (rel, content) in on_drive {
        put_on(&real, rel, content);
    }
    let mount = match folder {
        DriveFolder::Bare => Vec::new(),
        _ => vec![("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())],
    };
    let socket = place.dir.path().join("drives.sock");
    let helper = helper_saying_of(&socket, &drive, used, fstype);
    let port = free_port();
    let (path, config) = config_file(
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
    let mut all: Vec<(&str, String)> = env.to_vec();
    all.extend(mount.iter().cloned());
    let server = launch(&path, port, &all);
    up(port);
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        drive,
        server,
        config,
        owner,
        path,
        port,
        mount,
        _helper: helper,
    }
}

impl Bench {
    fn key(&self) -> String {
        json!({"part": KEY}).to_string()
    }
    fn plan(&self) -> Value {
        let plan = self
            .server
            .post("/api/drives/plan", &self.owner, &left_out(&self.key()));
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        plan.json()
    }
    /// Plan, press Copy, wait for the end, then for the Archive scan that follows.
    fn copy(&self) -> (Value, PathBuf) {
        let plan = self.plan();
        assert_eq!(plan["problem"], Value::Null, "{plan}");
        let id = plan["id"].as_i64().unwrap();
        let go = self.server.post(
            "/api/drives/copy",
            &self.owner,
            &json!({"id": id}).to_string(),
        );
        assert_eq!(go.code, 200, "{}", String::from_utf8_lossy(&go.body));
        let job = wait_copy(&self.server, &self.owner, id);
        self.server
            .wait_for(&self.owner, "/api/progress", |p| p["state"] == "done");
        let into = self.place.root().join(plan["target"].as_str().unwrap());
        (job, into)
    }
    fn scan_drive(&self) -> Value {
        assert_eq!(
            self.server
                .post("/api/drives/scan", &self.owner, &self.key())
                .code,
            200
        );
        wait_scan(&self.server, &self.owner)
    }
    fn index(&self) -> rusqlite::Connection {
        tidydrive::db::open(&self.config.db_path()).unwrap()
    }
}

fn up(port: u16) {
    let end = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn set_time(path: &Path, when: SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(when)
        .unwrap();
}

fn no_part_files(dir: &Path) -> bool {
    files_below(dir)
        .iter()
        .all(|(p, _)| !p.to_string_lossy().contains(".tidydrive-part-"))
}

#[test]
fn without_a_scan_each_file_is_read_once_and_only_new_ones_are_kept() {
    let b = bench(
        &[
            ("Photos/beach.jpg", noise(1, 4000)),
            ("Docs/tax.pdf", noise(2, 3000)),
        ],
        &[
            // A size the Archive does not have: new without any comparing.
            ("Pictures/new.jpg", noise(3, 5000)),
            // The same size as beach.jpg and the same content: taken away again.
            ("Pictures/Holiday/beach copy.jpg", noise(1, 4000)),
            // The same size as tax.pdf, other content: kept, in its own folder.
            ("Papers/deep/not tax.pdf", noise(4, 3000)),
            // Twice on the drive: the second is found in what this copy brought in.
            ("Music/song.mp3", noise(5, 6000)),
            ("Music/Old/song (1).mp3", noise(5, 6000)),
            ("empty.txt", b"".to_vec()),
        ],
        100_000,
        &[],
    );
    let before = files_below(&b.drive);
    // No scan: Copy to Archive is offered straight away, sized by what the drive holds.
    let plan = b.plan();
    assert_eq!(plan["scanned"], false, "{plan}");
    assert_eq!(plan["need"], 100_000, "{plan}");
    let (job, into) = b.copy();
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["files"], 6, "{job}");
    assert_eq!(job["doneFiles"], 6, "{job}");
    assert_eq!(job["copied"], 3, "{job}");
    assert_eq!(job["skipped"], 2, "{job}");
    assert_eq!(job["failed"], 0, "{job}");
    assert_eq!(job["copiedBytes"], 5000 + 3000 + 6000, "{job}");
    // new.jpg and song.mp3 by size alone; the small same-size ones by a full fingerprint.
    assert_eq!(
        job["by"],
        json!({"size": 2, "quick": 0, "full": 3}),
        "{job}"
    );
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("Decided by: size alone 2 · quick check 0 · full fingerprint 3."),
        "{job}"
    );

    // Kept: the drive's layout, bytes and times.
    assert_eq!(
        std::fs::read(into.join("Pictures/new.jpg")).unwrap(),
        noise(3, 5000)
    );
    assert_eq!(
        std::fs::read(into.join("Papers/deep/not tax.pdf")).unwrap(),
        noise(4, 3000)
    );
    assert_eq!(
        std::fs::read(into.join("Music/song.mp3")).unwrap(),
        noise(5, 6000)
    );
    let t = |p: &Path| std::fs::metadata(p).unwrap().modified().unwrap();
    assert_eq!(
        t(&b.drive.join("Papers/deep/not tax.pdf")),
        t(&into.join("Papers/deep/not tax.pdf"))
    );
    // Taken away: no file, and no empty folder made for it.
    assert!(!into.join("Pictures/Holiday").exists());
    assert!(!into.join("Music/Old").exists());
    assert!(!into.join("empty.txt").exists());
    assert!(no_part_files(&b.place.root()));

    // The lists say where each skipped file's copy is.
    let skipped = std::fs::read_to_string(into.join("skipped.csv")).unwrap();
    assert!(
        skipped.contains("Pictures/Holiday/beach copy.jpg,4000,"),
        "{skipped}"
    );
    assert!(skipped.contains(",Photos/beach.jpg\n"), "{skipped}");
    let target = plan["target"].as_str().unwrap();
    assert!(
        skipped.contains(&format!(
            "Music/Old/song (1).mp3,6000,{},{target}/Music/song.mp3\n",
            blake3::hash(&noise(5, 6000)).to_hex()
        )),
        "{skipped}"
    );
    let copied = std::fs::read_to_string(into.join("copied.csv")).unwrap();
    assert_eq!(copied.lines().count(), 4, "{copied}");

    // The copy stands for a scan: Look inside works, and nothing is new now.
    let after = part_of(&b.server.get("/api/drives", &b.owner).json())["scan"].clone();
    assert_eq!(after["state"], "done", "{after}");
    assert_eq!(after["newFiles"], 0, "{after}");
    assert_eq!(after["haveFiles"], 5, "{after}");
    let pics = b
        .server
        .get(
            &format!("/api/drives/inside?part={KEY}&folder=Pictures"),
            &b.owner,
        )
        .json();
    assert_eq!(pics["files"][0]["state"], "have", "{pics}");
    assert!(
        b.plan()["problem"]
            .as_str()
            .unwrap()
            .contains("Nothing to copy")
    );
    // The drive is just as it was.
    assert_eq!(files_below(&b.drive), before);
}

#[test]
fn fingerprints_from_a_scan_are_used_so_a_known_duplicate_is_not_read_again() {
    let b = bench(
        &[
            ("Photos/a.jpg", noise(1, 4000)),
            ("Photos/b.jpg", noise(2, 4100)),
        ],
        &[
            ("a again.jpg", noise(1, 4000)),
            ("b again.jpg", noise(2, 4100)),
            ("c new.jpg", noise(3, 4200)),
            ("d again.jpg", noise(1, 4000)),
        ],
        100_000,
        &[],
    );
    let scan = b.scan_drive();
    assert_eq!(scan["haveFiles"], 3, "{scan}");
    assert_eq!(scan["newFiles"], 1, "{scan}");
    // All three are fingerprinted by the scan, and the fingerprints are kept.
    let kept: i64 = b
        .index()
        .query_row(
            "SELECT count(*) FROM drive_files WHERE hash IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, 3);
    // a again.jpg is just as the scan saw it: Copy to Archive trusts the scan's fingerprint.
    // d again.jpg changes on the drive but keeps its size and modified time (as VeraCrypt
    // does): its change time shows it, so it is read again and found to be new.
    let d = b.drive.join("d again.jpg");
    let when = std::fs::metadata(&d).unwrap().modified().unwrap();
    std::fs::write(&d, noise(7, 4000)).unwrap();
    set_time(&d, when);
    // b again.jpg changes with a new time: it is read, and found to be new.
    let bb = b.drive.join("b again.jpg");
    std::fs::write(&bb, noise(8, 4100)).unwrap();
    set_time(&bb, when + Duration::from_secs(60));

    let plan = b.plan();
    assert_eq!(plan["scanned"], true, "{plan}");
    let (job, into) = b.copy();
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["skipped"], 1, "{job}");
    assert_eq!(job["copied"], 3, "{job}");
    assert!(!into.join("a again.jpg").exists());
    assert!(into.join("c new.jpg").exists());
    assert_eq!(
        std::fs::read(into.join("b again.jpg")).unwrap(),
        noise(8, 4100)
    );
    assert_eq!(
        std::fs::read(into.join("d again.jpg")).unwrap(),
        noise(7, 4000)
    );
}

#[test]
fn the_archive_must_have_room_for_the_worst_case() {
    let gb = 1i64 << 30;
    // Room for 6,000 bytes and the 1 GB kept free, no more.
    let env = [("TIDYDRIVE_FAKE_FREE", (gb + 6000).to_string())];
    let b = bench(
        &[("Photos/a.jpg", noise(1, 4000))],
        &[("a again.jpg", noise(1, 4000)), ("new.jpg", noise(2, 5000))],
        9000,
        &env,
    );
    // Without a scan the whole drive (9,000 bytes) must fit: it does not.
    let plan = b.plan();
    assert_eq!(plan["enough"], false, "{plan}");
    assert!(
        plan["problem"].as_str().unwrap().contains("Scan it first"),
        "{plan}"
    );
    assert_eq!(
        b.server
            .post(
                "/api/drives/copy",
                &b.owner,
                &json!({"id": plan["id"]}).to_string()
            )
            .code,
        200,
        "the server checks again when the copy starts"
    );
    let job = wait_copy(&b.server, &b.owner, plan["id"].as_i64().unwrap());
    assert_eq!(job["state"], "failed", "{job}");
    assert!(
        job["message"].as_str().unwrap().contains("may need up to"),
        "{job}"
    );
    assert_eq!(job["copied"], 0, "{job}");
    // After a scan only the new 5,000 bytes count: now it fits, and the known duplicate is
    // left out of the worst case.
    b.scan_drive();
    let (job, into) = b.copy();
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["copied"], 1, "{job}");
    assert!(into.join("new.jpg").exists());
}

/// Linux drives are shown through a program, so the kernel calls them FUSE, as it does NTFS,
/// exFAT and Mac drives. What a scan found is still trusted for them, by the format the helper
/// names; for the others, and for a format nobody names, nothing is.
#[test]
fn what_a_scan_found_counts_on_a_linux_drive_shown_through_fuse() {
    for (fstype, fits) in [
        ("ext4", true),
        ("btrfs", true),
        ("squashfs", true),
        ("ntfs", false),
        ("exfat", false),
        ("", false),
    ] {
        let env = [
            ("TIDYDRIVE_FAKE_FREE", ((1i64 << 30) + 6000).to_string()),
            ("TIDYDRIVE_FAKE_FUSE", "1".to_string()),
        ];
        let b = bench_of(
            &[("Photos/a.jpg", noise(1, 4000))],
            &[("a again.jpg", noise(1, 4000)), ("new.jpg", noise(2, 5000))],
            9000,
            &env,
            DriveFolder::FakeMount,
            fstype,
        );
        b.scan_drive();
        let (job, into) = b.copy();
        if fits {
            assert_eq!(job["state"], "done", "{fstype}: {job}");
            assert_eq!(job["copied"], 1, "{fstype}: {job}");
            assert!(into.join("new.jpg").exists(), "{fstype}");
        } else {
            assert_eq!(job["state"], "failed", "{fstype}: {job}");
            assert!(
                job["message"].as_str().unwrap().contains("may need up to"),
                "{fstype}: {job}"
            );
        }
    }
}

#[test]
fn a_copy_that_may_not_fit_stops_before_it_copies_anything() {
    let gb = 1i64 << 30;
    // The helper says the drive holds little, so the Plan allows it; the files are bigger.
    let env = [("TIDYDRIVE_FAKE_FREE", (gb + 3000).to_string())];
    let b = bench(
        &[("a.txt", noise(1, 10))],
        &[("big.bin", noise(2, 8000))],
        100,
        &env,
    );
    let plan = b.plan();
    assert_eq!(plan["problem"], Value::Null, "{plan}");
    let (job, into) = b.copy();
    assert_eq!(job["state"], "failed", "{job}");
    assert!(
        job["message"].as_str().unwrap().contains("1 GB to spare"),
        "{job}"
    );
    assert!(!into.join("big.bin").exists());
    assert!(no_part_files(&b.place.root()));
}

#[test]
fn part_files_not_of_this_job_are_never_indexed_and_never_removed() {
    let b = bench(
        &[
            ("Photos/a.jpg", noise(1, 4000)),
            ("Drives/Old/2026-01-01/kept.jpg", noise(2, 3000)),
            // Named like part-files of an earlier copy. This job did not make them and has no
            // note of them, so they are not its to take away (ruling M2); its own part-file
            // left by a cut is taken away (a_copy_cut_by_a_crash_goes_on_after_the_restart...).
            ("Drives/Old/2026-01-01/.tidydrive-part-3-17", noise(3, 2500)),
            ("Drives/.tidydrive-part-copied.csv", b"half a list".to_vec()),
            // Somewhere else: passed by in scans, but not ours to take away.
            ("Photos/.tidydrive-part-x", noise(4, 2600)),
        ],
        &[("new.jpg", noise(5, 5000))],
        100_000,
        &[],
    );
    let part_rows = |conn: &rusqlite::Connection| -> i64 {
        conn.query_row(
            "SELECT count(*) FROM files WHERE name LIKE '.tidydrive-part-%'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(part_rows(&b.index()), 0, "scans pass part-files by");
    let total: i64 = b
        .index()
        .query_row("SELECT count(*) FROM files", [], |r| r.get(0))
        .unwrap();
    assert_eq!(total, 2, "only the two real files are indexed");
    // A new file beside a part-file: it is in the index once the pass has listed that folder.
    b.place.put("Drives/seen.txt", &noise(6, 2700));
    let (job, _) = b.copy();
    assert_eq!(job["state"], "done", "{job}");
    let root = b.place.root();
    assert_eq!(
        std::fs::read(root.join("Drives/Old/2026-01-01/.tidydrive-part-3-17")).unwrap(),
        noise(3, 2500)
    );
    assert_eq!(
        std::fs::read(root.join("Drives/.tidydrive-part-copied.csv")).unwrap(),
        b"half a list"
    );
    assert!(root.join("Drives/Old/2026-01-01/kept.jpg").exists());
    assert!(root.join("Photos/.tidydrive-part-x").exists());
    let end = Instant::now() + Duration::from_secs(60);
    while tidydrive::scan::owed::pass_due(&b.index()).unwrap() {
        assert!(Instant::now() < end, "the pass after the copy did not end");
        std::thread::sleep(Duration::from_millis(100));
    }
    let seen: i64 = b
        .index()
        .query_row(
            "SELECT count(*) FROM files WHERE name=CAST('seen.txt' AS BLOB)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(seen, 1, "the pass listed the folder of a part-file");
    assert_eq!(part_rows(&b.index()), 0, "a pass goes past part-files too");
}

#[test]
fn a_scan_writes_nothing_to_the_drive_or_the_archive() {
    let b = bench(
        &[
            ("Photos/a.jpg", noise(1, 4000)),
            ("Photos/b.jpg", noise(2, 3000)),
        ],
        &[
            ("a again.jpg", noise(1, 4000)),
            ("not b.jpg", noise(3, 3000)),
            ("new.jpg", noise(4, 5000)),
        ],
        100_000,
        &[],
    );
    let times = |dir: &Path| -> Vec<(PathBuf, SystemTime)> {
        files_below(dir)
            .into_iter()
            .map(|(p, _)| {
                let t = std::fs::metadata(&p).unwrap().modified().unwrap();
                (p, t)
            })
            .collect()
    };
    let drive_before = (files_below(&b.drive), times(&b.drive));
    let archive_before = (files_below(&b.place.root()), times(&b.place.root()));
    let scan = b.scan_drive();
    assert_eq!(scan["state"], "done", "{scan}");
    assert_eq!(scan["haveFiles"], 1, "{scan}");
    assert_eq!(scan["newFiles"], 2, "{scan}");
    assert_eq!((files_below(&b.drive), times(&b.drive)), drive_before);
    assert_eq!(
        (files_below(&b.place.root()), times(&b.place.root())),
        archive_before
    );
}

#[test]
fn a_copy_cut_by_a_crash_goes_on_after_the_restart_with_nothing_twice() {
    let mut b = bench(
        &[("Photos/a.jpg", noise(1, 4000))],
        &[
            ("a again.jpg", noise(1, 4000)),
            ("f1.bin", noise(11, 1001)),
            ("f2.bin", noise(12, 1002)),
            ("f3.bin", noise(13, 1003)),
            ("f4.bin", noise(14, 1004)),
            ("Copies/f2 again.bin", noise(12, 1002)),
        ],
        100_000,
        &[("TIDYDRIVE_FAILPOINT", "drive_copy_rename:3".into())],
    );
    let plan = b.plan();
    let id = plan["id"].as_i64().unwrap();
    assert_eq!(
        b.server
            .post("/api/drives/copy", &b.owner, &json!({"id": id}).to_string())
            .code,
        200
    );
    // The program stops dead as the third new file is about to get its name.
    let end = Instant::now() + Duration::from_secs(20);
    while b.server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    let into = b.place.root().join(plan["target"].as_str().unwrap());
    assert!(!no_part_files(&into), "a part-file is left by the cut");
    b.server = launch(&b.path, b.port, &b.mount);
    up(b.port);
    b.owner = b.server.login();
    let job = wait_copy(&b.server, &b.owner, id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["copied"], 4, "{job}");
    assert_eq!(job["skipped"], 2, "{job}");
    for i in 1..=4u64 {
        assert_eq!(
            std::fs::read(into.join(format!("f{i}.bin"))).unwrap(),
            noise(10 + i, 1000 + i as usize)
        );
    }
    let mut names: Vec<String> = files_below(&into)
        .iter()
        .map(|(p, _)| p.strip_prefix(&into).unwrap().display().to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "copied.csv",
            "f1.bin",
            "f2.bin",
            "f3.bin",
            "f4.bin",
            "skipped.csv"
        ]
    );
}

#[test]
fn big_files_are_told_apart_by_a_quick_check_before_a_full_read() {
    let kb = 1024;
    let big2 = noise(2, 300 * kb);
    // The first and last 64 KB of big2, other bytes between: only a full read tells them apart.
    let mut same_ends = big2.clone();
    same_ends[150 * kb] ^= 0xff;
    let b = bench(
        &[
            // Two of one size: the index keeps their quick fingerprints.
            ("Big/big1.bin", noise(1, 300 * kb)),
            ("Big/big2.bin", big2.clone()),
            // Alone at its size: the index has no quick fingerprint; one is made when needed.
            ("Big/alone.bin", noise(4, 400 * kb)),
        ],
        &[
            ("big1 again.bin", noise(1, 300 * kb)),
            ("big other.bin", noise(3, 300 * kb)),
            ("same ends.bin", same_ends.clone()),
            ("not alone.bin", noise(5, 400 * kb)),
        ],
        100_000_000,
        &[],
    );
    // The index made quick fingerprints for the pair; a drive file must match them as made here.
    let quick: i64 = b
        .index()
        .query_row(
            "SELECT count(*) FROM files WHERE partial_hash IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(quick, 2);
    let scan = b.scan_drive();
    assert_eq!(scan["haveFiles"], 1, "{scan}");
    assert_eq!(scan["newFiles"], 3, "{scan}");
    assert_eq!(
        scan["by"],
        json!({"size": 0, "quick": 2, "full": 2}),
        "{scan}"
    );
    // The copy after it: the scan's full fingerprints are used, and the two told apart by a
    // quick check get one again (a few parts read) and are copied while they are read.
    let (job, into) = b.copy();
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["copied"], 3, "{job}");
    assert_eq!(job["skipped"], 1, "{job}");
    assert_eq!(
        job["by"],
        json!({"size": 0, "quick": 2, "full": 2}),
        "{job}"
    );
    assert!(!into.join("big1 again.bin").exists());
    assert_eq!(
        std::fs::read(into.join("same ends.bin")).unwrap(),
        same_ends
    );
    assert_eq!(
        std::fs::read(into.join("not alone.bin")).unwrap(),
        noise(5, 400 * kb)
    );
    // The same drive copied with no scan: the same answer, decided the same way.
    let c = bench(
        &[
            ("Big/big1.bin", noise(1, 300 * kb)),
            ("Big/big2.bin", big2),
            ("Big/alone.bin", noise(4, 400 * kb)),
        ],
        &[
            ("big1 again.bin", noise(1, 300 * kb)),
            ("big other.bin", noise(3, 300 * kb)),
            ("same ends.bin", same_ends),
            ("not alone.bin", noise(5, 400 * kb)),
        ],
        100_000_000,
        &[],
    );
    let (job, _) = c.copy();
    assert_eq!(job["copied"], 3, "{job}");
    assert_eq!(job["skipped"], 1, "{job}");
    assert_eq!(
        job["by"],
        json!({"size": 0, "quick": 2, "full": 2}),
        "{job}"
    );
}

#[test]
fn drive_files_with_names_kept_for_tidydrive_are_listed_as_not_copied_and_never_removed() {
    let b = bench(
        &[("Photos/a.jpg", noise(1, 4000))],
        &[
            ("Notes/normal.txt", noise(2, 6000)),
            // Names that TidyDrive keeps for its own use in the Archive.
            ("Notes/.tidydrive-part-draft.txt", noise(3, 5000)),
            ("Notes/.tidydrive-part-drive-1-0", noise(4, 5100)),
            (".zfs/snap.txt", noise(5, 5200)),
            ("Old/.tidydrive-safebin/kept.txt", noise(6, 5300)),
        ],
        100_000,
        &[],
    );
    let before = files_below(&b.drive);
    let (job, into) = b.copy();
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["copied"], 1, "{job}");
    assert_eq!(job["failed"], 4, "{job}");
    assert_eq!(
        std::fs::read(into.join("Notes/normal.txt")).unwrap(),
        noise(2, 6000)
    );
    // None of them went into the Archive, under any name.
    let names: Vec<String> = files_below(&into)
        .iter()
        .map(|(p, _)| p.strip_prefix(&into).unwrap().display().to_string())
        .collect();
    assert_eq!(
        names,
        [
            "Notes/normal.txt",
            "copied.csv",
            "not-copied.csv",
            "skipped.csv"
        ],
        "{names:?}"
    );
    let copied = std::fs::read_to_string(into.join("copied.csv")).unwrap();
    assert_eq!(copied.lines().count(), 2, "{copied}");
    // Each is in not-copied.csv, with a plain reason.
    let not = std::fs::read_to_string(into.join("not-copied.csv")).unwrap();
    for rel in [
        "Notes/.tidydrive-part-draft.txt",
        "Notes/.tidydrive-part-drive-1-0",
        ".zfs/snap.txt",
        "Old/.tidydrive-safebin/kept.txt",
    ] {
        assert!(
            not.contains(&format!("{rel},its name is kept for TidyDrive's own use")),
            "{not}"
        );
    }
    // The drive is not called all in the Archive, and the next Plan still offers them.
    let after = part_of(&b.server.get("/api/drives", &b.owner).json())["scan"].clone();
    assert_eq!(after["newFiles"], 4, "{after}");
    assert_eq!(b.plan()["problem"], Value::Null);
    assert_eq!(files_below(&b.drive), before);
}

#[test]
fn a_copy_takes_away_only_its_own_part_files() {
    // A file in the Archive with a part-file's name, made by a person or an earlier copy: not
    // this job's, so it stays, both when the copy starts and when it ends.
    let b = bench(
        &[
            ("Photos/a.jpg", noise(1, 4000)),
            (
                "Drives/Old/2026-01-01/.tidydrive-part-drive-1-0",
                noise(2, 3000),
            ),
        ],
        &[("new.jpg", noise(5, 5000))],
        100_000,
        &[],
    );
    let (job, into) = b.copy();
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        std::fs::read(
            b.place
                .root()
                .join("Drives/Old/2026-01-01/.tidydrive-part-drive-1-0")
        )
        .unwrap(),
        noise(2, 3000)
    );
    assert!(no_part_files(&into));
}

/// Changes bytes inside a file and puts its modified time back, as VeraCrypt does with its
/// containers: size and time say nothing changed.
fn change_inside_keeping_time(path: &Path, at: usize, len: usize) {
    let when = std::fs::metadata(path).unwrap().modified().unwrap();
    let mut bytes = std::fs::read(path).unwrap();
    for b in &mut bytes[at..at + len] {
        *b ^= 0x5a;
    }
    std::fs::write(path, &bytes).unwrap();
    set_time(path, when);
}

#[test]
fn a_drive_file_changed_inside_with_the_same_size_and_time_is_read_again() {
    let b = bench(
        &[("Docs/vault.hc", noise(1, 300_000))],
        &[
            ("Docs/vault.hc", noise(1, 300_000)),
            // So the Plan has something new to offer.
            ("new.txt", noise(2, 500)),
        ],
        100_000_000,
        &[],
    );
    let scan = b.scan_drive();
    assert_eq!(scan["haveFiles"], 1, "{scan}");
    assert_eq!(scan["newFiles"], 1, "{scan}");
    let on_drive = b.drive.join("Docs/vault.hc");
    change_inside_keeping_time(&on_drive, 1000, 5000);
    let changed = std::fs::read(&on_drive).unwrap();
    let (job, into) = b.copy();
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["copied"], 2, "{job}");
    assert_eq!(job["skipped"], 0, "{job}");
    assert_eq!(std::fs::read(into.join("Docs/vault.hc")).unwrap(), changed);
}

#[test]
fn an_archive_file_changed_inside_with_the_same_size_and_time_is_read_again() {
    // Two of a size, so the Archive's scan keeps a full fingerprint of each.
    let b = bench(
        &[
            ("Docs/vault.hc", noise(1, 4000)),
            ("Old/vault copy.hc", noise(1, 4000)),
        ],
        &[("vault.hc", noise(1, 4000))],
        100_000,
        &[],
    );
    let full: i64 = b
        .index()
        .query_row(
            "SELECT count(*) FROM files WHERE full_hash IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(full, 2);
    // Both Archive files change inside after the scan; the drive's content is in neither now.
    change_inside_keeping_time(&b.place.root().join("Docs/vault.hc"), 10, 20);
    change_inside_keeping_time(&b.place.root().join("Old/vault copy.hc"), 30, 20);
    let (job, into) = b.copy();
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["copied"], 1, "{job}");
    assert_eq!(job["skipped"], 0, "{job}");
    assert_eq!(
        std::fs::read(into.join("vault.hc")).unwrap(),
        noise(1, 4000)
    );
}

#[test]
fn an_empty_mount_folder_is_refused_and_never_called_all_in_the_archive() {
    // The helper says the drive holds 100 kB, but nothing is mounted at its folder.
    let b = bench_with(
        &[("Photos/a.jpg", noise(1, 4000))],
        &[],
        100_000,
        &[],
        DriveFolder::Bare,
    );
    let plan = b.plan();
    let id = plan["id"].as_i64().unwrap();
    assert_eq!(
        b.server
            .post("/api/drives/copy", &b.owner, &json!({"id": id}).to_string())
            .code,
        200
    );
    let job = wait_copy(&b.server, &b.owner, id);
    assert_eq!(job["state"], "failed", "{job}");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("nothing is mounted"),
        "{job}"
    );
    // Panel item 7: one stop at the end of the reason, and no word of files copied when none were.
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .ends_with("Was it unplugged? Nothing was copied."),
        "{job}"
    );
    // A Scan is refused the same way, and nothing says the drive is all in the Archive.
    let scan = b.scan_drive();
    assert_eq!(scan["state"], "failed", "{scan}");
    assert_eq!(b.plan()["problem"], Value::Null);
    assert!(!b.place.root().join("Drives").exists());
}

#[test]
fn a_drive_folder_that_is_a_symlink_is_refused() {
    let b = bench_with(
        &[("Photos/a.jpg", noise(1, 4000))],
        &[("new.jpg", noise(2, 5000))],
        100_000,
        &[],
        DriveFolder::Symlink,
    );
    let plan = b.plan();
    let id = plan["id"].as_i64().unwrap();
    assert_eq!(
        b.server
            .post("/api/drives/copy", &b.owner, &json!({"id": id}).to_string())
            .code,
        200
    );
    let job = wait_copy(&b.server, &b.owner, id);
    assert_eq!(job["state"], "failed", "{job}");
    assert!(
        // Ruling Q(d): one wording for a mount folder that is a link, the places' words
        // (was: contains("symlink")).
        job["message"]
            .as_str()
            .unwrap()
            .contains(tidydrive::drives::MOUNT_LINK),
        "{job}"
    );
    assert_eq!(job["copied"], 0, "{job}");
    assert!(!b.place.root().join("Drives").exists());
    let scan = b.scan_drive();
    assert_eq!(scan["state"], "failed", "{scan}");
}

/// Panel finding (stage 0, ruling M2): after a cut, the part-file the job noted is taken away
/// only while it is still the very file the job made. A file put at that name since stays.
#[test]
fn a_file_put_at_a_noted_part_name_during_a_cut_is_never_removed() {
    let mut b = bench(
        &[("Photos/a.jpg", noise(1, 4000))],
        &[
            ("f1.bin", noise(11, 1001)),
            ("f2.bin", noise(12, 1002)),
            ("f3.bin", noise(13, 1003)),
        ],
        100_000,
        &[("TIDYDRIVE_FAILPOINT", "drive_copy_rename:3".into())],
    );
    let plan = b.plan();
    let id = plan["id"].as_i64().unwrap();
    assert_eq!(
        b.server
            .post("/api/drives/copy", &b.owner, &json!({"id": id}).to_string())
            .code,
        200
    );
    let end = Instant::now() + Duration::from_secs(20);
    while b.server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    let into = b.place.root().join(plan["target"].as_str().unwrap());
    let part = std::fs::read_dir(&into)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".tidydrive-part-")
        })
        .expect("a part-file is left by the cut");
    // Written under another name while the part-file still exists, so it has another inode
    // (a file made after a delete may get the freed inode back), then put at the part name.
    let other = part.with_file_name("someone else's file");
    std::fs::write(&other, b"someone else's file").unwrap();
    std::fs::rename(&other, &part).unwrap();
    b.server = launch(&b.path, b.port, &b.mount);
    up(b.port);
    b.owner = b.server.login();
    let job = wait_copy(&b.server, &b.owner, id);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        std::fs::read(&part).unwrap(),
        b"someone else's file",
        "a different file at the part name stays"
    );
    for i in 1..=3u64 {
        assert_eq!(
            std::fs::read(into.join(format!("f{i}.bin"))).unwrap(),
            noise(10 + i, 1000 + i as usize)
        );
    }
}

/// Planning (T8 part 3): a folder of the drive that cannot be read is never only counted: it is
/// named in not-copied.csv ("could not be read; not copied"), said in the job's words, and the
/// copy does not end with words that hide it.
#[test]
fn a_folder_of_the_drive_that_cannot_be_read_is_named_and_said() {
    use std::os::unix::fs::PermissionsExt;
    let b = bench(
        &[("Photos/a.jpg", noise(1, 4000))],
        &[
            ("Notes/normal.txt", noise(2, 6000)),
            ("Locked/inside.txt", noise(3, 5000)),
        ],
        100_000,
        &[],
    );
    let locked = b.drive.join("Locked");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let readable = std::fs::read_dir(&locked).is_ok();
    let (job, into) = b.copy();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    if readable {
        // Run as root, a mode 000 folder is still read: the test cannot run, which fails.
        panic!("NOT RUN: a folder of mode 000 can be read here (root?)");
    }
    assert_eq!(job["copied"], 1, "{job}");
    assert_eq!(job["failed"], 1, "{job}");
    let said = job["message"].as_str().unwrap_or_default().to_string();
    assert!(
        said.contains("1 folder or name on the drive could not be read; not copied."),
        "{job}"
    );
    let not = std::fs::read_to_string(into.join("not-copied.csv")).unwrap();
    assert!(
        not.contains("Locked,could not be read; not copied"),
        "{not}"
    );
}

/// Ruling CY 2: a copy that has its name, but whose folder could not be saved on the disk, is not
/// said to be in the Archive: the drive's file is on the list of files not copied, also when it
/// is tried again.
#[test]
fn a_copy_that_may_not_be_saved_is_not_said_to_be_in_the_archive() {
    let b = bench(
        &[("Photos/a.jpg", noise(1, 1000))],
        &[("x.jpg", noise(2, 5000)), ("y.jpg", noise(3, 5000))],
        10_000,
        &[("TIDYDRIVE_FAILSTEP", "drive_copy_rename_sync:1".into())],
    );
    let (job, into) = b.copy();
    let rows: Vec<(Vec<u8>, String)> = b
        .index()
        .prepare(
            "SELECT rel,state FROM drive_files WHERE state NOT IN ('copied','have') ORDER BY rel",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows.len(), 1, "{rows:?} {job}");
    let left = std::fs::read_to_string(into.join("not-copied.csv")).unwrap();
    assert!(
        left.contains("may not be saved on the Archive's disk"),
        "{left}"
    );
    let (again, _) = b.copy();
    assert_eq!(again["copied"], 1, "{again}");
    assert_eq!(again["skipped"], 1, "{again}");
}

/// The same after a stop dead right after the naming: nobody knows whether the name was saved, and
/// a folder saved later would prove nothing. It is named once more, and that must be saved.
#[test]
fn a_copy_cut_after_its_naming_is_named_again_before_it_counts() {
    // `stopped`: a stop of TidyDrive as at an update comes between, before the file's turn.
    for (fails, picked, stopped) in [
        (true, false, false),
        (false, false, false),
        (true, true, false),
        (false, true, false),
        (true, true, true),
    ] {
        let mut b = bench(
            &[("Photos/a.jpg", noise(1, 1000))],
            &[("x.jpg", noise(2, 5000)), ("y.jpg", noise(3, 5000))],
            10_000,
            &[("TIDYDRIVE_FAILPOINT", "drive_copy_rename_done:1".into())],
        );
        // Into a new folder of its own, or into one the person picked, where only the very file
        // the job was making is ever named again.
        let id = if picked {
            let photos = tidydrive::db::dir_at(&b.index(), 1, b"Photos").unwrap();
            let ask = json!({"part": KEY, "into": {"dir": photos}}).to_string();
            let plan = b.server.post("/api/drives/plan", &b.owner, &ask);
            assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
            plan.json()["id"].as_i64().unwrap()
        } else {
            b.plan()["id"].as_i64().unwrap()
        };
        let body = json!({"id": id}).to_string();
        assert_eq!(b.server.post("/api/drives/copy", &b.owner, &body).code, 200);
        let end = Instant::now() + Duration::from_secs(20);
        while b.server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the failpoint was not reached");
            std::thread::sleep(Duration::from_millis(20));
        }
        if stopped {
            let mut env = b.mount.to_vec();
            env.push(("TIDYDRIVE_SLOW", "drive_copy_begins:4000".into()));
            b.server = launch(&b.path, b.port, &env);
            up(b.port);
            std::thread::sleep(Duration::from_millis(1500));
            let pid = rustix::process::Pid::from_raw(b.server.child.id() as i32).unwrap();
            rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
            let status = b.server.child.wait().unwrap();
            assert!(status.success(), "{status}");
        }
        let mut env = b.mount.to_vec();
        let step = if fails { 1 } else { 1000 };
        env.push((
            "TIDYDRIVE_FAILSTEP",
            format!("files_name_again_sync:{step}"),
        ));
        b.server = launch(&b.path, b.port, &env);
        up(b.port);
        b.owner = b.server.login();
        let job = wait_copy(&b.server, &b.owner, id);
        let not = b.index().query_row(
            "SELECT count(*) FROM drive_files WHERE state NOT IN ('copied','have')",
            [],
            |r| r.get::<_, i64>(0),
        );
        assert_eq!(
            not.unwrap(),
            i64::from(fails),
            "fails: {fails}, picked: {picked}: {job}"
        );
        let copied = 2 - i64::from(fails || picked);
        assert_eq!(
            job["copied"], copied,
            "fails: {fails}, picked: {picked}: {job}"
        );
    }
}

/// S2 of the last mends: the program is killed right after a file got its name, and the copy ends
/// without coming to that file again: the drive is not plugged in, Stop was pressed, or it was a
/// share's. Nobody knows whether the name was saved, so the file is no proof later. The file is
/// known by its number, or searched for where an older program wrote none. Also when the copy goes
/// on and the file's original changed meanwhile: then it is made anew beside the first.
#[test]
fn a_copy_that_ends_before_its_cut_file_notes_that_it_may_not_be_saved() {
    for way in [
        "no drive",
        "stop",
        "share",
        "no number",
        "goes on",
        "changed",
    ] {
        let mut b = bench(
            &[("Photos/a.jpg", noise(1, 1000))],
            &[("Cam/x.jpg", noise(2, 5000)), ("Cam/y.jpg", noise(3, 5000))],
            10_000,
            &[("TIDYDRIVE_FAILPOINT", "drive_copy_rename_done:1".into())],
        );
        let plan = b.plan();
        let id = plan["id"].as_i64().unwrap();
        let body = json!({"id": id}).to_string();
        assert_eq!(b.server.post("/api/drives/copy", &b.owner, &body).code, 200);
        let end = Instant::now() + Duration::from_secs(20);
        while b.server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the failpoint was not reached");
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut env = b.mount.to_vec();
        match way {
            "no drive" => env.clear(),
            // Stop was pressed just before.
            "stop" => {
                let sql = "UPDATE drive_copies SET state='stopping' WHERE id=?1";
                b.index().execute(sql, [id]).unwrap();
            }
            "share" => {
                let sql = "UPDATE drive_copies SET drive='share:1' WHERE id=?1";
                b.index().execute(sql, [id]).unwrap();
            }
            "no number" => {
                env.clear();
                let conn = b.index();
                conn.execute(
                    "INSERT INTO settings(key,value) SELECT 'drive_copy_cut:'||id,part_dev||':'||part_ino
                       FROM drive_copies WHERE id=?1",
                    [id],
                )
                .unwrap();
                conn.execute("UPDATE drive_copies SET part_name=NULL WHERE id=?1", [id])
                    .unwrap();
            }
            // The original is another file now: a new row when the drive is listed again.
            "changed" => std::fs::write(b.drive.join("Cam/x.jpg"), noise(9, 7000)).unwrap(),
            _ => {}
        }
        b.server = launch(&b.path, b.port, &env);
        up(b.port);
        b.owner = b.server.login();
        let job = wait_copy(&b.server, &b.owner, id);
        let conn = b.index();
        let noted: Vec<String> = conn
            .prepare("SELECT CAST(path AS TEXT) FROM unsaved")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let left: i64 = conn
            .query_row(
                "SELECT count(*) FROM settings WHERE key GLOB 'drive_copy_cut:*'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let x = format!("{}/Cam/x.jpg", plan["target"].as_str().unwrap());
        assert!(b.place.root().join(&x).exists(), "{way}: {job}");
        let want = if way == "goes on" { vec![] } else { vec![x] };
        assert_eq!(noted, want, "{way}: {job}");
        assert_eq!(left, 0, "{way}: {job}");
        if !["goes on", "changed"].contains(&way) {
            assert_ne!(job["state"], "done", "{way}: {job}");
        }
    }
}

/// S3 of the final risk review: another program's file is in the folder the person picked, and a
/// save of that folder failed for a file of this copy, named there or taken from there into a
/// folder in it. A later good save is no proof that their file is on the disk: the drive's own is
/// copied beside it.
#[test]
fn another_programs_file_in_a_folder_whose_save_failed_is_no_proof() {
    for (x, y, copy) in [
        ("x.jpg", "y.jpg", "Photos/y (2).jpg"),
        ("Cam/x.jpg", "Dog/y.jpg", "Photos/Dog/y.jpg"),
    ] {
        let b = bench(
            // `Cam` is there already: making it would be a good save of `Photos`.
            &[
                ("Photos/Cam/k.jpg", noise(4, 1000)),
                ("Photos/y.jpg", noise(3, 5000)),
            ],
            &[(x, noise(2, 5000)), (y, noise(3, 5000))],
            10_000,
            &[("TIDYDRIVE_FAILSTEP", "drive_copy_rename_sync:1".into())],
        );
        let photos = tidydrive::db::dir_at(&b.index(), 1, b"Photos").unwrap();
        let ask = json!({"part": KEY, "into": {"dir": photos}}).to_string();
        let plan = b.server.post("/api/drives/plan", &b.owner, &ask);
        assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
        let id = plan.json()["id"].as_i64().unwrap();
        let body = json!({"id": id}).to_string();
        assert_eq!(b.server.post("/api/drives/copy", &b.owner, &body).code, 200);
        let job = wait_copy(&b.server, &b.owner, id);
        let sql = "SELECT state FROM drive_files WHERE rel=?1";
        let state: String = b
            .index()
            .query_row(sql, [y.as_bytes()], |r| r.get(0))
            .unwrap();
        assert_eq!(state, "copied", "{y}: {job}");
        let there = std::fs::read(b.place.root().join(copy)).ok();
        assert_eq!(there, Some(noise(3, 5000)), "{y}: {job}");
    }
}

/// The program is killed right after a file got its name; it starts again, and Stop is pressed
/// before the worker comes to the copy. The copy had begun: its cut file is noted, and it ends
/// with a line in History as every copy does. One that never began has no line.
#[test]
fn a_copy_stopped_before_the_worker_comes_to_it_again_notes_its_cut_file() {
    let mut b = bench(
        &[("Photos/a.jpg", noise(1, 1000))],
        &[("Cam/x.jpg", noise(2, 5000)), ("Cam/y.jpg", noise(3, 5000))],
        10_000,
        &[("TIDYDRIVE_FAILPOINT", "drive_copy_rename_done:1".into())],
    );
    let plan = b.plan();
    let id = plan["id"].as_i64().unwrap();
    let body = json!({"id": id}).to_string();
    assert_eq!(b.server.post("/api/drives/copy", &b.owner, &body).code, 200);
    let end = Instant::now() + Duration::from_secs(20);
    while b.server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    let conn = b.index();
    let clock = tidydrive::safe::clock::from_env();
    let engine = tidydrive::safe::Engine::new(&b.config, clock);
    // The start, then Stop, then the worker.
    tidydrive::drive_copy::clean_left_parts(&conn, &engine).unwrap();
    tidydrive::drive_copy::ended_at_start(&conn, &engine).unwrap();
    let gate = b.place.gate(&b.config);
    let stop = |id: i64| {
        let sql = "UPDATE drive_copies SET state='stopping' WHERE id=?1";
        conn.execute(sql, [id]).unwrap();
        tidydrive::drive_copy::run_copy(&conn, &engine, &gate, id).unwrap();
    };
    stop(id);
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(
        count("SELECT count(*) FROM drive_copies WHERE state='stopped'"),
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM unsaved WHERE CAST(path AS TEXT) LIKE '%/Cam/x.jpg'"),
        1,
        "the cut file is noted"
    );
    assert_eq!(
        count("SELECT count(*) FROM settings WHERE key GLOB 'drive_copy_cut:*'"),
        0
    );
    let ends = "SELECT count(*) FROM history WHERE kind='drive' AND json_extract(detail,'$.ended')='stopped'";
    assert_eq!(count(ends), 1, "its line in History");
    // The same for one the worker never came to: it has no first line, so no last one.
    let new = "INSERT INTO drive_copies(drive,part,scan,label,path,who,target,created,files,bytes,state)
               SELECT drive,part,scan,label,path,who,target,created,files,bytes,'waiting' FROM drive_copies WHERE id=?1";
    conn.execute(new, [id]).unwrap();
    stop(conn.last_insert_rowid());
    assert_eq!(
        count("SELECT count(*) FROM drive_copies WHERE state='stopped'"),
        2
    );
    assert_eq!(count(ends), 1);
}

/// A folder taken away from the drive while the Plan counts what is chosen: it is passed by, the
/// rest is counted, and nothing of it is said to be copied.
#[test]
fn a_folder_that_goes_while_a_choice_is_counted_is_passed_by() {
    let b = bench(
        &[("Photos/a.jpg", noise(1, 1000))],
        &[
            ("Cam/x.jpg", noise(2, 5000)),
            ("Cam/Old/y.jpg", noise(3, 5000)),
        ],
        10_000,
        &[("TIDYDRIVE_SLOW", "plan_count_folder:1500".into())],
    );
    let ask = json!({"part": KEY, "pick": {"include": [hex::encode("Cam")]}}).to_string();
    let old = b.drive.join("Cam/Old");
    let plan = std::thread::scope(|s| {
        // The count waits before `Cam`, and then, with its names read, before `Cam/Old`.
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(2200));
            std::fs::remove_dir_all(&old).unwrap();
        });
        b.server.post("/api/drives/plan", &b.owner, &ask)
    });
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    assert_eq!(plan["chosen"], json!({"files": 1, "bytes": 5000}), "{plan}");
    let id = plan["id"].as_i64().unwrap();
    let body = json!({"id": id}).to_string();
    assert_eq!(b.server.post("/api/drives/copy", &b.owner, &body).code, 200);
    let job = wait_copy(&b.server, &b.owner, id);
    assert_eq!(
        (&job["copied"], &job["files"]),
        (&json!(1), &json!(1)),
        "{job}"
    );
}

/// A copy whose program was killed right after `Cam/x.jpg` got its name, and the path of that
/// file in the Archive.
fn cut_at_a_naming() -> (Bench, i64, String) {
    let mut b = bench(
        &[("Photos/a.jpg", noise(1, 1000))],
        &[("Cam/x.jpg", noise(2, 5000)), ("Cam/y.jpg", noise(3, 5000))],
        10_000,
        &[("TIDYDRIVE_FAILPOINT", "drive_copy_rename_done:1".into())],
    );
    let plan = b.plan();
    let id = plan["id"].as_i64().unwrap();
    let body = json!({"id": id}).to_string();
    assert_eq!(b.server.post("/api/drives/copy", &b.owner, &body).code, 200);
    let end = Instant::now() + Duration::from_secs(20);
    while b.server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    let x = format!("{}/Cam/x.jpg", plan["target"].as_str().unwrap());
    (b, id, x)
}

/// A power cut right after a file got its name: the machine itself started again, so the file that
/// is there was read from the disk, and no doubt is left. It is not noted with a time from after
/// that start, which nothing would end; the pass reads it, and it counts.
#[test]
fn a_file_cut_at_its_naming_is_no_doubt_after_the_machine_started_again() {
    let (mut b, id, x) = cut_at_a_naming();
    // The time since the start of the machine is lower now than when the part-file was made.
    let sql = "UPDATE drive_copies SET part_up=part_up+1000000000000000 WHERE id=?1";
    let known = b.index().execute(sql, [id]);
    // Without the drive the copy ends.
    b.server = launch(&b.path, b.port, &[]);
    up(b.port);
    b.owner = b.server.login();
    let job = wait_copy(&b.server, &b.owner, id);
    assert_eq!(job["state"], "failed", "{job}");
    let conn = b.index();
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT count(*) FROM unsaved"), 0, "{job}");
    assert!(known.is_ok(), "{known:?}");
    assert_eq!(
        count("SELECT count(*) FROM settings WHERE key GLOB 'drive_copy_cut:*'"),
        0
    );
    b.server.scan_when_free(&b.owner);
    let file = tidydrive::db::file_at(&conn, 1, x.as_bytes()).unwrap();
    let status: String = conn
        .query_row("SELECT status FROM files WHERE id=?1", [file], |r| r.get(0))
        .unwrap();
    assert_eq!(status, "ok");
}

/// The time a part-file was made at is never taken for another part-file's, which a program from
/// before that time was kept wrote down.
#[test]
fn the_time_of_a_part_file_goes_when_an_older_program_writes_another() {
    let (b, id, _) = cut_at_a_naming();
    let conn = b.index();
    let up = || -> Option<i64> {
        let sql = "SELECT part_up FROM drive_copies WHERE id=?1";
        conn.query_row(sql, [id], |r| r.get(0)).unwrap()
    };
    assert!(up().is_some());
    let old = "UPDATE drive_copies SET part_name=part_name, part_dev=1, part_ino=2 WHERE id=?1";
    conn.execute(old, [id]).unwrap();
    assert_eq!(up(), None);
}

/// The folder of a file a copy was cut at cannot be opened when the copy ends: the worker looks
/// again, and the file is noted without a new start of the program.
#[test]
fn a_cut_file_that_cannot_be_looked_at_when_the_copy_ends_is_noted_later() {
    use std::os::unix::fs::PermissionsExt;
    let (mut b, id, x) = cut_at_a_naming();
    let folder = b.place.root().join(&x).parent().unwrap().to_path_buf();
    let mode = |m: u32| std::fs::Permissions::from_mode(m);
    std::fs::set_permissions(&folder, mode(0o000)).unwrap();
    b.server = launch(&b.path, b.port, &[]);
    up(b.port);
    b.owner = b.server.login();
    let job = wait_copy(&b.server, &b.owner, id);
    let conn = b.index();
    let noted = || -> i64 {
        let sql = "SELECT count(*) FROM unsaved WHERE CAST(path AS TEXT)=?1";
        conn.query_row(sql, [&x], |r| r.get(0)).unwrap()
    };
    let before = noted();
    std::fs::set_permissions(&folder, mode(0o755)).unwrap();
    assert_eq!(before, 0, "{job}");
    let end = Instant::now() + Duration::from_secs(25);
    while noted() == 0 {
        assert!(Instant::now() < end, "the file was not noted: {job}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// DRIVES-9: a disk that ends a file too early gives no error for it. What came is not the file:
/// it is taken away, and the file is on the list of files not copied.
#[test]
fn a_file_that_is_not_read_to_its_end_is_never_a_copy() {
    let b = bench(
        &[("Photos/a.jpg", noise(1, 1000))],
        &[("x.jpg", noise(2, 5000)), ("y.jpg", noise(3, 6000))],
        11_000,
        &[("TIDYDRIVE_FAILSTEP", "copy_short_read:1".into())],
    );
    let (job, into) = b.copy();
    assert_eq!(
        (&job["copied"], &job["failed"]),
        (&json!(1), &json!(1)),
        "{job}"
    );
    assert!(!into.join("x.jpg").exists(), "{job}");
    assert_eq!(std::fs::read(into.join("y.jpg")).unwrap(), noise(3, 6000));
    let left = std::fs::read_to_string(into.join("not-copied.csv")).unwrap();
    assert!(
        left.contains("x.jpg: the drive did not give the whole file"),
        "{left}"
    );
    assert!(no_part_files(b.place.root().as_ref()));
}
