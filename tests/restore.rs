//! Restore points (RP-01 to RP-09) and the daily rule, with the real helper script against a
//! fake zfs that only records what it was asked.

mod common;
#[path = "common/safe.rs"]
mod fix;

use common::*;
use fix::*;
use rusqlite::Connection;
use std::path::PathBuf;
use tidydrive::config::Config;
use tidydrive::safe::plan::Ask;
use tidydrive::safe::{Engine, Refusal, Who};

const FAKE_ZFS: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$ZLOG"
[ -f "$ZFAIL" ] && exit 1
case "$1" in
  snapshot) echo "$2 $(date +%s) no" >> "$ZSTATE" ;;
  list)     awk '{print $1"\t"$2}' "$ZSTATE" ;;
  destroy)  grep -q "^$2 .* yes$" "$ZSTATE" && { echo "held" >&2; exit 1; }
            grep -v "^$2 " "$ZSTATE" > "$ZSTATE.n" || true; mv "$ZSTATE.n" "$ZSTATE" ;;
  hold)     sed -i "s|^$3 \(.*\) no$|$3 \1 yes|" "$ZSTATE" ;;
  release)  sed -i "s|^$3 \(.*\) yes$|$3 \1 no|" "$ZSTATE" ;;
  *) exit 2 ;;
esac
"#;

struct Rig {
    place: Place,
    config: Config,
    log: PathBuf,
    state: PathBuf,
    fail: PathBuf,
}

