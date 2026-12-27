//! Crashes (CR-01 to CR-05): the real program is stopped dead at a failpoint (as kill -9
//! would), started again, and the tree check must pass with no gap in History.

mod common;
#[path = "common/safe.rs"]
mod fix;

use common::*;
use fix::*;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tidydrive::config::Config;
use tidydrive::safe::history::History;

struct Setup {
    place: Place,
    config: Config,
    file: PathBuf,
    now_file: PathBuf,
}

fn setup(pairs: usize) -> Setup {
    let place = Place::new();
    let text = place.config_text(&safety_extra(""));
    let file = place.dir.path().join("c.toml");
    std::fs::write(&file, &text).unwrap();
    let config = Config::load(&file).unwrap();
    config.prepare_data_dir().unwrap();
    tidydrive::db::create(&config.db_path()).unwrap();
    for i in 0..pairs {
        place.put(&format!("keep/k{i}.bin"), &noise(1000 + i as u64, 3000 + i));
        place.put(
            &format!("extra/e{i}/x{i}.bin"),
            &noise(1000 + i as u64, 3000 + i),
        );
    }
    place.put("F/a.bin", &noise(1100, 2000));
    place.put("F/sub/b.bin", &noise(1101, 2000));
    place.put("G/a.bin", &noise(1100, 2000));
    place.put("G/sub/b.bin", &noise(1101, 2000));
    drop(place.scan(&config));
    let now_file = place.dir.path().join("now");
    std::fs::write(&now_file, T0.to_string()).unwrap();
    Setup {
        place,
        config,
        file,
        now_file,
    }
}

