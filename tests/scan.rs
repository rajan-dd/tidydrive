mod common;

use common::*;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[test]
fn planted_tree_is_found_exactly_and_left_untouched() {
    let place = Place::new();
    plant(&place);
    let (_, before) = read_all(&place.root());
    let config = place.config("");
    let conn = place.scan(&config);
    let (_, after) = read_all(&place.root());
    assert_eq!(before, after, "the scan changed something in the tree");

    let found = groups(&conn, "file", "1");
    let expected = expected_files(&place.root());
    assert_eq!(found, expected);
    assert_eq!(found.len(), 9);

    let folders = groups(&conn, "folder", "nested=0");
    let photos = set(&["Photos", "Backup 2019/Photos"]);
    // "Renamed" is not equal to Photos, but its "sub" is, so "sub" stands on its own.
    let subs = set(&["Photos/sub", "Backup 2019/Photos/sub", "Renamed/sub"]);
    assert_eq!(folders, [photos, subs].into());

    let (keeper, reason): (Vec<u8>, String) = conn
        .query_row(
            "SELECT d.name,g.keeper_reason FROM groups g JOIN group_members m ON m.group_id=g.id AND m.keeper=1
             JOIN dirs d ON d.id=m.item_id JOIN dirs p ON p.id=d.parent_id
             WHERE g.kind='folder' AND g.file_count=3 AND p.parent_id=0", [],
            |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(keeper, b"Photos");
    assert!(reason.contains("look like backups"));

    // Photos frees a.jpg and b.jpg, once each.
    let free: i64 = conn
        .query_row(
            "SELECT reclaimable FROM groups WHERE kind='folder' AND file_count=3",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(free, 1_540_000);
    // x.bin has two names and a copy: whichever is kept, one physical file can go. The copy
    // frees 300,000; the pair frees 300,000 when both names go.
    let free: i64 = conn
        .query_row(
            "SELECT reclaimable FROM groups WHERE unit_size=300000",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(free, 300_000);

    let hidden = groups(&conn, "file", "hidden=1");
    assert_eq!(
        hidden,
        [set(&["Private-configs/vpn.conf", "loose/vpn-copy.conf"])].into()
    );

    let count = |reason: &str| -> i64 {
        conn.query_row(
            "SELECT count(*) FROM skipped WHERE reason=?1",
            [reason],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        (count("symlink"), count("special"), count("left_out")),
        (4, 1, 2)
    );
}

#[test]
fn only_the_top_folder_is_shown() {
    let place = Place::new();
    for top in ["one", "deep/two"] {
        for p in ["p/q/r/x", "p/q/y", "p/z"] {
            place.put(&format!("{top}/{p}"), &noise(p.len() as u64, 5000));
        }
    }
    let config = place.config("");
    let conn = place.scan(&config);
    assert_eq!(
        groups(&conn, "folder", "nested=0"),
        [set(&["one", "deep/two"])].into()
    );
    assert_eq!(groups(&conn, "folder", "nested=1").len(), 3);
    assert!(groups(&conn, "file", "nested=0").is_empty());
    assert_eq!(groups(&conn, "file", "nested=1").len(), 3);
}

#[test]
fn folder_space_counts_each_physical_file_once() {
    let place = Place::new();
    for top in ["keep", "backup1", "backup2"] {
        place.put(&format!("{top}/own"), &noise(1, 10_000));
    }
    // "shared" is one physical file in keep and backup1; backup2 has a real copy.
    place.put("keep/shared", &noise(2, 20_000));
    place.link("keep/shared", "backup1/shared");
    place.put("backup2/shared", &noise(2, 20_000));
    let config = place.config("");
    let conn = place.scan(&config);
    let free: i64 = conn
        .query_row(
            "SELECT reclaimable FROM groups WHERE kind='folder'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(free, 10_000 + 10_000 + 20_000);
}

#[test]
fn a_filter_hash_is_never_proof() {
    // Same size, same first and last 64 KiB, different inside: only the full hash can tell.
    let place = Place::new();
    let a = noise(1, 2_000_000);
    place.put("a", &a);
    place.put("b", &with_byte_flipped(&a, 1_000_000));
    let config = place.config("");
    let conn = place.scan(&config);
    let same: i64 = conn
        .query_row("SELECT count(DISTINCT partial_hash) FROM files", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(same, 1, "the test needs equal partial hashes");
    assert!(groups(&conn, "file", "1").is_empty());
    let full: i64 = conn
        .query_row("SELECT count(full_hash) FROM files", [], |r| r.get(0))
        .unwrap();
    assert_eq!(full, 2);
}

#[test]
fn unique_files_are_never_read() {
    let place = Place::new();
    for i in 1..20usize {
        place.put(&format!("f{i}"), &noise(i as u64, i * 1000));
    }
    let config = place.config("");
    let gate = place.gate(&config);
    place.scan_with(&config, &gate);
    assert_eq!(gate.bytes_read.load(Ordering::Relaxed), 0);
}

#[test]
fn hard_links_are_read_once() {
    let place = Place::new();
    let data = noise(1, 100_000);
    place.put("a", &data);
    for i in 0..5 {
        place.link("a", &format!("l{i}"));
    }
    place.put("copy", &data);
    let config = place.config("");
    let gate = place.gate(&config);
    let conn = place.scan_with(&config, &gate);
    assert_eq!(gate.bytes_read.load(Ordering::Relaxed), 200_000);
    assert_eq!(groups(&conn, "file", "1").first().unwrap().len(), 7);
}

#[test]
fn second_scan_reuses_hashes_only_when_nothing_changed() {
    let place = Place::new();
    let data = noise(1, 600_000);
    for n in ["a", "b", "c"] {
        place.put(n, &data);
    }
    let config = place.config("");
    let first = picture(&place.scan(&config));
    let gate = place.gate(&config);
    let second = picture(&place.scan_with(&config, &gate));
    assert_eq!(
        gate.bytes_read.load(Ordering::Relaxed),
        0,
        "read again without need"
    );
    assert_eq!(first, second);

    // Same size and same mtime, other content: ctime gives it away.
    let path = place.root().join("b");
    let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
    place.put("b", &with_byte_flipped(&data, 300_000));
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let conn = place.scan(&config);
    assert_eq!(groups(&conn, "file", "1"), [set(&["a", "c"])].into());

    // A new copy joins files hashed earlier; a deleted one leaves.
    std::fs::remove_file(place.root().join("a")).unwrap();
    place.put("new/d", &data);
    let conn = place.scan(&config);
    assert_eq!(groups(&conn, "file", "1"), [set(&["c", "new/d"])].into());
    let gone: i64 = conn
        .query_row("SELECT count(*) FROM files WHERE status='gone'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(gone, 1);
}

/// Runs a slow scan and calls `change` once the full hash of a file is well under way.
fn change_during_scan(change: impl FnOnce(&Place) + Send) -> (Place, rusqlite::Connection) {
    let place = Place::new();
    let data = noise(1, 12_000_000);
    for n in ["a", "b", "c"] {
        place.put(n, &data);
    }
    place.put("d/x", &noise(2, 5000));
    place.put("e/x", &noise(2, 5000));
    let config = place.config("").clone();
    let mut slow = config.clone();
    slow.rates.office_mb_per_s = 12.0;
    slow.rates.other_mb_per_s = 12.0;
    let gate = Arc::new(place.gate(&slow));
    let conn = std::thread::scope(|s| {
        let (g2, p2) = (gate.clone(), &place);
        s.spawn(move || {
            // Three partial hashes are 393,216 bytes; 4 MB on, one file is half read.
            while g2.bytes_read.load(Ordering::Relaxed) < 4_000_000 {
                std::thread::sleep(Duration::from_millis(5));
            }
            change(p2);
        });
        place.scan_with(&slow, &gate)
    });
    (place, conn)
}

fn statuses(conn: &rusqlite::Connection) -> Vec<(String, String, bool)> {
    conn.prepare("SELECT CAST(name AS TEXT),status,full_hash IS NULL FROM files WHERE size>10000 ORDER BY name")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn a_file_edited_mid_hash_is_left_out_and_flagged() {
    // "a" is the first file read. Change a byte that was already read, and put the date back.
    let (place, conn) = change_during_scan(|place| {
        use std::os::unix::fs::FileExt;
        let path = place.root().join("a");
        let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.write_at(b"changed", 100_000).unwrap();
        file.set_modified(mtime).unwrap();
    });
    assert_eq!(statuses(&conn)[0], ("a".into(), "changed".into(), true));
    let big = groups(&conn, "file", "unit_size>10000");
    assert_eq!(big, [set(&["b", "c"])].into());
    // The next scan tries again.
    let config = place.config("");
    let conn = place.scan(&config);
    assert_eq!(statuses(&conn)[0].1, "ok");
    assert_eq!(
        groups(&conn, "file", "unit_size>10000"),
        [set(&["b", "c"])].into()
    );
}

#[test]
fn a_file_replaced_or_grown_or_removed_mid_hash_is_left_out() {
    let data = noise(1, 12_000_000);
    let d2 = data.clone();
    // Replaced by rename, even by an equal file: not the one we read.
    let (_p, conn) = change_during_scan(move |place| {
        std::fs::write(place.dir.path().join("new"), &d2).unwrap();
        std::fs::rename(place.dir.path().join("new"), place.root().join("a")).unwrap();
    });
    assert_eq!(statuses(&conn)[0].1, "changed");
    let (_p, conn) = change_during_scan(|place| {
        use std::io::Write;
        let mut f = std::fs::File::options()
            .append(true)
            .open(place.root().join("a"))
            .unwrap();
        f.write_all(b"more").unwrap();
    });
    assert_eq!(statuses(&conn)[0].1, "changed");
    let (_p, conn) = change_during_scan(|place| {
        std::fs::remove_file(place.root().join("a")).unwrap();
        std::os::unix::fs::symlink("b", place.root().join("a")).unwrap();
    });
    assert_eq!(statuses(&conn)[0].1, "changed");
    assert_eq!(
        groups(&conn, "file", "unit_size>10000"),
        [set(&["b", "c"])].into()
    );
}

#[test]
fn fresh_files_wait_and_future_dates_do_not() {
    let place = Place::new();
    place.put("a/x", &noise(1, 5000));
    place.put("b/x", &noise(1, 5000));
    for n in ["a/x", "b/x"] {
        let f = std::fs::File::options()
            .write(true)
            .open(place.root().join(n))
            .unwrap();
        f.set_modified(std::time::SystemTime::now()).unwrap();
    }
    let mut config = place.config("");
    config.scan.fresh_minutes = 10;
    let conn = place.scan(&config);
    assert!(groups(&conn, "file", "1").is_empty() && groups(&conn, "folder", "1").is_empty());
    let future = std::time::SystemTime::now() + Duration::from_secs(86_400 * 400);
    let old = std::time::SystemTime::now() - Duration::from_secs(86_400 * 400);
    for (n, when) in [("a/x", future), ("b/x", old)] {
        let f = std::fs::File::options()
            .write(true)
            .open(place.root().join(n))
            .unwrap();
        f.set_modified(when).unwrap();
    }
    let conn = place.scan(&config);
    assert_eq!(groups(&conn, "file", "1").len(), 1);
    assert_eq!(groups(&conn, "folder", "1").len(), 1);
}

#[test]
fn unreadable_things_are_listed_and_spoil_the_folder() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let place = Place::new();
    for top in ["one", "two"] {
        place.put(&format!("{top}/f"), &noise(1, 5000));
        place.put(&format!("{top}/locked/g"), &noise(2, 5000));
    }
    place.put("three/h", &noise(3, 7000));
    place.put("four/h", &noise(3, 7000));
    let lock = |p: &str, mode| {
        std::fs::set_permissions(place.root().join(p), std::fs::Permissions::from_mode(mode))
            .unwrap()
    };
    lock("one/locked", 0);
    lock("three/h", 0);
    let config = place.config("");
    let conn = place.scan(&config);
    lock("one/locked", 0o755);
    lock("three/h", 0o644);
    assert_eq!(
        groups(&conn, "file", "1"),
        [set(&["one/f", "two/f"])].into()
    );
    assert!(groups(&conn, "folder", "1").is_empty());
    let n: i64 = conn
        .query_row(
            "SELECT count(*) FROM skipped WHERE reason='no_permission'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let m: i64 = conn
        .query_row(
            "SELECT count(*) FROM files WHERE status='no_permission'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!((n, m), (1, 1));
}

#[test]
fn a_missing_or_emptied_root_fails_and_keeps_the_findings() {
    let place = Place::new();
    place.put("a", &noise(1, 5000));
    place.put("b", &noise(1, 5000));
    let config = place.config("");
    place.scan(&config);
    let aside = place.dir.path().join("aside");
    std::fs::rename(place.root(), &aside).unwrap();
    for empty in [false, true] {
        if empty {
            std::fs::create_dir(place.root()).unwrap();
        }
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        let run = tidydrive::scan::begin(&conn, &config).unwrap();
        assert!(tidydrive::scan::run(conn, &config, &place.gate(&config), run).is_err());
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        assert_eq!(groups(&conn, "file", "1").len(), 1);
        let gone: i64 = conn
            .query_row("SELECT count(*) FROM files WHERE status='gone'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(gone, 0);
    }
}

#[test]
fn a_root_that_can_be_written_is_refused_when_asked() {
    let place = Place::new();
    place.put("a", b"x");
    let mut config = place.config("");
    config.root.require_read_only = true;
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let run = tidydrive::scan::begin(&conn, &config).unwrap();
    let e = tidydrive::scan::run(conn, &config, &place.gate(&config), run).unwrap_err();
    assert!(e.to_string().contains("read-only"));
}

#[test]
fn random_trees_match_an_independent_reading() {
    for seed in 0..12u64 {
        let place = Place::new();
        let dice = noise(1000 + seed, 4000);
        let mut at = 0;
        let mut roll = |n: usize| {
            at += 1;
            dice[at] as usize % n
        };
        let mut made: Vec<String> = Vec::new();
        for i in 0..120 {
            let path = format!("d{}/e{}/f{}", roll(4), roll(3), i % 9);
            if place.root().join(&path).exists() {
                continue;
            }
            if roll(6) == 0 && !made.is_empty() {
                let from = made[roll(made.len())].clone();
                place.link(&from, &path);
            } else {
                let len = [0, 10, 70_000, 300_000][roll(4)];
                let mut data = noise(roll(2) as u64, len);
                if len > 0 && roll(3) == 0 {
                    data = with_byte_flipped(&data, len / 2);
                }
                place.put(&path, &data);
            }
            made.push(path);
        }
        let config = place.config("");
        let conn = place.scan(&config);
        assert_eq!(
            groups(&conn, "file", "1"),
            expected_files(&place.root()),
            "seed {seed}"
        );
        // Every folder finding is truly equal, name by name and byte by byte.
        let (files, _) = read_all(&place.root());
        for group in groups(&conn, "folder", "1") {
            let shapes: std::collections::BTreeSet<Vec<(Vec<u8>, [u8; 32])>> = group
                .iter()
                .map(|dir| {
                    let mut prefix = dir.clone();
                    prefix.push(b'/');
                    files
                        .iter()
                        .filter(|(p, _)| p.starts_with(&prefix))
                        .map(|(p, s)| (p[prefix.len()..].to_vec(), *s.content.as_bytes()))
                        .collect()
                })
                .collect();
            assert_eq!(shapes.len(), 1, "seed {seed} {group:?}");
        }
    }
}

/// Following every suggestion at once must leave one copy of every content.
#[test]
fn all_suggestions_together_never_lose_the_last_copy() {
    let place = Place::new();
    // The smaller folder finding would, on its own, keep the copy that the larger one calls extra.
    for (top, day) in [("M/Photos", 1), ("N/Photos", 9)] {
        place.put(&format!("{top}/sub/x"), &noise(1, 5000));
        place.put(&format!("{top}/y"), &noise(2, 8000));
        let when = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000 + day * 86_400);
        let f = std::fs::File::open(place.root().join(top)).unwrap();
        f.set_modified(when).unwrap();
        let sub = std::fs::File::open(place.root().join(top).join("sub")).unwrap();
        sub.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000 - day * 86_400))
            .unwrap();
        let x = std::fs::File::options()
            .write(true)
            .open(place.root().join(top).join("sub/x"))
            .unwrap();
        x.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000 - day * 86_400))
            .unwrap();
    }
    place.put("R/Q/sub/x", &noise(1, 5000));
    place.put("R/Q/other", &noise(3, 100));
    let config = place.config("");
    let conn = place.scan(&config);
    check_plan(&place, &conn);

    for seed in 0..15u64 {
        let place = Place::new();
        let dice = noise(5000 + seed, 4000);
        for i in 0..150usize {
            let d = |k: usize| dice[i * 4 + k] as usize;
            let backup = if d(0) % 3 == 0 { "backup/" } else { "" };
            let path = format!("{backup}a{}/b{}/f{}", d(0) % 3, d(1) % 2, d(2) % 3);
            place.put(&path, &noise((d(2) % 3) as u64, 1000 + d(2) % 3));
        }
        let config = place.config("");
        let conn = place.scan(&config);
        check_plan(&place, &conn);
    }
}

fn check_plan(place: &Place, conn: &rusqlite::Connection) {
    let dirs = groups(conn, "folder", "nested=0 AND m.role='extra'");
    let doomed_dirs: Vec<Vec<u8>> = dirs.into_iter().flatten().collect();
    let doomed_files: std::collections::BTreeSet<Vec<u8>> = groups(conn, "file", "m.role='extra'")
        .into_iter()
        .flatten()
        .collect();
    let (files, _) = read_all(&place.root());
    let all: std::collections::HashSet<[u8; 32]> =
        files.values().map(|s| *s.content.as_bytes()).collect();
    let left: std::collections::HashSet<[u8; 32]> = files
        .iter()
        .filter(|(p, _)| !doomed_files.contains(*p))
        .filter(|(p, _)| {
            !doomed_dirs
                .iter()
                .any(|d| p.starts_with(d) && p.get(d.len()) == Some(&b'/'))
        })
        .map(|(_, s)| *s.content.as_bytes())
        .collect();
    assert!(!doomed_files.is_empty() || !doomed_dirs.is_empty());
    assert_eq!(all, left, "a content would be lost");
}

#[test]
fn small_files_do_not_pay_for_a_whole_chunk() {
    let place = Place::new();
    for i in 0..200 {
        place.put(&format!("f{i}"), &noise(1, 1000));
    }
    let mut config = place.config("");
    config.rates.office_mb_per_s = 10.0;
    config.rates.other_mb_per_s = 10.0;
    let start = std::time::Instant::now();
    place.scan(&config);
    // 200 kB at 10 MB/s; paying a chunk each would take 21 s.
    assert!(start.elapsed() < Duration::from_secs(3));
}

#[test]
fn the_reader_opens_only_plain_names_inside_its_folder() {
    let place = Place::new();
    place.put("inside/a.txt", b"inside");
    place.put("outside.txt", b"outside");
    let tree = tidydrive::fsread::Tree::open(&place.root().join("inside")).unwrap();
    let top = tree.folder(&[]).unwrap();
    assert!(top.stat(b"a.txt").is_ok());
    for bad in [
        &b""[..],
        b".",
        b"..",
        b"../outside.txt",
        b"a/b",
        b"/etc",
        b"a\0b",
    ] {
        assert!(top.stat(bad).is_err(), "stat {bad:?}");
        assert!(tree.folder(&[bad.to_vec()]).is_err(), "folder {bad:?}");
    }
}