fn rig() -> Rig {
    let place = Place::new();
    let dir = place.dir.path().to_path_buf();
    std::fs::create_dir(dir.join("bin")).unwrap();
    std::fs::write(dir.join("bin/zfs"), FAKE_ZFS).unwrap();
    std::fs::set_permissions(
        dir.join("bin/zfs"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(dir.join("snap.conf"), "dataset=testpool/archive\n").unwrap();
    let (log, state, fail) = (dir.join("zfs.log"), dir.join("snaps"), dir.join("fail"));
    std::fs::write(&log, "").unwrap();
    std::fs::write(&state, "").unwrap();
    let helper = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("deploy/tidydrive-snap");
    let words = [
        "env".to_string(),
        format!("PATH={}:/usr/bin:/bin", dir.join("bin").display()),
        format!("TIDYDRIVE_SNAP_CONF={}", dir.join("snap.conf").display()),
        format!("ZLOG={}", log.display()),
        format!("ZSTATE={}", state.display()),
        format!("ZFAIL={}", fail.display()),
        "sh".into(),
        helper.display().to_string(),
    ];
    let list = words
        .iter()
        .map(|w| format!("'{w}'"))
        .collect::<Vec<_>>()
        .join(",");
    let extra = format!(
        "[safety]\nsnapshots='required'\nowner_name='Sam'\nday_utc_offset='+05:30'\nsnapshot_helper=[{list}]\n"
    );
    let config = place.config(&extra);
    for i in 0..4 {
        place.put(&format!("keep/{i}.bin"), &noise(2000 + i, 3000));
        place.put(&format!("extra/{i}.bin"), &noise(2000 + i, 3000));
    }
    Rig {
        place,
        config,
        log,
        state,
        fail,
    }
}

fn snapshots_taken(r: &Rig) -> usize {
    std::fs::read_to_string(&r.log)
        .unwrap()
        .lines()
        .filter(|l| l.starts_with("snapshot "))
        .count()
}

fn member(conn: &Connection, config: &Config, path: &str) -> (i64, i64) {
    let root = tidydrive::scan::root_id(conn, config).unwrap();
    let (dir, name) = path.rsplit_once('/').unwrap();
    let dir = tidydrive::db::dir_at(conn, root, dir.as_bytes())
        .unwrap()
        .unwrap();
    let item: i64 = conn
        .query_row(
            "SELECT id FROM files WHERE dir_id=?1 AND name=?2",
            rusqlite::params![dir, name.as_bytes()],
            |r| r.get(0),
        )
        .unwrap();
    let group: i64 = conn
        .query_row(
            "SELECT group_id FROM group_members WHERE item_id=?1",
            [item],
            |r| r.get(0),
        )
        .unwrap();
    (group, item)
}

fn clean_one(
    engine: &Engine,
    conn: &Connection,
    config: &Config,
    path: &str,
) -> anyhow::Result<tidydrive::safe::run::RunOutcome> {
    let plan = engine.plan(
        conn,
        &Who::Owner,
        &Ask::Members {
            members: vec![member(conn, config, path)],
        },
        30,
    )?;
    engine.run(conn, &Who::Owner, &plan.id, &plan.body.button)
}

fn refusal(e: anyhow::Error) -> Refusal {
    e.downcast::<Refusal>()
        .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"))
}

#[test]
fn rp01_rp02_one_restore_point_before_the_first_clean_up_of_the_day() {
    let r = rig();
    let conn = r.place.scan(&r.config);
    let before = tree(&r.place);
    let (engine, clock) = engine(&r.config);
    // T0 is 2026-05-28 20:26:40 UTC: already 29 May in India.
    assert_eq!(engine.day_of(T0), "2026-05-29");
    let out = clean_one(&engine, &conn, &r.config, "extra/0.bin").unwrap();
    assert_eq!(out.moved_items, 1);
    assert_eq!(snapshots_taken(&r), 1);
    let name = out.restore_point.clone().unwrap();
    let texts = history_texts(&r.config);
    let took = texts
        .iter()
        .position(|t| t.starts_with("Took restore point"))
        .unwrap();
    let moved = texts
        .iter()
        .position(|t| t.contains("moved 1 file"))
        .unwrap();
    assert!(took < moved, "the snapshot comes before the first move");
    // The same day (India): none new.
    clock.set(T0 + 3 * 3600);
    let out = clean_one(&engine, &conn, &r.config, "extra/1.bin").unwrap();
    assert_eq!(out.restore_point.as_deref(), Some(name.as_str()));
    assert_eq!(snapshots_taken(&r), 1);
    // The next day: a new one. (The fake pool's snapshot is made to look like yesterday's.)
    let state = std::fs::read_to_string(&r.state)
        .unwrap()
        .replace(&name, "tidydrive-20000101-000000");
    std::fs::write(&r.state, state).unwrap();
    clock.set(T0 + 86_400);
    clean_one(&engine, &conn, &r.config, "extra/2.bin").unwrap();
    assert_eq!(snapshots_taken(&r), 2);
    tree_check(&r.place, &before, &[]);
}

#[test]
fn rp03_no_restore_point_no_clean_up() {
    let r = rig();
    let conn = r.place.scan(&r.config);
    let before = tree(&r.place);
    let (engine, _) = engine(&r.config);
    std::fs::write(&r.fail, "").unwrap();
    let e = refusal(clean_one(&engine, &conn, &r.config, "extra/0.bin").unwrap_err());
    assert!(
        e.text.contains("restore point could not be made") && e.text.contains("nothing was moved"),
        "{}",
        e.text
    );
    assert!(
        !r.place.root().join(".tidydrive-safebin").exists()
            || bin_picture(&r.place)
                .values()
                .all(|e| e.kind == "Directory")
    );
    tree_check(&r.place, &before, &[]);
    // And with no helper set up at all.
    let mut config = r.config.clone();
    config.safety.snapshot_helper.clear();
    let (engine, _) = fix::engine(&config);
    let e = refusal(clean_one(&engine, &conn, &config, "extra/1.bin").unwrap_err());
    assert!(e.text.contains("no snapshot helper"), "{}", e.text);
    tree_check(&r.place, &before, &[]);
}

#[test]
fn rp04_rp05_rp06_the_page_open_and_copy_back() {
    let r = rig();
    let conn = r.place.scan(&r.config);
    let before = tree(&r.place);
    let (engine, _) = engine(&r.config);
    let out = clean_one(&engine, &conn, &r.config, "extra/0.bin").unwrap();
    let name = out.restore_point.unwrap();
    let points = engine.restore_points(&conn, &Who::Owner).unwrap();
    assert_eq!(points.len(), 1);
    assert_eq!(points[0].name, name);
    assert_eq!(
        points[0].text,
        "1 clean-up moved 1 file (3.00 KB) to the Safe Bin."
    );
    assert!(points[0].expires.is_some() && !points[0].kept);
    // What ZFS shows in .zfs/snapshot, made by hand here.
    let snap = r.place.root().join(format!(".zfs/snapshot/{name}"));
    std::fs::create_dir_all(snap.join("docs")).unwrap();
    std::fs::write(snap.join("docs/letter.txt"), b"the old letter").unwrap();
    let list = engine.browse_point(&Who::Owner, &name, b"").unwrap();
    assert_eq!(
        list.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["docs"]
    );
    let list = engine.browse_point(&Who::Owner, &name, b"docs").unwrap();
    assert_eq!(
        (list[0].name.as_str(), list[0].kind.as_str()),
        ("letter.txt", "file")
    );
    refusal(
        engine
            .browse_point(&Who::Owner, &name, b"../../keep")
            .unwrap_err(),
    );
    refusal(engine.browse_point(&Who::Owner, "../etc", b"").unwrap_err());
    let t = engine
        .copy_back(&conn, &Who::Owner, &name, b"docs/letter.txt")
        .unwrap();
    assert!(t.starts_with("Copied docs/letter.txt back"), "{t}");
    assert_eq!(
        std::fs::read(r.place.root().join("docs/letter.txt")).unwrap(),
        b"the old letter"
    );
    // Never over anything.
    std::fs::write(r.place.root().join("docs/letter.txt"), b"a new letter").unwrap();
    let t = engine
        .copy_back(&conn, &Who::Owner, &name, b"docs/letter.txt")
        .unwrap();
    assert!(t.contains("as docs/letter (restored).txt"), "{t}");
    assert_eq!(
        std::fs::read(r.place.root().join("docs/letter.txt")).unwrap(),
        b"a new letter"
    );
    assert_eq!(
        std::fs::read(r.place.root().join("docs/letter (restored).txt")).unwrap(),
        b"the old letter"
    );
    assert!(
        history_texts(&r.config)
            .iter()
            .any(|t| t.contains("from restore point") && t.contains("(restored)"))
    );
    let mut b2 = before.clone();
    b2.retain(|p, _| !p.starts_with(b"docs"));
    let snapshot_file = format!(".zfs/snapshot/{name}/docs/letter.txt").into_bytes();
    tree_check(
        &r.place,
        &b2,
        &[
            b"docs/letter.txt",
            b"docs/letter (restored).txt",
            &snapshot_file,
        ],
    );
}

#[test]
fn rp07_rp09_keep_remove_and_expire() {
    let r = rig();
    let conn = r.place.scan(&r.config);
    let (engine, _) = engine(&r.config);
    let name = clean_one(&engine, &conn, &r.config, "extra/0.bin")
        .unwrap()
        .restore_point
        .unwrap();
    // Two older ones, and one that is not ours.
    let mut state = std::fs::read_to_string(&r.state).unwrap();
    state.push_str("testpool/archive@tidydrive-20260101-000000 1000 no\n");
    state.push_str("testpool/archive@tidydrive-20260102-000000 1000 no\n");
    state.push_str("testpool/archive@autosnap_2026-01-01 1000 no\n");
    std::fs::write(&r.state, state).unwrap();
    engine
        .keep_point(&conn, &Who::Owner, "tidydrive-20260102-000000", true)
        .unwrap();
    assert!(
        engine
            .restore_points(&conn, &Who::Owner)
            .unwrap()
            .iter()
            .any(|p| p.name == "tidydrive-20260102-000000" && p.kept)
    );
    let e = refusal(
        engine
            .remove_point(&conn, &Who::Owner, &name, "yes")
            .unwrap_err(),
    );
    assert!(e.text.contains("cannot be undone"), "{}", e.text);
    let e = refusal(
        engine
            .remove_point(
                &conn,
                &Who::Owner,
                "tidydrive-20260102-000000",
                "remove restore point",
            )
            .unwrap_err(),
    );
    assert!(
        e.text.contains("not removed"),
        "a kept one cannot be removed: {}",
        e.text
    );
    engine.expire_points(Some(&conn)).unwrap();
    let state = std::fs::read_to_string(&r.state).unwrap();
    assert!(
        !state.contains("tidydrive-20260101"),
        "older than 14 days and not kept: gone"
    );
    assert!(state.contains("tidydrive-20260102"), "kept: stays");
    assert!(state.contains("autosnap"), "not ours: never touched");
    assert!(state.contains(&name), "today's stays");
    engine
        .remove_point(&conn, &Who::Owner, &name, "remove restore point")
        .unwrap();
    assert!(!std::fs::read_to_string(&r.state).unwrap().contains(&name));
    let texts = history_texts(&r.config);
    assert!(
        texts
            .iter()
            .any(|t| t.contains("is kept until you let it go"))
    );
    assert!(texts.iter().any(|t| t.starts_with("Removed restore point")));
    assert!(texts.iter().any(|t| t.contains("older than 14 days went")));
}

#[test]
fn rp08_family_cannot_use_restore_points() {
    let r = rig();
    let conn = r.place.scan(&r.config);
    let (engine, _) = engine(&r.config);
    let name = clean_one(&engine, &conn, &r.config, "extra/0.bin")
        .unwrap()
        .restore_point
        .unwrap();
    let asha = family(&["extra"]);
    for e in [
        engine.restore_points(&conn, &asha).map(|_| ()),
        engine.keep_point(&conn, &asha, &name, true).map(|_| ()),
        engine
            .remove_point(&conn, &asha, &name, "remove restore point")
            .map(|_| ()),
        engine.browse_point(&asha, &name, b"").map(|_| ()),
        engine.copy_back(&conn, &asha, &name, b"x").map(|_| ()),
    ] {
        let e = refusal(e.unwrap_err());
        assert!(e.not_allowed && e.text.contains("Ask Sam"), "{}", e.text);
    }
}

/// BIN-7: the index was lost and made again. A restore point that History says is kept is still
/// shown as kept, and as one that goes when History says it was let go.
#[test]
fn a_kept_restore_point_is_shown_as_kept_after_the_index_was_made_again() {
    let r = rig();
    let conn = r.place.scan(&r.config);
    let (engine, _) = engine(&r.config);
    let mut state = std::fs::read_to_string(&r.state).unwrap();
    let names = ["tidydrive-20260101-000000", "tidydrive-20260102-000000"];
    for name in names {
        state.push_str(&format!("testpool/archive@{name} 1000 no\n"));
    }
    std::fs::write(&r.state, state).unwrap();
    for (name, keep) in [(names[0], true), (names[1], true), (names[1], false)] {
        engine.keep_point(&conn, &Who::Owner, name, keep).unwrap();
    }
    let kept = |conn: &Connection| -> Vec<(String, bool, bool)> {
        let mut out: Vec<_> = (engine
            .restore_points(conn, &Who::Owner)
            .unwrap()
            .into_iter())
        .map(|p| (p.name, p.kept, p.expires.is_some()))
        .collect();
        out.sort();
        out
    };
    let before = kept(&conn);
    assert_eq!(
        before,
        [
            (names[0].into(), true, false),
            (names[1].into(), false, true)
        ]
    );
    drop(conn);
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{end}", r.config.db_path().display()));
    }
    tidydrive::db::create(&r.config.db_path()).unwrap();
    let conn = r.place.scan(&r.config);
    engine.recover().unwrap();
    assert_eq!(kept(&conn), before);
}