fn tidy(s: &Setup, args: &[&str], failpoint: Option<&str>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tidydrive"));
    cmd.args(args)
        .arg("--config")
        .arg(&s.file)
        .env("TIDYDRIVE_FAKE_NOW_FILE", &s.now_file)
        .env_remove("TIDYDRIVE_FAILPOINT");
    if let Some(f) = failpoint {
        cmd.env("TIDYDRIVE_FAILPOINT", f);
    }
    cmd.output().unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn killed(o: &Output) -> bool {
    use std::os::unix::process::ExitStatusExt;
    o.status.signal().is_some()
}

/// The members to clean up: every extra file, and folder G.
fn members(s: &Setup) -> String {
    let conn = tidydrive::db::open(&s.config.db_path()).unwrap();
    let mut out = Vec::new();
    let mut stmt = conn
        .prepare(
            "SELECT m.group_id, m.item_id FROM group_members m JOIN groups g ON g.id=m.group_id
              WHERE (g.kind='file' AND m.item_id IN (SELECT f.id FROM files f JOIN dirs d ON d.id=f.dir_id JOIN dirs p ON p.id=d.parent_id WHERE p.name=CAST('extra' AS BLOB)))
                 OR (g.kind='folder' AND m.item_id IN (SELECT id FROM dirs WHERE name=CAST('G' AS BLOB)))",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
        .unwrap();
    for r in rows {
        let (g, i) = r.unwrap();
        out.push(format!("{g}:{i}"));
    }
    out.join(",")
}

fn button(s: &Setup, members: &str) -> String {
    let o = tidy(s, &["clean-up", "members", members], None);
    let t = text(&o);
    let at = t.find("--confirm \"").unwrap_or_else(|| panic!("{t}")) + 11;
    t[at..].split('"').next().unwrap().to_string()
}

fn recover(s: &Setup) {
    let o = tidy(s, &["safebin", "recover"], None);
    assert!(o.status.success(), "{}", text(&o));
}

fn history_ok(config: &Config) {
    let (_, check) = History::new(&config.data_dir).read_all().unwrap();
    assert!(
        check.problems.is_empty(),
        "History has a gap: {:?}",
        check.problems
    );
}

/// Nothing is left half done: every item is in the Safe Bin, put back, removed or not moved.
fn nothing_open(place: &Place) {
    let bin = place.root().join(".tidydrive-safebin");
    let Ok(batches) = std::fs::read_dir(&bin) else {
        return;
    };
    for b in batches {
        let m = b.unwrap().path().join("manifest.jsonl");
        let Ok(t) = std::fs::read(&m) else { continue };
        let batch = tidydrive::safe::manifest::Batch::read(&t).unwrap();
        for s in batch.items.values() {
            assert!(
                !matches!(
                    s.state,
                    tidydrive::safe::manifest::State::Moving
                        | tidydrive::safe::manifest::State::PuttingBack
                        | tidydrive::safe::manifest::State::Purging
                        | tidydrive::safe::manifest::State::Planned
                ),
                "left half done: {:?}",
                s.state
            );
        }
    }
}

fn manifest_states(place: &Place) -> Vec<String> {
    let mut out = Vec::new();
    let bin = place.root().join(".tidydrive-safebin");
    let Ok(batches) = std::fs::read_dir(&bin) else {
        return out;
    };
    for b in batches {
        let t = std::fs::read(b.unwrap().path().join("manifest.jsonl")).unwrap_or_default();
        if let Some(batch) = tidydrive::safe::manifest::Batch::read(&t) {
            out.extend(batch.items.values().map(|s| s.state.word().to_string()));
        }
    }
    out
}

fn all_back(s: &Setup) {
    let o = tidy(s, &["safebin", "put-back-all"], None);
    assert!(o.status.success(), "{}", text(&o));
}

#[test]
fn cr01_stopped_after_about_to_move() {
    let s = setup(3);
    let before = tree(&s.place);
    let m = members(&s);
    let b = button(&s, &m);
    let o = tidy(
        &s,
        &["clean-up", "members", &m, "--confirm", &b],
        Some("journal_write:1"),
    );
    assert!(killed(&o), "{}", text(&o));
    // SB-04: the manifest and the index record were there before the first rename.
    let conn = tidydrive::db::open(&s.config.db_path()).unwrap();
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM bin_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 4);
    recover(&s);
    nothing_open(&s.place);
    assert!(
        manifest_states(&s.place).iter().all(|st| st == "not_moved"),
        "{:?}",
        manifest_states(&s.place)
    );
    tree_check(&s.place, &before, &[]);
    assert_eq!(
        tree(&s.place).len(),
        before.len(),
        "the file is in its old place"
    );
    history_ok(&s.config);
}

#[test]
fn cr02_stopped_after_the_rename() {
    let s = setup(3);
    let before = tree(&s.place);
    let m = members(&s);
    let b = button(&s, &m);
    let o = tidy(
        &s,
        &["clean-up", "members", &m, "--confirm", &b],
        Some("after_rename:2"),
    );
    assert!(killed(&o), "{}", text(&o));
    recover(&s);
    nothing_open(&s.place);
    let states = manifest_states(&s.place);
    assert_eq!(
        states.iter().filter(|s| *s == "in_bin").count(),
        2,
        "{states:?}"
    );
    tree_check(&s.place, &before, &[]);
    history_ok(&s.config);
    all_back(&s);
    tree_check(&s.place, &before, &[]);
    assert_eq!(
        bin_picture(&s.place)
            .values()
            .filter(|e| e.kind != "Directory")
            .count(),
        0
    );
}

#[test]
fn cr03_put_back_and_purge_stopped_half_way() {
    let s = setup(3);
    let before = tree(&s.place);
    let m = members(&s);
    let b = button(&s, &m);
    assert!(
        tidy(&s, &["clean-up", "members", &m, "--confirm", &b], None)
            .status
            .success()
    );
    for fp in ["put_back_rename:2", "after_put_back_rename:2"] {
        let o = tidy(&s, &["safebin", "put-back-all"], Some(fp));
        assert!(killed(&o), "{fp}: {}", text(&o));
        recover(&s);
        nothing_open(&s.place);
        tree_check(&s.place, &before, &[]);
        history_ok(&s.config);
    }
    all_back(&s);
    tree_check(&s.place, &before, &[]);
    // Purge: clean up again with 30 days, move the clock, stop while removing. The findings are
    // new ones since the put back (backlog 18, deploy 2), as many as before; what a stop left
    // out of the index comes with the next scan.
    let n = m.split(',').count();
    s.place.scan(&s.config);
    let m = members(&s);
    assert_eq!(m.split(',').count(), n, "every finding is there again");
    let b = button(&s, &m);
    assert!(
        tidy(&s, &["clean-up", "members", &m, "--confirm", &b], None)
            .status
            .success()
    );
    std::fs::write(&s.now_file, (T0 + 29 * 86_400).to_string()).unwrap();
    assert!(tidy(&s, &["safebin", "purge-due"], None).status.success());
    std::fs::write(&s.now_file, (T0 + 30 * 86_400 + 60).to_string()).unwrap();
    for fp in ["purge_announced:1", "purge_unlink:2"] {
        let o = tidy(&s, &["safebin", "purge-due"], Some(fp));
        assert!(killed(&o), "{fp}: {}", text(&o));
        recover(&s);
        nothing_open(&s.place);
        history_ok(&s.config);
    }
    assert!(tidy(&s, &["safebin", "purge-due"], None).status.success());
    assert!(
        manifest_states(&s.place)
            .iter()
            .all(|st| st == "purged" || st == "put_back" || st == "not_moved"),
        "{:?}",
        manifest_states(&s.place)
    );
    // What was removed for good were the extras; every kept copy is still there.
    let now = tree(&s.place);
    for (p, e) in &before {
        if p.starts_with(b"keep/") || p.starts_with(b"F/") {
            assert_eq!(now.get(p), Some(e), "{}", show(p));
        }
    }
}

#[test]
fn cr04_two_hundred_random_stops() {
    let s = setup(4);
    let before = tree(&s.place);
    let m = members(&s);
    let mut seed: u64 = 0x5eed_1234;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let mut stopped = 0;
    for round in 0..200 {
        let b = button(&s, &m);
        let at = 1 + next(14);
        let o = tidy(
            &s,
            &["clean-up", "members", &m, "--confirm", &b],
            Some(&format!("*:{at}")),
        );
        stopped += killed(&o) as u32;
        recover(&s);
        nothing_open(&s.place);
        tree_check(&s.place, &before, &[]);
        let at = 1 + next(10);
        let o = tidy(&s, &["safebin", "put-back-all"], Some(&format!("*:{at}")));
        stopped += killed(&o) as u32;
        recover(&s);
        nothing_open(&s.place);
        tree_check(&s.place, &before, &[]);
        all_back(&s);
        tree_check(&s.place, &before, &[]);
        let still: usize = bin_picture(&s.place)
            .values()
            .filter(|e| e.kind != "Directory")
            .count();
        assert_eq!(still, 0, "round {round}: everything is back");
        history_ok(&s.config);
    }
    assert!(stopped > 150, "most rounds were really stopped: {stopped}");
}

#[test]
fn cr05_a_damaged_index_refuses_moves_but_put_back_works() {
    let s = setup(3);
    let before = tree(&s.place);
    let m = members(&s);
    let b = button(&s, &m);
    assert!(
        tidy(&s, &["clean-up", "members", &m, "--confirm", &b], None)
            .status
            .success()
    );
    let db = s.config.db_path();
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db.display()));
    }
    let len = std::fs::metadata(&db).unwrap().len() as usize;
    std::fs::write(&db, vec![0x5a; len.max(8192)]).unwrap();
    let o = tidy(&s, &["clean-up", "sure", "--confirm", "x"], None);
    assert!(
        !o.status.success() && text(&o).contains("damaged"),
        "{}",
        text(&o)
    );
    let o = tidy(&s, &["safebin", "put-back-all"], None);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("Put back 5 files"), "{}", text(&o));
    tree_check(&s.place, &before, &[]);
    let _ = Path::new("");
}

