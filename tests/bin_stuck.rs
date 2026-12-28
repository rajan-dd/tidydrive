//! A thing in the Safe Bin that cannot be removed for good: it waits with its reason, the rest
//! of the round goes on, and the program always starts. A folder without the owner's write bit
//! is a real one; what only root can make (another user's folder, a locked file, a mount) is
//! played by a name (`failpoint::stuck`), and made for real in scripts/test-bin-stuck.sh.
//! Made-up names only.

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
use std::io::Write;
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tidydrive::config::Config;
use tidydrive::safe::back::Target;
use tidydrive::safe::manifest::{self, Batch, ItemState, Line, State};
use tidydrive::safe::{Engine, Who};

const DAY: i64 = 86_400;

/// What only root can make, by the name that plays it.
const PLAYED: [&str; 3] = [
    "test-stuck-other-user",
    "test-stuck-locked",
    "test-stuck-mount",
];

fn mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Item 0 is the folder `Old/F` with `inside(<the folder>)` done to it, item 1 the file
/// `Old/z.bin`; each has a whole kept copy in `Keep`.
struct Bin {
    place: Place,
    config: Config,
    batch: String,
}

fn fill(dir: &Path) {
    for (rel, seed) in [("a.bin", 1), ("sub/b.bin", 2), ("sub/c.bin", 3)] {
        put_on(dir, rel, &noise(seed, 900));
    }
}

fn planted(name: Option<&str>) -> Bin {
    let place = Place::new();
    let config = place.config(&safety_extra(""));
    for top in ["Keep/F", "Old/F"] {
        let dir = place.root().join(top);
        fill(&dir);
        if let Some(name) = name {
            put_on(&dir, &format!("sub/{name}/d.bin"), &noise(4, 900));
        }
    }
    place.put("Keep/z.bin", &noise(9, 700));
    place.put("Old/z.bin", &noise(9, 700));
    drop(place.scan(&config));
    let batch = plant_binned(
        &place,
        &[b"Old/F", b"Old/z.bin"],
        &[Some(b"Keep/F"), Some(b"Keep/z.bin")],
        30,
        T0,
    )
    .batch;
    Bin {
        place,
        config,
        batch,
    }
}

impl Bin {
    fn dir(&self) -> PathBuf {
        self.place
            .root()
            .join(".tidydrive-safebin")
            .join(&self.batch)
    }
    fn item(&self, n: u32) -> PathBuf {
        self.dir().join("items").join(n.to_string())
    }
    fn read(&self) -> Batch {
        Batch::read(&std::fs::read(self.dir().join("manifest.jsonl")).unwrap()).unwrap()
    }
    fn state(&self, n: u32) -> ItemState {
        self.read().items[&n].clone()
    }
    fn held(&self, n: u32) -> String {
        self.state(n).held.unwrap_or_default()
    }
    fn add(&self, lines: &[Line]) {
        let mut f = std::fs::File::options()
            .append(true)
            .open(self.dir().join("manifest.jsonl"))
            .unwrap();
        for l in lines {
            f.write_all(&manifest::encode(l)).unwrap();
            f.write_all(b"\n").unwrap();
        }
    }
    /// As the program before this one left it: "purging" is its last word.
    fn left_purging(&self) {
        self.add(&[
            Line::Announced {
                n: 0,
                at: T0 + 29 * DAY,
            },
            Line::Purging {
                n: 0,
                at: T0 + 30 * DAY,
            },
        ]);
    }
    /// The day before (which announces it) and the day itself.
    fn due(&self) -> (Engine, std::sync::Arc<tidydrive::safe::clock::FakeClock>) {
        let (engine, clock) = engine(&self.config);
        clock.set(T0 + 29 * DAY);
        engine.purge_due().unwrap();
        clock.set(T0 + 30 * DAY);
        (engine, clock)
    }
    fn delete_now(&self, engine: &Engine, n: u32) -> anyhow::Result<String> {
        let (words, _) = engine.delete_words(&self.batch, n)?;
        engine.delete_now(&Who::Owner, &self.batch, n, &words)
    }
    fn put_back(&self, engine: &Engine, n: u32) -> tidydrive::safe::back::PutBackOutcome {
        engine
            .put_back(&Who::Owner, Target::Item(&self.batch, n))
            .unwrap()
    }
}

