//! A scan of some folders only (`scan::begin_scoped`): the index it leaves is the index a
//! whole scan would leave, when nothing changed outside those folders; and whenever it cannot
//! be sure of that, it is a whole scan.

mod common;
use common::*;
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use tidydrive::config::Config;
use tidydrive::db::{self, Paths};
use tidydrive::scan::{self, NotScoped};

fn folders(names: &[&str]) -> Vec<Vec<u8>> {
    names.iter().map(|n| n.as_bytes().to_vec()).collect()
}

/// A scan of these folders only; the run's number.
fn scan_only(place: &Place, config: &Config, names: &[&str]) -> (Connection, i64) {
    let conn = db::open(&config.db_path()).unwrap();
    let run = scan::begin_scoped(&conn, config, &folders(names))
        .unwrap()
        .expect("a scan of some folders only");
    scan::run(conn, config, &place.gate(config), run).unwrap();
    (db::open(&config.db_path()).unwrap(), run)
}

fn scope_text(conn: &Connection, run: i64) -> Option<String> {
    conn.query_row("SELECT scope FROM runs WHERE id=?1", [run], |r| r.get(0))
        .unwrap()
}

/// `picture`, and every row of the index as it is now: each file and folder by its path with
/// what the walk wrote of it, what was skipped where, and what each copy of a finding is.
fn all(conn: &Connection) -> String {
    let done: i64 = conn
        .query_row(
            "SELECT max(generation) FROM runs WHERE state='done'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let mut paths = Paths::default();
    let mut lines = BTreeSet::new();
    let mut stmt = conn
        .prepare("SELECT dir_id,name,size,mtime_ns,ctime_ns,ino,nlink,status,generation>=?1,hex(coalesce(full_hash,x'')) FROM files")
        .unwrap();
    let mut rows = stmt.query([done]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let name: Vec<u8> = r.get(1).unwrap();
        let path = paths.bytes(conn, r.get(0).unwrap(), Some(&name)).unwrap();
        let now: bool = r.get(8).unwrap();
        let status: String = r.get(7).unwrap();
        if !now || status == "gone" {
            lines.insert(format!("file {} not there", hex::encode(path)));
            continue;
        }
        lines.insert(format!(
            "file {} {} {} {} {} {} {status} {}",
            hex::encode(path),
            r.get::<_, i64>(2).unwrap(),
            r.get::<_, i64>(3).unwrap(),
            r.get::<_, i64>(4).unwrap(),
            r.get::<_, i64>(5).unwrap(),
            r.get::<_, i64>(6).unwrap(),
            r.get::<_, String>(9).unwrap(),
        ));
    }
    let mut stmt = conn
        .prepare("SELECT id,walked,listed_whole,generation>=?1,hex(coalesce(fingerprint,x'')),total_size,file_count FROM dirs")
        .unwrap();
    let mut rows = stmt.query([done]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let path = paths.bytes(conn, r.get(0).unwrap(), None).unwrap();
        if !r.get::<_, bool>(3).unwrap() {
            lines.insert(format!("folder {} not there", hex::encode(path)));
            continue;
        }
        lines.insert(format!(
            "folder {} {} {} {} {} {}",
            hex::encode(path),
            r.get::<_, i64>(1).unwrap(),
            r.get::<_, i64>(2).unwrap(),
            r.get::<_, String>(4).unwrap(),
            r.get::<_, i64>(5).unwrap(),
            r.get::<_, i64>(6).unwrap(),
        ));
    }
    let mut stmt = conn
        .prepare("SELECT dir_id,name,reason,generation>=?1 FROM skipped")
        .unwrap();
    let mut rows = stmt.query([done]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let name: Vec<u8> = r.get(1).unwrap();
        let path = paths.bytes(conn, r.get(0).unwrap(), Some(&name)).unwrap();
        lines.insert(format!(
            "skipped {} {} {}",
            hex::encode(path),
            r.get::<_, String>(2).unwrap(),
            r.get::<_, bool>(3).unwrap()
        ));
    }
    let mut stmt = conn
        .prepare(
            "SELECT f.dir_id,f.name,m.role,m.keeper,m.inside,g.confidence,g.rule,g.guard,hex(g.key_hash)
               FROM group_members m JOIN groups g ON g.id=m.group_id AND g.kind='file'
               JOIN files f ON f.id=m.item_id",
        )
        .unwrap();
    let mut rows = stmt.query([]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let name: Vec<u8> = r.get(1).unwrap();
        let path = paths.bytes(conn, r.get(0).unwrap(), Some(&name)).unwrap();
        lines.insert(format!(
            "copy {} {} {} {} {} {} {} {}",
            hex::encode(path),
            r.get::<_, String>(2).unwrap(),
            r.get::<_, i64>(3).unwrap(),
            r.get::<_, i64>(4).unwrap(),
            r.get::<_, String>(5).unwrap(),
            r.get::<_, String>(6).unwrap(),
            r.get::<_, String>(7).unwrap(),
            r.get::<_, String>(8).unwrap(),
        ));
    }
    let mut stmt = conn
        .prepare(
            "SELECT m.item_id,m.role,m.keeper,g.confidence,g.rule,hex(g.key_hash)
               FROM group_members m JOIN groups g ON g.id=m.group_id AND g.kind='folder'",
        )
        .unwrap();
    let mut rows = stmt.query([]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let path = paths.bytes(conn, r.get(0).unwrap(), None).unwrap();
        lines.insert(format!(
            "folder copy {} {} {} {} {} {}",
            hex::encode(path),
            r.get::<_, String>(1).unwrap(),
            r.get::<_, i64>(2).unwrap(),
            r.get::<_, String>(3).unwrap(),
            r.get::<_, String>(4).unwrap(),
            r.get::<_, String>(5).unwrap(),
        ));
    }
    let mut out = picture(conn);
    for line in lines {
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// After changes in two folders only, a scan of those two folders leaves the index a whole
/// scan leaves: a whole scan right after it reads nothing and changes nothing, and the
/// findings are those of an independent reading of the whole tree.
#[test]
fn after_changes_in_two_folders_a_scan_of_them_leaves_what_a_whole_scan_leaves() {
    // More trees when asked: TIDYDRIVE_TEST_SEEDS=400.
    let seeds: u64 = std::env::var("TIDYDRIVE_TEST_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(16);
    for seed in 0..seeds {
        let place = Place::new();
        let dice = noise(7000 + seed, 6000);
        let mut at = 0;
        let mut roll = |n: usize| {
            at += 1;
            dice[at] as usize % n
        };
        let mut made: Vec<String> = Vec::new();
        for i in 0..140 {
            let path = format!("d{}/e{}/f{}", roll(5), roll(3), i % 11);
            if place.root().join(&path).exists() {
                continue;
            }
            if roll(7) == 0 && !made.is_empty() {
                let from = made[roll(made.len())].clone();
                place.link(&from, &path);
            } else {
                let len = [0, 10, 70_000, 300_000][roll(4)];
                let mut data = noise(roll(3) as u64, len);
                if len > 0 && roll(3) == 0 {
                    data = with_byte_flipped(&data, len / 2);
                }
                place.put(&path, &data);
            }
            made.push(path);
        }
        // The two folders: one at the top, one deeper.
        place.put("d0/keep", b"so that d0 is there");
        place.put("d1/e1/keep", b"so that d1/e1 is there");
        let config = place.config("");
        drop(place.scan(&config));

        // What a merge does, and what people do meanwhile: new copies of files from anywhere
        // (in new folders too), files taken away, files written again, other names of files
        // inside and outside, a whole folder gone.
        let scope = ["d0", "d1/e1"];
        let inside: Vec<String> = made
            .iter()
            .filter(|p| p.starts_with("d0/") || p.starts_with("d1/e1/"))
            .cloned()
            .collect();
        for n in 0..30 {
            let top = scope[roll(2)];
            match roll(6) {
                0 | 1 => {
                    let from = &made[roll(made.len())];
                    if let Ok(data) = std::fs::read(place.root().join(from)) {
                        place.put(&format!("{top}/new{}/copy{n}", roll(3)), &data);
                    }
                }
                2 if !inside.is_empty() => {
                    let _ = std::fs::remove_file(place.root().join(&inside[roll(inside.len())]));
                }
                3 if !inside.is_empty() => {
                    let path = &inside[roll(inside.len())];
                    if place.root().join(path).exists() {
                        place.put(path, &noise(900 + n, 70_000));
                    }
                }
                4 => {
                    let from = &made[roll(made.len())];
                    let to = format!("{top}/link{n}");
                    if place.root().join(from).exists() {
                        place.link(from, &to);
                    }
                }
                _ => {
                    let _ = std::fs::remove_dir_all(place.root().join("d0/e2"));
                }
            }
        }

        let (conn, run) = scan_only(&place, &config, &scope);
        assert!(
            scope_text(&conn, run).is_some(),
            "seed {seed}: it became a whole scan"
        );
        assert_eq!(
            groups(&conn, "file", "1"),
            expected_files(&place.root()),
            "seed {seed}"
        );
        let after_some = all(&conn);
        drop(conn);
        let gate = place.gate(&config);
        let conn = place.scan_with(&config, &gate);
        assert_eq!(
            gate.bytes_read.load(Ordering::Relaxed),
            0,
            "seed {seed}: the whole scan had to read a file the scan of two folders left unread"
        );
        let after_whole = all(&conn);
        assert_eq!(after_some, after_whole, "seed {seed}");
    }
}

/// What a scan of some folders does not do: it reads nothing outside them, so a change there
/// stays unseen until a whole scan; a wish for a whole scan stays; and the time of the last
/// scan the pages show is that of the last whole scan.
#[test]
fn outside_its_folders_nothing_is_read_and_a_whole_scan_stays_owed() {
    let place = Place::new();
    let data = noise(1, 300_000);
    place.put("a/x", &data);
    place.put("b/x", &data);
    place.put("c/x", &data);
    place.put("c/only", &noise(2, 300_000));
    let config = place.config("");
    let conn = place.scan(&config);
    let root = scan::root_id(&conn, &config).unwrap();
    let last = |conn: &Connection| {
        tidydrive::findings::View::new(conn, &config.root, root)
            .unwrap()
            .last_scan()
            .unwrap()
    };
    let whole_at = last(&conn);
    tidydrive::safe::reindex::want_scan(&conn).unwrap();
    drop(conn);

    // Outside: c/x is written again. Inside: a/y is new.
    place.put("c/x", &noise(3, 300_000));
    place.put("a/y", &data);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let (conn, _) = scan_only(&place, &config, &["a", "b"]);
    assert_eq!(
        groups(&conn, "file", "1"),
        [set(&["a/x", "a/y", "b/x", "c/x"])].into(),
        "c/x is still as the last whole scan saw it"
    );
    assert!(tidydrive::safe::reindex::scan_wanted(&conn).unwrap());
    assert_eq!(last(&conn), whole_at);
    drop(conn);

    let conn = place.scan(&config);
    assert_eq!(
        groups(&conn, "file", "1"),
        [set(&["a/x", "a/y", "b/x"])].into()
    );
    assert!(!tidydrive::safe::reindex::scan_wanted(&conn).unwrap());
    assert_ne!(last(&conn), whole_at);
}

/// Not begun, and nothing written, when the index is not the work of one finished scan or
/// does not hold a folder asked for.
#[test]
fn it_is_not_begun_without_a_finished_scan_or_for_a_folder_the_index_does_not_hold() {
    let place = Place::new();
    place.put("a/x", b"one");
    place.put("b/x", b"two");
    let config = place.config("");
    let conn = db::open(&config.db_path()).unwrap();
    let begin = |conn: &Connection, names: &[&str]| {
        scan::begin_scoped(conn, &config, &folders(names)).unwrap()
    };
    let runs = |conn: &Connection| -> i64 {
        conn.query_row("SELECT count(*) FROM runs", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(begin(&conn, &["a"]), Err(NotScoped::NoScanYet));
    drop(conn);
    let conn = place.scan(&config);
    assert_eq!(begin(&conn, &["nowhere"]), Err(NotScoped::FolderNotInIndex));
    assert_eq!(
        begin(&conn, &["a", "a/deeper"]),
        Err(NotScoped::FolderNotInIndex)
    );
    assert_eq!(begin(&conn, &[""]), Err(NotScoped::FolderNotInIndex));
    assert_eq!(begin(&conn, &[]), Err(NotScoped::FolderNotInIndex));
    assert_eq!(
        begin(&conn, &["a/x"]),
        Err(NotScoped::FolderNotInIndex),
        "a file"
    );
    assert_eq!(runs(&conn), 1);

    // A folder the last scan did not find any more is not in the index, though its row stays.
    std::fs::remove_dir_all(place.root().join("b")).unwrap();
    drop(conn);
    let conn = place.scan(&config);
    assert_eq!(begin(&conn, &["b"]), Err(NotScoped::FolderNotInIndex));

    // The newest scan failed: its rows and the rows before it are of two scans.
    let failed = scan::begin(&conn, &config).unwrap();
    conn.execute("UPDATE runs SET state='failed' WHERE id=?1", [failed])
        .unwrap();
    assert_eq!(begin(&conn, &["a"]), Err(NotScoped::LastScanNotDone));
    // And one that is not over.
    let going = scan::begin(&conn, &config).unwrap();
    assert_eq!(begin(&conn, &["a"]), Err(NotScoped::LastScanNotDone));
    assert_eq!(runs(&conn), 4);
    let _ = going;
}

/// One folder inside another one asked for is listed once, with it.
#[test]
fn a_folder_below_another_one_asked_for_is_listed_with_it() {
    let place = Place::new();
    place.put("a/deep/x", b"one");
    place.put("b/x", b"two");
    let config = place.config("");
    drop(place.scan(&config));
    place.put("a/deep/y", b"three");
    let (conn, run) = scan_only(&place, &config, &["a/deep", "a", "a/deep"]);
    assert_eq!(
        scope_text(&conn, run).unwrap(),
        format!("[\"{}\"]", hex::encode("a"))
    );
    let n: i64 = conn
        .query_row(
            "SELECT count(*) FROM files WHERE status='ok' AND generation=?1",
            [run],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 3);
}

/// Between the press and the walk the index can change. When a folder asked for is not in it
/// any more, or the file system has another device number than the rows to carry, the scan
/// is a whole scan.
#[test]
fn it_becomes_a_whole_scan_when_the_index_or_the_device_number_changed_before_the_walk() {
    for case in ["gone", "device", "scan between"] {
        let place = Place::new();
        let data = noise(1, 300_000);
        place.put("a/x", &data);
        place.put("b/x", &data);
        place.put("c/x", &data);
        let config = place.config("");
        drop(place.scan(&config));
        // Outside the folders asked for.
        place.put("c/new", &data);
        let conn = db::open(&config.db_path()).unwrap();
        let run = scan::begin_scoped(&conn, &config, &folders(&["a", "b"]))
            .unwrap()
            .unwrap();
        match case {
            "gone" => {
                conn.execute("UPDATE dirs SET generation=0 WHERE name=x'62'", [])
                    .unwrap();
            }
            "device" => {
                conn.execute("UPDATE files SET dev=dev+1", []).unwrap();
            }
            _ => {
                conn.execute(
                    "INSERT INTO runs(root_id,started,phase,state,generation) SELECT root_id,1,'walk','failed',0 FROM runs WHERE id=?1",
                    [run],
                )
                .unwrap();
                // Older than the scan of two folders, newer than the last finished one.
                conn.execute("UPDATE runs SET id=id+10 WHERE id=?1", [run])
                    .unwrap();
                conn.execute("UPDATE runs SET generation=id WHERE id=?1", [run + 10])
                    .unwrap();
            }
        }
        let run = if case == "scan between" {
            run + 10
        } else {
            run
        };
        scan::run(conn, &config, &place.gate(&config), run).unwrap();
        let conn = db::open(&config.db_path()).unwrap();
        assert_eq!(scope_text(&conn, run), None, "{case}");
        assert_eq!(
            groups(&conn, "file", "1"),
            [set(&["a/x", "b/x", "c/x", "c/new"])].into(),
            "{case}: the whole tree was listed"
        );
    }
}

/// A folder asked for that is gone from the disk (or is not a folder any more): the scan is a
/// whole scan, so everything in it is gone from the index as a whole scan finds it.
#[test]
fn a_folder_asked_for_that_is_gone_from_the_disk_makes_it_a_whole_scan() {
    let place = Place::new();
    let data = noise(1, 300_000);
    place.put("a/x", &data);
    place.put("b/deep/x", &data);
    place.put("c/x", &data);
    let config = place.config("");
    drop(place.scan(&config));
    std::fs::remove_dir_all(place.root().join("b")).unwrap();
    let (conn, run) = scan_only(&place, &config, &["a", "b"]);
    assert_eq!(scope_text(&conn, run), None, "it is a whole scan then");
    assert_eq!(groups(&conn, "file", "1"), [set(&["a/x", "c/x"])].into());
    let some = all(&conn);
    drop(conn);
    let whole = all(&place.scan(&config));
    assert_eq!(some, whole);
}

/// Two names of one file, one inside the folders and one outside, are one file and never a
/// finding, as in a whole scan.
#[test]
fn two_names_of_one_file_across_the_edge_are_not_copies_of_each_other() {
    let place = Place::new();
    let data = noise(1, 300_000);
    place.put("out/x", &data);
    place.put("a/other", b"something");
    place.put("b/other", b"something else");
    let config = place.config("");
    drop(place.scan(&config));
    place.link("out/x", "a/x-again");
    let (conn, _) = scan_only(&place, &config, &["a", "b"]);
    assert_eq!(groups(&conn, "file", "1"), [].into());
    // The name outside is looked at again: its link count and change time are as on the disk.
    let some = all(&conn);
    drop(conn);
    assert_eq!(some, all(&place.scan(&config)));
    // A true copy inside is found, with both names of the first file in the finding.
    place.put("b/copy", &data);
    let (conn, _) = scan_only(&place, &config, &["a", "b"]);
    assert_eq!(
        groups(&conn, "file", "1"),
        [set(&["out/x", "a/x-again", "b/copy"])].into()
    );
}

/// A stop in the middle, at any commit: the scan goes on and ends with the same index.
#[test]
fn a_scan_of_some_folders_stopped_anywhere_goes_on_to_the_same_end() {
    let build = || {
        let place = Place::new();
        for i in 0..40 {
            place.put(&format!("a/s{}/f{i}", i % 4), &noise(i % 5, 80_000));
            place.put(&format!("b/s{}/f{i}", i % 3), &noise(i % 7, 80_000));
            place.put(&format!("c/s{}/f{i}", i % 3), &noise(i % 6, 80_000));
        }
        let config = place.config(
            "[scan]\nfresh_minutes=0\nbatch_rows=7\n"
                .trim_start_matches("[scan]\nfresh_minutes=0\n"),
        );
        drop(place.scan(&config));
        for i in 0..25 {
            place.put(&format!("a/n{}/g{i}", i % 3), &noise(i % 9, 80_000));
        }
        std::fs::remove_dir_all(place.root().join("b/s1")).unwrap();
        (place, config)
    };
    let (place, config) = build();
    let (conn, _) = scan_only(&place, &config, &["a", "b"]);
    let want = groups(&conn, "file", "1");
    assert_eq!(want, expected_files(&place.root()));
    drop(conn);

    let mut stops = 0;
    for stop_after in 1..400u64 {
        let (place, config) = build();
        let conn = db::open(&config.db_path()).unwrap();
        let run = scan::begin_scoped(&conn, &config, &folders(&["a", "b"]))
            .unwrap()
            .unwrap();
        // Stop once so many stats and reads were let through.
        let gate = std::sync::Arc::new(place.gate(&config));
        let result = std::thread::scope(|s| {
            let g = gate.clone();
            let h = s.spawn(move || {
                let mut seen = 0u64;
                while !g.stopping() && seen < 200_000 {
                    seen += 1;
                    if seen >= stop_after * 40 {
                        g.stop();
                    }
                    std::hint::spin_loop();
                }
            });
            let r = scan::run(conn, &config, &gate, run);
            gate.stop();
            h.join().unwrap();
            r
        });
        let stopped = result.is_err();
        if stopped {
            stops += 1;
            let conn = db::open(&config.db_path()).unwrap();
            assert_eq!(scan::unfinished(&conn).unwrap(), Some(run));
            scan::run(conn, &config, &place.gate(&config), run).unwrap();
        }
        let conn = db::open(&config.db_path()).unwrap();
        assert_eq!(groups(&conn, "file", "1"), want, "stop {stop_after}");
        assert!(scope_text(&conn, run).is_some());
        if !stopped && stop_after > 50 {
            break;
        }
    }
    assert!(stops > 0, "no run was stopped in the middle");
}

/// Group 3 panel, safety SHOULD 3: a scan that has ended is never run again: running it a
/// second time (as the start's queued whole scan was, after a merge's scan step had finished
/// it) leaves it done, with its end as it was.
#[test]
fn a_scan_that_ended_is_not_run_again() {
    let place = Place::new();
    place.put("a/x.txt", &noise(1, 100));
    let config = place.config("");
    let conn = place.scan(&config);
    let run = scan::begin(&conn, &config).unwrap();
    scan::run(
        db::open(&config.db_path()).unwrap(),
        &config,
        &place.gate(&config),
        run,
    )
    .unwrap();
    let end = |conn: &Connection| -> (String, Option<i64>, Option<String>) {
        conn.query_row(
            "SELECT state,finished,message FROM runs WHERE id=?1",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    };
    let before = end(&conn);
    assert_eq!(before.0, "done");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let again = scan::run(
        db::open(&config.db_path()).unwrap(),
        &config,
        &place.gate(&config),
        run,
    );
    assert!(again.is_ok(), "{again:?}");
    assert_eq!(end(&conn), before, "the ended scan is as it was");
}