#[test]
fn a_cut_off_clean_up_still_gets_its_history_line() {
    let s = setup(3);
    let m = members(&s);
    let b = button(&s, &m);
    let o = tidy(
        &s,
        &["clean-up", "members", &m, "--confirm", &b],
        Some("manifest:2"),
    );
    assert!(killed(&o), "{}", text(&o));
    recover(&s);
    let (lines, _) = History::new(&s.config.data_dir).read_all().unwrap();
    let cut = lines
        .iter()
        .find(|l| l.kind == "moved")
        .expect("a line about what had moved");
    assert!(
        cut.text.contains("was cut off") && cut.text.contains("2 files"),
        "{}",
        cut.text
    );
    assert_eq!(cut.detail["items"].as_array().unwrap().len(), 2);
    // Only once.
    recover(&s);
    let (lines, _) = History::new(&s.config.data_dir).read_all().unwrap();
    assert_eq!(lines.iter().filter(|l| l.kind == "moved").count(), 1);
    history_ok(&s.config);
}

/// The History lines of one kind.
fn lines_of(s: &Setup, kind: &str) -> Vec<tidydrive::safe::history::Line> {
    let (lines, _) = History::new(&s.config.data_dir).read_all().unwrap();
    lines.into_iter().filter(|l| l.kind == kind).collect()
}