/// The real program on this data folder: up and answering, or a panic with its log.
fn start(b: &Bin, port: u16, env: &[(&str, String)]) -> Server {
    let (path, _) = config_file(&b.place, "data", port, "", &safety_extra(""));
    let mut server = launch(&path, port, env);
    let end = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        let ended = server.child.try_wait().unwrap();
        assert!(
            ended.is_none() && Instant::now() < end,
            "the program did not start: {}",
            std::fs::read_to_string(&server.log).unwrap()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    server
}

fn starts(b: &Bin) -> (Server, String) {
    let now = b.place.dir.path().join("now");
    std::fs::write(&now, (T0 + 30 * DAY).to_string()).unwrap();
    let env = [("TIDYDRIVE_FAKE_NOW_FILE", now.display().to_string())];
    let server = start(b, free_port(), &env);
    let owner = server.login();
    (server, owner)
}

// ---- A sub-folder without the owner's write bit (no root needed) ----

#[test]
fn a_folder_without_the_write_bit_goes_in_the_round() {
    let b = planted(None);
    mode(&b.item(0).join("sub"), 0o555);
    let (engine, _) = b.due();
    let out = engine.purge_due().unwrap();
    assert_eq!((out.purged, out.held), (2, 0), "{}", b.held(0));
    assert!(!b.item(0).exists() && !b.item(1).exists());
    engine.recover().unwrap();
}

#[test]
fn a_folder_without_any_owner_bit_goes_with_delete_now() {
    for bits in [0o555, 0o500] {
        let b = planted(None);
        mode(&b.item(0).join("sub"), bits);
        mode(&b.item(0), bits);
        let (engine, _) = engine(&b.config);
        b.delete_now(&engine, 0).unwrap();
        assert_eq!(b.state(0).state, State::Purged);
        assert!(!b.item(0).exists());
        assert_eq!(b.state(1).state, State::Moved, "only that item");
        engine.recover().unwrap();
    }
}

#[test]
fn a_removal_the_older_program_could_not_finish_is_finished_at_the_start() {
    let b = planted(None);
    mode(&b.item(0).join("sub"), 0o555);
    std::fs::remove_file(b.item(0).join("a.bin")).unwrap();
    b.left_purging();
    let (_server, _) = starts(&b);
    assert_eq!(b.state(0).state, State::Purged, "{}", b.held(0));
    assert!(!b.item(0).exists());
}

// ---- What cannot be removed: the round, Delete now, and the start after it ----

#[test]
fn a_stuck_item_waits_whole_and_the_round_goes_on() {
    for name in PLAYED {
        let b = planted(Some(name));
        mode(&b.item(0).join("sub"), 0o555);
        let (engine, clock) = b.due();
        let out = engine.purge_due().unwrap();
        assert_eq!((out.purged, out.held), (1, 1), "{name}");
        assert!(!b.item(1).exists(), "{name}: the other item went");
        let s = b.state(0);
        assert_eq!(s.state, State::Moved, "{name}");
        let why = s.held.clone().unwrap_or_default();
        assert!(
            why.starts_with("it cannot be removed now: ") && why.contains(name),
            "{why}"
        );
        // Whole, with its own permissions, and no word that a removal was begun.
        assert_eq!(content_of(&b.item(0)).0, s.item.hash, "{name}");
        let bits = std::fs::metadata(b.item(0).join("sub")).unwrap();
        assert_eq!(bits.permissions().mode() & 0o777, 0o555, "{name}");
        let text = std::fs::read_to_string(b.dir().join("manifest.jsonl")).unwrap();
        let begun = |l: &&str| l.contains("\"purging\"") && l.contains("\"n\":0");
        assert_eq!(text.lines().filter(begun).count(), 0, "{name}");
        let told = |t: &&String| t.contains(name);
        assert_eq!(history_texts(&b.config).iter().filter(told).count(), 1);
        // Not tried at each round, but once a day; said in History only once.
        let lines = |b: &Bin| std::fs::read(b.dir().join("manifest.jsonl")).unwrap().len();
        let before = lines(&b);
        clock.set(T0 + 30 * DAY + 3600);
        engine.purge_due().unwrap();
        assert_eq!(lines(&b), before, "{name}: an hour later nothing is tried");
        clock.set(T0 + 31 * DAY);
        engine.purge_due().unwrap();
        assert!(lines(&b) > before, "{name}: a day later it is");
        assert_eq!(history_texts(&b.config).iter().filter(told).count(), 1);
        engine.recover().unwrap();
        // What was in the way is gone: it goes at the next try.
        mode(&b.item(0).join("sub").join(name), 0o777);
        clock.set(T0 + 32 * DAY);
        let out = engine.purge_due().unwrap();
        assert_eq!((out.purged, out.held), (1, 0), "{name}: {}", b.held(0));
        assert!(!b.item(0).exists(), "{name}");
    }
}

#[test]
fn delete_now_of_a_stuck_item_says_why_and_the_program_starts() {
    for name in PLAYED {
        let b = planted(Some(name));
        let (engine, _) = engine(&b.config);
        let e = b.delete_now(&engine, 0).unwrap_err();
        let said = e
            .downcast::<tidydrive::safe::Refusal>()
            .expect("words for the person, not a fault")
            .text;
        assert!(said.contains("cannot be removed now"), "{name}: {said}");
        assert_eq!(b.state(0).state, State::Moved, "{name}");
        b.delete_now(&engine, 1).unwrap();
        // It can be put back whole.
        drop(engine);
        let (server, owner) = starts(&b);
        let page = server.get("/api/safebin", &owner).json();
        let row = &page["items"][0];
        assert_eq!(row["state"], "in_bin", "{page}");
        assert!(row["held"].as_str().unwrap().contains(name), "{page}");
        drop(server);
        let (engine, _) = safe_kit::engine(&b.config);
        let out = b.put_back(&engine, 0);
        assert_eq!(out.back.len(), 1, "{:?}", out.not_back);
        assert!(!out.back[0].changed_in_bin, "{}", out.text);
    }
}

#[test]
fn a_removal_refused_at_the_last_step_is_held_too() {
    let b = planted(Some("test-stuck-late"));
    let (engine, clock) = b.due();
    let out = engine.purge_due().unwrap();
    assert_eq!((out.purged, out.held), (1, 1));
    assert_eq!(b.state(0).state, State::Moved);
    assert!(b.held(0).contains("cannot be removed now"), "{}", b.held(0));
    engine.recover().unwrap();
    mode(&b.item(0).join("sub/test-stuck-late"), 0o777);
    clock.set(T0 + 31 * DAY);
    engine.purge_due().unwrap();
    assert!(!b.item(0).exists(), "{}", b.held(0));
}

/// A read error says nothing about what the item holds: it waits as the others, a day.
#[test]
fn an_item_that_cannot_be_read_waits_and_goes_later() {
    let b = planted(None);
    mode(&b.item(0).join("sub/b.bin"), 0);
    let (engine, clock) = b.due();
    let out = engine.purge_due().unwrap();
    assert_eq!((out.purged, out.held), (1, 1));
    assert!(b.held(0).contains("cannot be removed now"), "{}", b.held(0));
    mode(&b.item(0).join("sub/b.bin"), 0o644);
    clock.set(T0 + 31 * DAY);
    assert_eq!(engine.purge_due().unwrap().purged, 1, "{}", b.held(0));
}

// ---- The state the older program left: "purging", and a part of it gone ----

#[test]
fn the_program_starts_with_an_item_left_purging_and_never_offers_it_as_whole() {
    let b = planted(Some("test-stuck-other-user"));
    std::fs::remove_file(b.item(0).join("a.bin")).unwrap();
    b.left_purging();
    let (server, owner) = starts(&b);
    let page = server.get("/api/safebin", &owner).json();
    let row = &page["items"][0];
    let held = row["held"].as_str().unwrap_or_default().to_string();
    assert!(held.contains("a part of it is gone"), "{page}");
    drop(server);
    // Its kept copy has all of it: that one is named, and nothing less comes back.
    let (engine, clock) = engine(&b.config);
    let out = b.put_back(&engine, 0);
    assert!(out.back.is_empty(), "{}", out.text);
    let said = out.not_back.join(" ");
    assert!(
        said.contains("a part of it is gone") && said.contains("Keep/F"),
        "{said}"
    );
    // Without it, what is left comes back, and the words say that a part is gone.
    std::fs::remove_file(b.place.root().join("Keep/F/a.bin")).unwrap();
    clock.set(T0 + 40 * DAY);
    engine.purge_due().unwrap();
    assert!(b.item(0).exists(), "the last of it is never removed");
    let out = b.put_back(&engine, 0);
    assert_eq!(out.back.len(), 1, "{:?}", out.not_back);
    assert!(
        out.text.contains("only a part of Old/F is back"),
        "{}",
        out.text
    );
    assert!(exists(&b.place, "Old/F/sub/b.bin"));
}

/// The kept copy of an item that waits stays guarded: it is checked before each try.
#[test]
fn a_stuck_item_does_not_go_when_its_kept_copy_went() {
    let b = planted(Some("test-stuck-locked"));
    let (engine, clock) = b.due();
    engine.purge_due().unwrap();
    std::fs::remove_dir_all(b.place.root().join("Keep/F")).unwrap();
    mode(&b.item(0).join("sub/test-stuck-locked"), 0o777);
    for d in 31..35 {
        clock.set(T0 + d * DAY);
        engine.purge_due().unwrap();
    }
    assert!(b.item(0).exists());
    assert!(b.held(0).contains("kept copy"), "{}", b.held(0));
}

/// A batch whose books cannot be written waits alone; the page and the doctor say it.
#[test]
fn a_batch_that_cannot_be_finished_waits_and_the_others_go_on() {
    let mut b = planted(None);
    b.left_purging();
    let first = b.batch.clone();
    let books = b.dir().join("manifest.jsonl");
    b.place.put("Old/y.bin", &noise(9, 700));
    let (paths, keepers): (&[&[u8]], &[Option<&[u8]>]) = (&[b"Old/y.bin"], &[Some(b"Keep/z.bin")]);
    b.batch = plant_binned(&b.place, paths, keepers, 1, T0 + 28 * DAY).batch;
    mode(&books, 0o444);
    let (server, owner) = starts(&b);
    let page = server.get("/api/safebin", &owner).json();
    let waits = page["waits"].to_string();
    assert!(waits.contains(&first), "{page}");
    drop(server);
    let (engine, clock) = engine(&b.config);
    // Announced by the program's own round at day 30.
    clock.set(T0 + 31 * DAY);
    engine.purge_due().unwrap();
    assert_eq!(b.state(0).state, State::Purged, "the other batch goes on");
    // Written again: the start finishes it, and nothing waits any more.
    mode(&books, 0o644);
    drop(engine);
    let (server, owner) = starts(&b);
    let page = server.get("/api/safebin", &owner).json();
    assert_eq!(page["waits"], json!([]), "{page}");
    let read = std::fs::read(&books).unwrap();
    assert_eq!(
        Batch::read(&read).unwrap().items[&0].state,
        State::Purged,
        "{page}"
    );
}

// ---- What is added or changed while an item waits is never taken with it ----

/// Says what was done to the item, and what must still be there with its content.
const CHANGES: [(&str, &str); 3] = [
    ("sub/new.bin", "added"),
    ("sub/b.bin", "changed"),
    ("sub/more/deep.bin", "added below"),
];

/// Another content of the same size where the kept copy has one.
fn change(item: &Path, rel: &str) -> Vec<u8> {
    let content = noise(77, 900);
    put_on(item, rel, &content);
    content
}

#[test]
fn what_was_added_or_changed_while_it_waits_stays() {
    for (rel, what) in CHANGES {
        let b = planted(Some("test-stuck-late"));
        let (engine, clock) = b.due();
        assert_eq!(engine.purge_due().unwrap().held, 1, "{what}");
        let content = change(&b.item(0), rel);
        mode(&b.item(0).join("sub/test-stuck-late"), 0o777);
        for d in 31..34 {
            clock.set(T0 + d * DAY);
            assert_eq!(engine.purge_due().unwrap().purged, 0, "{what}");
        }
        assert_eq!(b.held(0), "it changed while in the Safe Bin", "{what}");
        assert_eq!(std::fs::read(b.item(0).join(rel)).unwrap(), content);
        // Delete now asks for the words of a last copy; the ordinary ones do nothing.
        let (words, warning) = engine.delete_words(&b.batch, 0).unwrap();
        assert_eq!(words, "delete the last copy", "{what}: {warning}");
        let r = engine.delete_now(&Who::Owner, &b.batch, 0, "delete for good");
        assert!(r.is_err() && b.item(0).join(rel).exists(), "{what}");
        // Put back brings it, though the kept copy is good.
        let out = b.put_back(&engine, 0);
        assert_eq!(out.back.len(), 1, "{what}: {:?}", out.not_back);
        assert!(out.back[0].changed_in_bin, "{what}: {}", out.text);
        let back = b.place.root().join("Old/F").join(rel);
        assert_eq!(std::fs::read(back).unwrap(), content, "{what}");
    }
}

#[test]
fn what_was_added_or_changed_in_an_item_left_purging_stays() {
    for (rel, what) in CHANGES {
        let b = planted(None);
        std::fs::remove_file(b.item(0).join("a.bin")).unwrap();
        b.left_purging();
        let content = change(&b.item(0), rel);
        let (_server, _) = starts(&b);
        assert_eq!(b.state(0).state, State::Moved, "{what}");
        assert_eq!(b.held(0), "it changed while in the Safe Bin", "{what}");
        assert_eq!(std::fs::read(b.item(0).join(rel)).unwrap(), content);
    }
}

// ---- The review of the first half ----

/// Nothing went after all: the folders have their own permissions again.
#[test]
fn a_late_refusal_leaves_the_permissions_as_they_were() {
    let b = planted(Some("test-stuck-late"));
    // Only that one thing is in it, so that it is the first to be tried.
    for top in [b.item(0), b.place.root().join("Keep/F")] {
        for rel in ["a.bin", "sub/b.bin", "sub/c.bin"] {
            std::fs::remove_file(top.join(rel)).unwrap();
        }
    }
    let (hash, files, bytes) = content_of(&b.item(0));
    let mut item = b.state(0).item;
    (item.hash, item.files, item.bytes) = (hash, files, bytes);
    let text = std::fs::read_to_string(b.dir().join("manifest.jsonl")).unwrap();
    let new: Vec<String> = text
        .lines()
        .map(
            |l| match l.contains("\"t\":\"item\"") && l.contains("\"n\":0,") {
                true => String::from_utf8(manifest::encode(&Line::Item(item.clone()))).unwrap(),
                false => l.to_string(),
            },
        )
        .collect();
    std::fs::write(b.dir().join("manifest.jsonl"), new.join("\n") + "\n").unwrap();
    let sub = b.item(0).join("sub");
    mode(&sub, 0o555);
    let (engine, _) = b.due();
    assert_eq!(engine.purge_due().unwrap().held, 1);
    assert!(b.held(0).contains("no permission"), "{}", b.held(0));
    assert!(sub.join("test-stuck-late/d.bin").exists());
    let bits = std::fs::metadata(&sub).unwrap().permissions().mode();
    assert_eq!(bits & 0o777, 0o555);
}

/// The cheap look comes first: while something is in the way, the kept copy is not read.
#[test]
fn a_stuck_item_and_its_kept_copy_are_not_read_each_day() {
    let b = planted(Some("test-stuck-locked"));
    let (engine, clock) = b.due();
    engine.purge_due().unwrap();
    let why = b.held(0);
    let kept = b.place.root().join("Keep/F/a.bin");
    mode(&kept, 0);
    clock.set(T0 + 31 * DAY);
    engine.purge_due().unwrap();
    mode(&kept, 0o644);
    assert_eq!(b.held(0), why);
}

/// The warning of the start stays until the index copy of that batch is right again.
#[test]
fn the_first_round_does_not_clear_what_the_start_could_not_write() {
    let b = planted(None);
    let conn = tidydrive::db::open(&b.config.db_path()).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER no_bin BEFORE INSERT ON bin_items BEGIN SELECT RAISE(ABORT,'made up'); END",
    )
    .unwrap();
    let (engine, clock) = engine(&b.config);
    engine.recover().unwrap();
    let waits = || -> String {
        conn.query_row(
            "SELECT value FROM settings WHERE key='bin_waits'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert!(waits().contains(&b.batch), "{}", waits());
    clock.set(T0 + 3600);
    engine.purge_due().unwrap();
    assert!(waits().contains(&b.batch), "{}", waits());
    conn.execute_batch("DROP TRIGGER no_bin").unwrap();
    engine.purge_due().unwrap();
    assert_eq!(waits(), "{}");
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM bin_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 2);
}

/// A put back whose books cannot be read and whose place cannot be looked at: what stands there
/// may be a kept copy that is not saved, so nothing goes in that round.
#[test]
fn a_put_back_that_cannot_be_looked_at_stops_the_round() {
    let mut b = planted(None);
    let first = b.dir();
    b.add(&[Line::PuttingBack {
        n: 0,
        at: T0,
        to: hex_of(b"Shut/F"),
    }]);
    b.place.put("Shut/x.bin", &noise(5, 10));
    b.place.put("Old/y.bin", &noise(9, 700));
    let (paths, keepers): (&[&[u8]], &[Option<&[u8]>]) = (&[b"Old/y.bin"], &[Some(b"Keep/z.bin")]);
    b.batch = plant_binned(&b.place, paths, keepers, 30, T0 + 1).batch;
    let shut = b.place.root().join("Shut");
    mode(&first.join("items"), 0);
    mode(&shut, 0);
    let (engine, clock) = engine(&b.config);
    clock.set(T0 + 40 * DAY);
    let round = engine.purge_due();
    mode(&first.join("items"), 0o755);
    mode(&shut, 0o755);
    assert!(round.is_err(), "{round:?}");
    assert_eq!(b.state(0).state, State::Moved);
}

/// A delete job that was running when the program stopped, and had made this batch.
fn delete_job(b: &Bin) {
    let conn = tidydrive::db::open(&b.config.db_path()).unwrap();
    conn.execute(
        "INSERT INTO file_jobs(id,action,who,state,step,body,result,place_from,place_to,created,expires,files,bytes)
         VALUES(1,'delete','{\"key\":\"owner\",\"name\":\"Sam\",\"id\":0,\"folders\":[]}','running','delete','{}',?1,'archive','archive',1,1,2,3400)",
        [json!({"batch": b.batch}).to_string()],
    )
    .unwrap();
}

/// What waits, as the index has it (the page cannot be made while the Safe Bin cannot be opened).
fn noted(b: &Bin) -> String {
    let conn = tidydrive::db::open(&b.config.db_path()).unwrap();
    let sql = "SELECT coalesce((SELECT value FROM settings WHERE key='bin_waits'),'')";
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// The job still waits a while after the start, and that is written down.
fn job_waits(b: &Bin, server: &Server, owner: &str) {
    std::thread::sleep(Duration::from_millis(1500));
    let now = server.get("/api/files/jobs/1", owner).json();
    assert_eq!(now["state"], "running", "{now}");
    assert!(noted(b).contains("File job 1"), "{}", noted(b));
}

/// A delete job over a batch that cannot be finished waits with it: it never ends as "Nothing
/// was moved". Once the batch is finished the job goes on, without a new start.
#[test]
fn a_delete_job_waits_for_its_batch() {
    let b = planted(None);
    b.add(&[Line::PuttingBack {
        n: 1,
        at: T0,
        to: hex_of(b"Old/z.bin"),
    }]);
    let books = b.dir().join("manifest.jsonl");
    mode(&books, 0o444);
    delete_job(&b);
    let (server, owner) = starts(&b);
    job_waits(&b, &server, &owner);
    // The books can be written again, and the next action on the Safe Bin finishes the batch.
    mode(&books, 0o644);
    let ask = json!({"batch": b.batch, "n": 0, "typed": "delete for good"});
    let r = server.post("/api/safebin/delete-now", &owner, &ask.to_string());
    assert_eq!(r.code, 200, "{}", text(&r));
    server.wait_for(&owner, "/api/files/jobs/1", |j| j["state"] != "running");
    let page = server.get("/api/safebin", &owner).json();
    assert_eq!(page["waits"], json!([]), "{page}");
}

/// The same when the start did not come to any batch; Stop ends such a job at once, and says
/// that what it moved is in the Safe Bin.
#[test]
fn a_delete_job_waits_when_no_batch_was_gone_through_and_stop_ends_it() {
    let b = planted(None);
    delete_job(&b);
    let bin = b.place.root().join(".tidydrive-safebin");
    mode(&bin, 0);
    let (server, owner) = starts(&b);
    job_waits(&b, &server, &owner);
    let r = server.post(
        "/api/files/jobs/stop",
        &owner,
        &json!({"id": 1}).to_string(),
    );
    let job = server.get("/api/files/jobs/1", &owner).json();
    mode(&bin, 0o700);
    assert_eq!((r.code, r.json()["state"].as_str()), (200, Some("stopped")));
    assert_eq!(job["state"], "stopped", "{job}");
    let said = job.to_string();
    assert!(said.contains("What it moved is in the Safe Bin"), "{said}");
    assert!(!noted(&b).contains("File job 1"), "{}", noted(&b));
}

/// A move from the Archive to a drive that was cut while its originals went to the Safe Bin.
fn move_to_drive(b: &Bin, state: &str) {
    let of = |place: &str, path: &str, folder: bool| {
        json!({"r": {"place": place, "rel": hex_of(path.as_bytes())}, "place": place,
               "path": hex_of(path.as_bytes()), "shown": path, "folder": folder,
               "dev": 1, "ino": 1, "size": null, "mtime_ns": null})
    };
    let drive = format!("drive:{KEY}");
    let plan = json!({
        "by": "owner", "action": "move", "things": [of("archive", "Old/F", true)],
        "to": of(&drive, "Trip", true), "name": null, "days": null, "instant": false,
        "needs_dialog": true, "typed": false, "button": "Move", "lines": [], "files": 3,
        "bytes": 2700, "counting": false, "problem": "", "left_out": [],
    });
    let conn = tidydrive::db::open(&b.config.db_path()).unwrap();
    conn.execute(
        "INSERT INTO file_jobs(id,action,who,state,step,body,result,place_from,place_to,drive_from,drive_to,created,expires,files,bytes)
         VALUES(1,'move','{\"key\":\"owner\",\"name\":\"Sam\",\"id\":0,\"folders\":[]}',?1,'bin',?2,?3,'archive',?4,'',?5,1,1,3,2700)",
        [state, &plan.to_string(), &json!({"batch": b.batch}).to_string(), &drive, KEY],
    )
    .unwrap();
}

/// Such a move, stopped while its batch waits or asked to stop before the restart, never says
/// that the originals stayed: its line names the batch.
#[test]
fn a_stopped_move_to_a_drive_names_the_batch_of_its_originals() {
    for state in ["running", "stopping"] {
        let b = planted(None);
        move_to_drive(&b, state);
        let bin = b.place.root().join(".tidydrive-safebin");
        mode(&bin, 0);
        let (server, owner) = starts(&b);
        if state == "running" {
            job_waits(&b, &server, &owner);
            let r = server.post(
                "/api/files/jobs/stop",
                &owner,
                &json!({"id": 1}).to_string(),
            );
            assert_eq!(r.code, 200, "{}", text(&r));
        }
        let job = server.wait_for(&owner, "/api/files/jobs/1", |j| j["state"] == "stopped");
        mode(&bin, 0o700);
        let line = last_history(&b.config);
        for said in [job["message"].as_str().unwrap_or_default(), &line] {
            assert!(!said.contains("originals stayed"), "{state}: {said}");
            assert!(
                said.contains("is in the Archive's Safe Bin") && said.contains(&b.batch),
                "{state}: {said}"
            );
        }
    }
}

// ---- A drive's own Safe Bin ----

const KEY: &str = "7e57d71e_fde44e5888ba";
const PLACE: &str = "bin:7e57d71e_fde44e5888ba";

fn now() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.unwrap().as_secs() as i64
}

fn files_in(dir: &Path) -> usize {
    let all = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path());
    all.map(|p| if p.is_dir() { files_in(&p) } else { 1 }).sum()
}