/// A put back is done on the disk first and gets its line at its end. Stopped dead before that
/// line, or in the middle: the start writes it, naming what came back, and writes it once.
#[test]
fn a_put_back_stopped_before_its_history_line_gets_it_at_the_start() {
    let s = setup(3);
    let m = members(&s);
    let b = button(&s, &m);
    let run = ["clean-up", "members", &m, "--confirm", &b];
    assert!(tidy(&s, &run, None).status.success());
    // In the middle: the first item is back, the second was only about to be.
    let o = tidy(&s, &["safebin", "put-back-all"], Some("put_back_rename:2"));
    assert!(killed(&o), "{}", text(&o));
    recover(&s);
    let lines = lines_of(&s, "put_back");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].detail["items"].as_array().unwrap().len(), 1);
    // All of the rest are back, and not yet in History.
    let o = tidy(&s, &["safebin", "put-back-all"], Some("put_back_line:1"));
    assert!(killed(&o), "{}", text(&o));
    recover(&s);
    recover(&s);
    let lines = lines_of(&s, "put_back");
    assert_eq!(lines.len(), 2, "{lines:?}");
    // Three files, and folder G with two: one file came back before.
    assert!(
        lines[1].text.contains(": Put back ") && lines[1].who == lines[0].who,
        "{lines:?}"
    );
    let mut all: Vec<i64> = (lines.iter())
        .flat_map(|l| l.detail["items"].as_array().unwrap().clone())
        .map(|i| i["n"].as_i64().unwrap())
        .collect();
    all.sort_unstable();
    assert_eq!(all, [0, 1, 2, 3], "each thing in one line: {lines:?}");
    history_ok(&s.config);
}

/// The same for what is removed for good when its time is over.
#[test]
fn a_removal_stopped_before_its_history_line_gets_it_at_the_start() {
    let s = setup(3);
    let m = members(&s);
    let b = button(&s, &m);
    let run = ["clean-up", "members", &m, "--confirm", &b];
    assert!(tidy(&s, &run, None).status.success());
    std::fs::write(&s.now_file, (T0 + 29 * 86_400).to_string()).unwrap();
    assert!(tidy(&s, &["safebin", "purge-due"], None).status.success());
    std::fs::write(&s.now_file, (T0 + 30 * 86_400 + 60).to_string()).unwrap();
    let o = tidy(&s, &["safebin", "purge-due"], Some("purge_line:1"));
    assert!(killed(&o), "{}", text(&o));
    recover(&s);
    recover(&s);
    let lines = lines_of(&s, "purged");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].text.starts_with("Removed 4 items for good (")
            && lines[0].text.contains("their kept copies were checked"),
        "{lines:?}"
    );
    // A round that goes to its end is not said again at the next start.
    assert!(tidy(&s, &["safebin", "purge-due"], None).status.success());
    recover(&s);
    assert_eq!(lines_of(&s, "purged").len(), 1);
    history_ok(&s.config);
}

/// A put back and a removal that went to their end have their one line, and a start adds none.
#[test]
fn a_start_says_nothing_again_of_what_history_has() {
    let s = setup(3);
    let m = members(&s);
    let b = button(&s, &m);
    let run = ["clean-up", "members", &m, "--confirm", &b];
    assert!(tidy(&s, &run, None).status.success());
    std::fs::write(&s.now_file, (T0 + 29 * 86_400).to_string()).unwrap();
    assert!(tidy(&s, &["safebin", "purge-due"], None).status.success());
    std::fs::write(&s.now_file, (T0 + 30 * 86_400 + 60).to_string()).unwrap();
    assert!(tidy(&s, &["safebin", "purge-due"], None).status.success());
    recover(&s);
    assert_eq!(lines_of(&s, "purged").len(), 1);

    let s = setup(3);
    let m = members(&s);
    let b = button(&s, &m);
    let run = ["clean-up", "members", &m, "--confirm", &b];
    assert!(tidy(&s, &run, None).status.success());
    all_back(&s);
    let then = lines_of(&s, "put_back").len();
    recover(&s);
    assert_eq!(lines_of(&s, "put_back").len(), then);
}