struct Drive {
    b: Bin,
    drive: PathBuf,
    _helper: FakeDrives,
    path: PathBuf,
    server: Server,
    owner: String,
}

impl Drive {
    /// `Cam/Trip` (with `inside`) and `Cam/z.jpg` are in the drive's Safe Bin.
    fn new(inside: &str) -> Drive {
        Drive::with(inside, 0, "")
    }

    /// The same, with `more` other files in `Cam/Trip`, and a step that fails (TIDYDRIVE_FAILSTEP).
    fn with(inside: &str, more: usize, fails: &str) -> Drive {
        let place = Place::new();
        place.put("Photos/a.jpg", &noise(1, 1000));
        let drives = place.dir.path().join("drives");
        let drive = drives.join("Test Drive (7E57D71E)");
        std::fs::create_dir_all(&drive).unwrap();
        put_on(&drive, "Cam/Trip/a.jpg", b"aaaa");
        put_on(&drive, &format!("Cam/Trip/{inside}/b.jpg"), b"bbbbb");
        for i in 0..more {
            put_on(&drive, &format!("Cam/Trip/more{i}.jpg"), b"m");
        }
        put_on(&drive, "Cam/z.jpg", b"zz");
        let socket = place.dir.path().join("drives.sock");
        let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-rw", "exfat")]);
        let port = free_port();
        let more = format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            socket.display(),
            drives.display()
        );
        let (path, config) = config_file(&place, "data", port, "", &more);
        let (server, owner) = Drive::up(&path, port, &drive, fails);
        server.scan(&owner);
        let things: Vec<Value> = ["Cam/Trip", "Cam/z.jpg"]
            .iter()
            .map(|p| json!({"place": format!("drive:{KEY}"), "rel": hex_of(p.as_bytes())}))
            .collect();
        let ask = json!({"ask": {"kind": "things", "things": things}, "days": 30});
        let plan = server.post("/api/cleanup/plan", &owner, &ask.to_string());
        assert_eq!(plan.code, 200, "{}", text(&plan));
        let plan = plan.json();
        let run = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
        let r = server.post("/api/cleanup/run", &owner, &run.to_string());
        assert_eq!(r.code, 200, "{}", text(&r));
        let job = format!("/api/files/jobs/{}", r.json()["job"]);
        let job = server.wait_for(&owner, &job, |j| {
            matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
        });
        assert_eq!(job["state"], "done", "{job}");
        let batch = std::fs::read_dir(drive.join(".tidydrive-safebin"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .find(|n| n != "READ ME.txt")
            .unwrap();
        Drive {
            b: Bin {
                place,
                config,
                batch,
            },
            drive,
            _helper: helper,
            path,
            server,
            owner,
        }
    }

    fn up(path: &PathBuf, port: u16, drive: &Path, fails: &str) -> (Server, String) {
        let env = [
            ("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string()),
            ("TIDYDRIVE_FAILSTEP", fails.to_string()),
        ];
        let server = launch(path, port, &env);
        let end = Instant::now() + Duration::from_secs(20);
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < end, "the server did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        let owner = server.login();
        (server, owner)
    }

    fn dir(&self) -> PathBuf {
        self.drive.join(".tidydrive-safebin").join(&self.b.batch)
    }

    /// The drive's section of the page; Null when it has none.
    fn section(&self) -> Value {
        let page = self.server.get("/api/safebin", &self.owner).json();
        let all = page["drives"].as_array().unwrap();
        let found = all.iter().find(|d| d["place"] == PLACE);
        found.cloned().unwrap_or_default()
    }

    fn rows(&self) -> Vec<Value> {
        let rows = self.section()["rows"].as_array().cloned();
        rows.unwrap_or_default()
    }

    fn row(&self, path: &str) -> Value {
        let rows = self.rows();
        let found = rows.iter().find(|r| r["path"] == path);
        found.cloned().unwrap_or_else(|| panic!("{path}: {rows:?}"))
    }

    fn act(&self, what: &str, row: Option<&Value>) -> Reply {
        let mark = self.section()["mark"].clone();
        let mut body = json!({"place": PLACE, "typed": "delete for good", "mark": mark});
        if let Some(row) = row {
            body["batch"] = row["batch"].clone();
            body["n"] = row["n"].clone();
            body["held"] = row["heldMark"].clone();
        } else {
            body["shown"] = self.section()["shown"].clone();
        }
        self.server.post(
            &format!("/api/safebin/{what}"),
            &self.owner,
            &body.to_string(),
        )
    }

    /// Stops the program, writes "purging" for the folder as a cut removal leaves it, takes one
    /// file of it away, and starts the program again.
    fn cut(&mut self, n: &Value) {
        self.cut_and(n, |_| {});
    }

    /// The same, and then somebody does `change` to what is left of it.
    fn cut_and(&mut self, n: &Value, change: impl FnOnce(&Path)) {
        let _ = self.server.child.kill();
        let _ = self.server.child.wait();
        let mut f = std::fs::File::options()
            .append(true)
            .open(self.dir().join("manifest.jsonl"))
            .unwrap();
        writeln!(f, "{}", json!({"t": "purging", "n": n, "at": now()})).unwrap();
        let item = self.dir().join(format!("items/{n}"));
        std::fs::remove_file(item.join("a.jpg")).unwrap();
        change(&item);
        let (server, owner) = Drive::up(&self.path, self.server.port, &self.drive, "");
        self.server = server;
        self.owner = owner;
    }

    fn history(&self) -> String {
        history_texts(&self.b.config).join("\n")
    }
}

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

#[test]
fn a_drive_folder_without_the_write_bit_goes() {
    let d = Drive::new("sub");
    let row = d.row("Cam/Trip");
    mode(&d.dir().join(format!("items/{}/sub", row["n"])), 0o555);
    let r = d.act("delete-shown", Some(&row));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(d.rows().len(), 1);
}

#[test]
fn a_stuck_item_on_a_drive_waits_and_empty_goes_on() {
    for name in PLAYED {
        let d = Drive::new(name);
        let row = d.row("Cam/Trip");
        let r = d.act("delete-shown", Some(&row));
        assert_eq!(r.code, 409, "{name}: {}", text(&r));
        assert!(text(&r).contains("cannot be removed now"), "{}", text(&r));
        let r = d.act("empty-shown", None);
        assert_eq!(r.code, 200, "{name}: {}", text(&r));
        assert!(
            text(&r).contains("1 item cannot be removed now"),
            "{}",
            text(&r)
        );
        let row = d.row("Cam/Trip");
        assert_eq!(d.rows().len(), 1, "{name}: the other one went");
        assert!(row["held"].as_str().unwrap().contains(name), "{row}");
        let r = d.act("put-back", Some(&row));
        assert_eq!(r.code, 200, "{}", text(&r));
        assert!(text(&r).contains("Cam/Trip is back."), "{}", text(&r));
        assert!(d.drive.join("Cam/Trip/a.jpg").exists());
    }
}

/// A removal that was cut off is finished at the first change, with one line in History.
#[test]
fn a_cut_removal_on_a_drive_is_finished_and_told() {
    let mut d = Drive::new("sub");
    let n = d.row("Cam/Trip")["n"].clone();
    d.cut(&n);
    let row = d.row("Cam/Trip");
    assert!(
        row["held"]
            .as_str()
            .unwrap()
            .contains("could not be removed")
            && row["canAct"] == false,
        "{row}"
    );
    // The page's Empty counts and sends only what waits.
    let section = d.section();
    assert_eq!(section["items"], 1, "{section}");
    let r = d.act("put-back", Some(&d.row("Cam/z.jpg")));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(d.rows().is_empty(), "{:?}", d.rows());
    let told = d.history();
    assert_eq!(told.matches("was cut off").count(), 1, "{told}");
}

/// One that cannot be finished is in the bin again, and is never offered as whole.
#[test]
fn a_cut_removal_on_a_drive_that_cannot_be_finished_says_a_part_is_gone() {
    let mut d = Drive::new("test-stuck-locked");
    let n = d.row("Cam/Trip")["n"].clone();
    d.cut(&n);
    let r = d.act("delete-shown", Some(&d.row("Cam/z.jpg")));
    assert_eq!(r.code, 200, "{}", text(&r));
    let row = d.row("Cam/Trip");
    assert!(
        row["held"]
            .as_str()
            .unwrap()
            .starts_with("a part of it is gone")
            && row["canAct"] == true,
        "{row}"
    );
    assert!(
        d.history().contains("could not be removed"),
        "{}",
        d.history()
    );
    let r = d.act("put-back", Some(&row));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(
        text(&r).contains("Only a part of Cam/Trip is back"),
        "{}",
        text(&r)
    );
}

/// A folder that lost a part is never told as "Nothing was removed", and History has a line.
/// (The order in the folder is the disk's: with 80 other files, some go before the stuck one.)
#[test]
fn a_part_that_went_on_a_drive_is_told() {
    let d = Drive::with("test-stuck-late", 80, "");
    let row = d.row("Cam/Trip");
    let item = d.dir().join(format!("items/{}", row["n"]));
    let r = d.act("delete-shown", Some(&d.row("Cam/z.jpg")));
    assert_eq!(r.code, 200, "{}", text(&r));
    let r = d.act("empty-shown", None);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(files_in(&item) < 82, "nothing went before the stuck one");
    assert!(item.join("test-stuck-late/b.jpg").exists());
    let said = text(&r);
    assert!(!said.contains("Nothing was removed"), "{said}");
    let part = "1 item was removed in part, the rest stays: Cam/Trip:";
    assert!(said.contains(part), "{said}");
    assert!(d.history().contains(part), "{}", d.history());
    let row = d.row("Cam/Trip");
    let held = row["held"].as_str().unwrap();
    assert!(held.starts_with("a part of it is gone"), "{row}");
}

#[test]
fn delete_now_on_a_drive_that_takes_a_part_is_in_history() {
    let d = Drive::with("test-stuck-late", 80, "");
    let row = d.row("Cam/Trip");
    let r = d.act("delete-shown", Some(&row));
    assert_eq!(r.code, 409, "{}", text(&r));
    let item = d.dir().join(format!("items/{}", row["n"]));
    assert!(files_in(&item) < 82, "nothing went before the stuck one");
    let part = "removed a part of Cam/Trip for good";
    assert!(text(&r).contains(part), "{}", text(&r));
    assert!(d.history().contains(part), "{}", d.history());
}

/// What was added or changed after a removal was cut off is not "the rest" of the item.
#[test]
fn what_was_changed_after_a_cut_removal_on_a_drive_stays() {
    type Change = fn(&Path);
    let changes: [(&str, Change); 3] = [
        ("new.jpg", |item| {
            put_on(item, "new.jpg", &noise(5, 900));
        }),
        // As many bytes as before, written later.
        ("sub/b.jpg", |item| {
            let path = item.join("sub/b.jpg");
            std::fs::write(&path, b"BBBBB").unwrap();
            let f = std::fs::File::options().write(true).open(&path).unwrap();
            f.set_modified(std::time::SystemTime::now() + Duration::from_secs(60))
                .unwrap();
        }),
        ("link", |item| {
            std::os::unix::fs::symlink("b.jpg", item.join("link")).unwrap();
        }),
    ];
    for (name, change) in changes {
        let mut d = Drive::new("sub");
        let n = d.row("Cam/Trip")["n"].clone();
        d.cut_and(&n, change);
        let item = d.dir().join(format!("items/{n}"));
        let was = std::fs::read(item.join("sub/b.jpg")).unwrap();
        // Empty settles it first, and takes only what the page counted.
        let r = d.act("empty-shown", None);
        assert_eq!(r.code, 200, "{name}: {}", text(&r));
        assert!(item.join(name).symlink_metadata().is_ok(), "{name} went");
        assert_eq!(std::fs::read(item.join("sub/b.jpg")).unwrap(), was);
        let said = text(&r);
        assert!(!said.contains("since this page was loaded"), "{said}");
        assert!(said.contains("whose removal was begun before"), "{said}");
        assert_eq!(d.rows().len(), 1, "{name}: the other one went");
        let row = d.row("Cam/Trip");
        let held = row["held"].as_str().unwrap();
        let why = "added or changed since its removal began";
        assert!(held.contains(why) && row["canAct"] == true, "{name}: {row}");
        assert!(d.history().contains(why), "{name}: {}", d.history());
    }
}

/// "Not there" of something in the item does not say that the item is gone.
#[test]
fn a_drive_item_is_gone_only_when_its_own_name_is() {
    let d = Drive::with("sub", 0, "drive_bin_noent:1");
    let row = d.row("Cam/Trip");
    let r = d.act("delete-shown", Some(&row));
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(d.row("Cam/Trip")["held"].is_string());
    let r = d.act("empty-shown", None);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(d.rows().is_empty(), "{:?}", d.rows());
}

/// A removal cut off by an error of the drive ends at the next press, on the same mount.
#[test]
fn a_removal_cut_off_on_a_mount_that_stays_is_finished_by_empty() {
    for alone in [false, true] {
        let d = Drive::with("sub", 0, "drive_bin_cut:1");
        let trip = d.row("Cam/Trip");
        let z = d.row("Cam/z.jpg");
        let r = d.act("delete-shown", Some(&trip));
        assert_ne!(r.code, 200, "{}", text(&r));
        let section = d.section();
        assert_eq!(section["unfinished"], 1, "{section}");
        assert_eq!(section["items"], 1, "{section}");
        assert_eq!(section["canAct"], true, "{section}");
        if alone {
            // Any press in this Safe Bin finishes it.
            let r = d.act("put-back", Some(&z));
            assert_eq!(r.code, 200, "{}", text(&r));
        } else {
            let r = d.act("empty-shown", None);
            assert_eq!(r.code, 200, "{}", text(&r));
            let said = text(&r);
            assert!(said.contains("of a removal begun before"), "{said}");
        }
        assert!(d.rows().is_empty(), "{:?}", d.rows());
        let told = d.history();
        assert_eq!(told.matches("was cut off").count(), 1, "{told}");
    }
}

/// A part that went is said at every later try, also when the rest cannot be read.
#[test]
fn a_part_that_went_on_a_drive_is_not_forgotten() {
    let mut d = Drive::new("test-stuck-locked");
    let n = d.row("Cam/Trip")["n"].clone();
    d.cut(&n);
    let r = d.act("delete-shown", Some(&d.row("Cam/z.jpg")));
    assert_eq!(r.code, 200, "{}", text(&r));
    let left = d.dir().join(format!("items/{n}/test-stuck-locked/b.jpg"));
    mode(&left, 0);
    let r = d.act("delete-shown", Some(&d.row("Cam/Trip")));
    assert_eq!(r.code, 409, "{}", text(&r));
    let row = d.row("Cam/Trip");
    let held = row["held"].as_str().unwrap();
    assert!(held.starts_with("a part of it is gone"), "{row}");
}

/// Opening the Delete now question finishes no other item's removal.
#[test]
fn the_question_before_delete_now_on_a_drive_only_reads() {
    let d = Drive::with("sub", 0, "drive_bin_cut:1");
    let (trip, z) = (d.row("Cam/Trip"), d.row("Cam/z.jpg"));
    let r = d.act("delete-shown", Some(&trip));
    assert_ne!(r.code, 200, "{}", text(&r));
    let was = d.history();
    let ask = format!(
        "/api/safebin/delete-words/{}/{}?place={PLACE}",
        z["batch"].as_str().unwrap(),
        z["n"]
    );
    let r = d.server.get(&ask, &d.owner);
    assert_eq!(r.code, 200, "{}", text(&r));
    // A Put back for another plug-in of the drive changes nothing either.
    let body = json!({"place": PLACE, "batch": z["batch"], "n": z["n"], "mark": "{}"});
    let r = d
        .server
        .post("/api/safebin/put-back", &d.owner, &body.to_string());
    assert_eq!(r.code, 409, "{}", text(&r));
    let item = d.dir().join(format!("items/{}", trip["n"]));
    assert_eq!(files_in(&item), 2, "a question removed something");
    assert_eq!(d.section()["unfinished"], 1, "{}", d.section());
    assert_eq!(d.history(), was);
}

/// A row whose file somebody took away, or the whole `items` folder, goes off the list with
/// Delete now, and is never called removed.
#[test]
fn a_drive_item_that_is_not_found_can_be_taken_off_the_list() {
    for whole in [false, true] {
        let d = Drive::new("sub");
        let z = d.row("Cam/z.jpg");
        let items = d.dir().join("items");
        if whole {
            std::fs::remove_dir_all(&items).unwrap();
        } else {
            std::fs::remove_file(items.join(z["n"].to_string())).unwrap();
        }
        let r = d.act("delete-shown", Some(&z));
        assert_eq!(r.code, 200, "{}", text(&r));
        let words = "Cam/z.jpg was not found on the drive; taken off the list";
        assert!(text(&r).contains(words), "{}", text(&r));
        assert!(!text(&r).contains("for good"), "{}", text(&r));
        assert!(d.history().contains(words), "{}", d.history());
        assert_eq!(d.rows().len(), 1, "{:?}", d.rows());
        if whole {
            let r = d.act("empty-shown", None);
            assert!(
                text(&r).contains("Delete now takes each off"),
                "{}",
                text(&r)
            );
            let r = d.act("delete-shown", Some(&d.row("Cam/Trip")));
            assert_eq!(r.code, 200, "{}", text(&r));
            assert!(d.rows().is_empty(), "{:?}", d.rows());
            // The manifest stays: it is all that knows the items if they are seen again.
            assert!(d.dir().join("manifest.jsonl").exists());
        }
    }
}

/// An older page still counts the item as waiting: what this very press found changed stays.
#[test]
fn empty_leaves_what_it_has_just_held() {
    let mut d = Drive::new("sub");
    let n = d.row("Cam/Trip")["n"].clone();
    let shown = d.section()["shown"].clone();
    d.cut_and(&n, |item| {
        put_on(item, "new.jpg", &noise(5, 900));
    });
    let mark = d.section()["mark"].clone();
    let body = json!({"place": PLACE, "typed": "delete for good", "mark": mark, "shown": shown});
    let r = d
        .server
        .post("/api/safebin/empty-shown", &d.owner, &body.to_string());
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(
        text(&r).contains("1 item whose removal was begun before was not taken now"),
        "{}",
        text(&r)
    );
    let new = d.dir().join(format!("items/{n}/new.jpg"));
    assert!(new.exists(), "new.jpg went");
    assert_eq!(d.rows().len(), 1, "the other one went");
}

/// A failing drive did not show a file, and it was taken off the list: it is listed when it is
/// seen again, also when it was the last one of its batch.
#[test]
fn a_drive_item_that_is_seen_again_is_listed_again() {
    for alone in [false, true] {
        let d = Drive::new("sub");
        if alone {
            let r = d.act("delete-shown", Some(&d.row("Cam/Trip")));
            assert_eq!(r.code, 200, "{}", text(&r));
        }
        let z = d.row("Cam/z.jpg");
        let file = d.dir().join(format!("items/{}", z["n"]));
        let aside = d.b.place.dir.path().join("aside");
        std::fs::rename(&file, &aside).unwrap();
        let r = d.act("delete-shown", Some(&z));
        assert_eq!(r.code, 200, "{}", text(&r));
        assert_eq!(d.rows().len(), usize::from(!alone), "{:?}", d.rows());
        std::fs::rename(&aside, &file).unwrap();
        let row = d.row("Cam/z.jpg");
        assert_eq!(row["canAct"], true, "{row}");
        let r = d.act("put-back", Some(&row));
        assert_eq!(r.code, 200, "{}", text(&r));
        assert_eq!(std::fs::read(d.drive.join("Cam/z.jpg")).unwrap(), b"zz");
        assert_eq!(d.rows().len(), usize::from(!alone), "{:?}", d.rows());
    }
}

/// A cut removal whose whole `items` folder is gone does not stay "not finished" for ever.
#[test]
fn a_cut_removal_without_its_folder_is_taken_off_the_list() {
    let mut d = Drive::new("sub");
    let n = d.row("Cam/Trip")["n"].clone();
    d.cut(&n);
    std::fs::remove_dir_all(d.dir().join("items")).unwrap();
    assert_eq!(d.section()["unfinished"], 1, "{}", d.section());
    let r = d.act("empty-shown", None);
    assert_eq!(r.code, 200, "{}", text(&r));
    let paths: Vec<Value> = d.rows().iter().map(|r| r["path"].clone()).collect();
    assert_eq!(paths, ["Cam/z.jpg"], "only the one nobody asked about");
    let told = d.history();
    let words = "1 item in the Safe Bin of Test Drive, whose removal was begun before, was not found on the drive; taken off the list.";
    assert_eq!(told.matches(words).count(), 1, "{told}");
}

/// An older page offers Delete now of an item that this very press found changed: it stays.
#[test]
fn delete_now_leaves_what_it_has_just_held() {
    let mut d = Drive::new("sub");
    let old = d.row("Cam/Trip");
    d.cut_and(&old["n"], |item| {
        put_on(item, "new.jpg", &noise(5, 900));
    });
    let r = d.act("delete-shown", Some(&old));
    assert_eq!(r.code, 409, "{}", text(&r));
    let why = "added or changed since its removal began";
    assert!(text(&r).contains(why), "{}", text(&r));
    let new = d.dir().join(format!("items/{}/new.jpg", old["n"]));
    assert!(new.exists(), "new.jpg went");
    // The same press again, or a page in another window: it did not show that either.
    let r = d.act("delete-shown", Some(&old));
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(text(&r).contains("Load the page again"), "{}", text(&r));
    assert!(new.exists(), "new.jpg went at the second press");
    // The page has shown it now: the person may delete it.
    let r = d.act("delete-shown", Some(&d.row("Cam/Trip")));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(!new.exists());
}

/// On FAT a file from before the move can have a time that reads as later: the drive's zone says so.
#[test]
fn a_time_of_another_clock_does_not_hold_a_cut_removal() {
    for (minutes, goes) in [(-300, true), (0, false)] {
        let mut d = Drive::new("sub");
        d._helper.set("time_offset_min", json!(minutes));
        let n = d.row("Cam/Trip")["n"].clone();
        d.cut_and(&n, |item| {
            let ahead = Duration::from_secs(300 * 60 - 120);
            let f = std::fs::File::options()
                .write(true)
                .open(item.join("sub/b.jpg"))
                .unwrap();
            f.set_modified(std::time::SystemTime::now() + ahead)
                .unwrap();
        });
        let r = d.act("put-back", Some(&d.row("Cam/z.jpg")));
        assert_eq!(r.code, 200, "{}", text(&r));
        assert_eq!(d.rows().is_empty(), goes, "{minutes}: {:?}", d.rows());
    }
}

/// Empty of a page from before an item was held leaves it, at every press, and takes the rest.
#[test]
fn empty_leaves_what_the_page_did_not_show_as_held() {
    let mut d = Drive::new("sub");
    let n = d.row("Cam/Trip")["n"].clone();
    let shown = d.section()["shown"].clone();
    d.cut_and(&n, |item| {
        put_on(item, "new.jpg", &noise(5, 900));
    });
    // Another window settles it.
    let r = d.act("put-back", Some(&d.row("Cam/z.jpg")));
    assert_eq!(r.code, 200, "{}", text(&r));
    let new = d.dir().join(format!("items/{n}/new.jpg"));
    for _ in 0..2 {
        let mark = d.section()["mark"].clone();
        let body =
            json!({"place": PLACE, "typed": "delete for good", "mark": mark, "shown": shown});
        let r = d
            .server
            .post("/api/safebin/empty-shown", &d.owner, &body.to_string());
        assert_eq!(r.code, 200, "{}", text(&r));
        let words = "1 item stayed, as this page did not show why it is held";
        assert!(text(&r).contains(words), "{}", text(&r));
        assert!(new.exists(), "new.jpg went");
    }
    let r = d.act("empty-shown", None);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(d.rows().is_empty(), "{:?}", d.rows());
}

/// A file written after a cut removal, soon after the move: by the drive's other clock it would
/// be from before it, but its time can be a true one.
#[test]
fn a_file_written_after_a_cut_removal_is_kept_whatever_the_zone() {
    let mut d = Drive::new("sub");
    d._helper.set("time_offset_min", json!(-300));
    let n = d.row("Cam/Trip")["n"].clone();
    d.cut_and(&n, |item| {
        std::thread::sleep(Duration::from_millis(4100));
        std::fs::write(item.join("sub/b.jpg"), b"BBBBB").unwrap();
    });
    let r = d.act("put-back", Some(&d.row("Cam/z.jpg")));
    assert_eq!(r.code, 200, "{}", text(&r));
    let file = d.dir().join(format!("items/{n}/sub/b.jpg"));
    assert_eq!(std::fs::read(file).unwrap(), b"BBBBB");
    let row = d.row("Cam/Trip");
    let held = row["held"].as_str().unwrap();
    assert!(held.contains("added or changed since"), "{row}");
}

/// A cut removal whose item is not found is never said to be removed, and is listed when it is
/// seen again, with the word that a part may be gone; put back, its batch goes.
#[test]
fn a_cut_removal_that_is_not_found_is_not_called_removed() {
    let mut d = Drive::new("sub");
    let n = d.row("Cam/Trip")["n"].clone();
    d.cut(&n);
    let item = d.dir().join(format!("items/{n}"));
    let aside = d.b.place.dir.path().join("aside");
    std::fs::rename(&item, &aside).unwrap();
    let r = d.act("put-back", Some(&d.row("Cam/z.jpg")));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(d.rows().is_empty(), "{:?}", d.rows());
    let told = d.history();
    assert!(!told.contains("for good"), "{told}");
    let words = "was not found on the drive; taken off the list";
    assert!(told.contains(words), "{told}");
    std::fs::rename(&aside, &item).unwrap();
    let row = d.row("Cam/Trip");
    let held = row["held"].as_str().unwrap();
    assert!(held.contains("a part of it may be gone"), "{row}");
    let r = d.act("put-back", Some(&row));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(!d.dir().exists(), "the settled batch stayed");
}

/// Something of somebody else with the name of an item that was taken off the list is not that
/// item: it is not listed as it, and nothing touches it.
#[test]
fn another_file_with_the_name_of_an_item_is_not_the_item() {
    let d = Drive::new("sub");
    let z = d.row("Cam/z.jpg");
    let file = d.dir().join(format!("items/{}", z["n"]));
    std::fs::remove_file(&file).unwrap();
    let r = d.act("delete-shown", Some(&z));
    assert_eq!(r.code, 200, "{}", text(&r));
    std::fs::write(&file, b"of somebody else").unwrap();
    assert_eq!(d.rows().len(), 1, "{:?}", d.rows());
    let r = d.act("put-back", Some(&z));
    assert_eq!(r.code, 409, "{}", text(&r));
    let r = d.act("empty-shown", None);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(
        text(&r).contains("1 thing in the folder is not TidyDrive's"),
        "{}",
        text(&r)
    );
    assert_eq!(std::fs::read(&file).unwrap(), b"of somebody else");
}

/// The page showed another reason: it said nothing of a file that somebody put there since.
#[test]
fn what_took_the_place_of_an_item_held_for_another_reason_is_said_too() {
    let d = Drive::new("sub");
    let z = d.row("Cam/z.jpg");
    let mut f = std::fs::File::options()
        .append(true)
        .open(d.dir().join("manifest.jsonl"))
        .unwrap();
    let why = "it cannot be removed now: no permission";
    writeln!(
        f,
        "{}",
        json!({"t": "held", "n": z["n"], "at": now(), "why": why})
    )
    .unwrap();
    let z = d.row("Cam/z.jpg");
    assert_eq!(z["held"], why);
    let file = d.dir().join(format!("items/{}", z["n"]));
    std::fs::write(&file, b"of somebody else").unwrap();
    let r = d.act("delete-shown", Some(&z));
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(file.exists());
    let r = d.act("delete-shown", Some(&d.row("Cam/z.jpg")));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert!(!file.exists());
}

/// Something put in the place of an item that waits is not removed before the page has said so.
#[test]
fn what_took_the_place_of_an_item_goes_only_once_the_page_has_said_so() {
    for (path, empty) in [
        ("Cam/z.jpg", false),
        ("Cam/z.jpg", true),
        ("Cam/Trip", false),
        ("Cam/Trip", true),
    ] {
        let d = Drive::new("sub");
        let row = d.row(path);
        let item = d.dir().join(format!("items/{}", row["n"]));
        let new = if path == "Cam/Trip" {
            item.join("new.jpg")
        } else {
            item
        };
        std::fs::write(&new, b"of somebody else").unwrap();
        if empty {
            let r = d.act("empty-shown", None);
            assert_eq!(r.code, 200, "{}", text(&r));
            assert!(text(&r).contains("cannot be removed now"), "{}", text(&r));
        } else {
            let r = d.act("delete-shown", Some(&row));
            assert_eq!(r.code, 409, "{}", text(&r));
            assert!(
                text(&r).contains("not what was moved there"),
                "{}",
                text(&r)
            );
        }
        assert!(new.exists(), "{path} {empty}");
        let row = d.row(path);
        let held = row["held"].as_str().unwrap();
        assert!(held.contains("not what was moved there"), "{row}");
        let r = d.act("delete-shown", Some(&row));
        assert_eq!(r.code, 200, "{}", text(&r));
        assert!(!new.exists(), "{path} {empty}");
    }
}

/// The `items` folder is gone while a thing was on its way in or out: what became of it is told by
/// where it is, and its batch does not wait for ever.
#[test]
fn a_thing_on_its_way_is_settled_when_the_items_folder_is_gone() {
    for (word, there) in [
        ("putting_back", true),
        ("putting_back", false),
        ("moving", true),
        ("moving", false),
    ] {
        let mut d = Drive::new("sub");
        let z = d.row("Cam/z.jpg");
        let _ = d.server.child.kill();
        let _ = d.server.child.wait();
        let manifest = d.dir().join("manifest.jsonl");
        let mut f = std::fs::File::options()
            .append(true)
            .open(&manifest)
            .unwrap();
        let mut line = json!({"t": word, "n": z["n"], "at": now()});
        if word == "putting_back" {
            line["to"] = json!(hex_of(b"Cam/z.jpg"));
        }
        writeln!(f, "{line}").unwrap();
        let items = d.dir().join("items");
        if there {
            let back = d.drive.join("Cam/z.jpg");
            std::fs::create_dir_all(back.parent().unwrap()).unwrap();
            std::fs::rename(items.join(z["n"].to_string()), back).unwrap();
        }
        std::fs::remove_dir_all(&items).unwrap();
        let (server, owner) = Drive::up(&d.path, d.server.port, &d.drive, "");
        (d.server, d.owner) = (server, owner);
        // The first change of this mount settles it; the other item is taken off the list.
        let r = d.act("delete-shown", Some(&d.row("Cam/Trip")));
        assert_eq!(r.code, 200, "{}", text(&r));
        let batch = Batch::read(&std::fs::read(&manifest).unwrap()).unwrap();
        let s = &batch.items[&(z["n"].as_u64().unwrap() as u32)];
        let want = match (word, there) {
            ("putting_back", true) => State::PutBack,
            ("moving", true) => State::NotMoved,
            _ => State::Purged,
        };
        assert_eq!(s.state, want, "{word} {there}");
        assert_eq!(s.not_found, !there, "{word} {there}");
        assert_eq!(d.drive.join("Cam/z.jpg").exists(), there, "{word} {there}");
        let off = "Cam/z.jpg was not found on the drive; taken off the list";
        assert_eq!(d.history().contains(off), !there, "{}", d.history());
        assert_eq!(
            d.history().contains("Cam/z.jpg is back"),
            word == "putting_back" && there,
            "{}",
            d.history()
        );
    }
}

/// Only "not there" keeps an item off the list: one that cannot be looked at is listed.
#[test]
fn a_drive_item_that_cannot_be_looked_at_is_listed() {
    let d = Drive::new("sub");
    let z = d.row("Cam/z.jpg");
    let items = d.dir().join("items");
    std::fs::remove_file(items.join(z["n"].to_string())).unwrap();
    let r = d.act("delete-shown", Some(&z));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(d.rows().len(), 1, "{:?}", d.rows());
    mode(&items, 0);
    let rows = d.rows();
    mode(&items, 0o700);
    assert_eq!(rows.len(), 2, "{rows:?}");
}

/// The clock jumped 400 days while a removal stood half done: it is not finished in the wait that
/// follows, neither by a round nor at a start (also one that comes before the first round). The
/// thing can be put back meanwhile, and goes when the wait is over.
#[test]
fn a_cut_removal_waits_too_after_the_clock_jumped() {
    let jumped = T0 + 430 * DAY;
    for part in [false, true] {
        for way in ["a round", "a start in the wait", "a start before the round"] {
            let b = planted(None);
            let (engine, clock) = b.due();
            clock.set(jumped);
            if way == "a start in the wait" {
                engine.purge_due().unwrap();
            }
            b.left_purging();
            if part {
                std::fs::remove_file(b.item(0).join("a.bin")).unwrap();
            }
            if way != "a round" {
                engine.recover().unwrap();
                assert!(b.item(0).exists(), "{way}, part: {part}");
            }
            for day in 0..7 {
                clock.set(jumped + day * DAY);
                engine.purge_due().unwrap();
                assert!(b.item(0).exists(), "{way}, part: {part}, day {day}");
            }
            assert_eq!(b.held(0).contains("a part of it is gone"), part, "{way}");
            clock.set(jumped + 7 * DAY);
            engine.purge_due().unwrap();
            assert!(!b.item(0).exists(), "{way}, part: {part}: {}", b.held(0));
            assert!(exists(&b.place, "Keep/F/a.bin"));
        }
    }
    // A press of Put back in the wait gives it back.
    let b = planted(None);
    let (engine, clock) = b.due();
    clock.set(jumped);
    b.left_purging();
    let out = b.put_back(&engine, 0);
    assert_eq!(out.back.len(), 1, "{:?}", out.not_back);
    assert!(exists(&b.place, "Old/F/a.bin") && exists(&b.place, "Old/F/sub/b.bin"));
}

/// The History line of a put back that comes late says too that only a part came back.
#[test]
fn a_late_line_of_a_put_back_says_that_only_a_part_is_back() {
    let b = planted(None);
    b.left_purging();
    std::fs::remove_file(b.item(0).join("a.bin")).unwrap();
    std::fs::remove_file(b.place.root().join("Keep/F/a.bin")).unwrap();
    let (engine, clock) = engine(&b.config);
    clock.set(T0 + 30 * DAY);
    engine.recover().unwrap();
    // A History that takes no line for a while.
    let data = &b.config.data_dir;
    let (file, aside) = (data.join("history.log"), data.join("aside.log"));
    std::fs::rename(&file, &aside).unwrap();
    std::fs::create_dir(&file).unwrap();
    let _ = engine.put_back(&Who::Owner, Target::Item(&b.batch, 0));
    assert!(exists(&b.place, "Old/F/sub/b.bin"));
    std::fs::remove_dir(&file).unwrap();
    std::fs::rename(&aside, &file).unwrap();
    engine.recover().unwrap();
    let told = history_texts(&b.config);
    let line = told.iter().find(|t| t.contains("Put back 3 files"));
    let line = line.unwrap_or_else(|| panic!("no line: {told:#?}"));
    assert!(line.contains("only a part of Old/F is back"), "{line}");
    assert!(!line.contains("Something changed"), "{line}");
}
