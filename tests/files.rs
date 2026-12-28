//! The instant actions of Stage 3a in the Archive (06 tests 11, 12, 13, 16): new folder, new
//! file, rename and a move inside the Archive, each with the index edited at once (the
//! settling scan then finds it as it is: `index_matches_disk`), its History line, and Undo.
//! Made-up names only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/index.rs"]
mod index;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use index::{index_matches_disk, index_rows};
use rusqlite::Connection;
use serde_json::{Value, json};
use server::hex_of;
use tidydrive::access::Seen;
use tidydrive::config::Config;
use tidydrive::places::Ctx;
use tidydrive::safe::history;
use tidydrive::safe::ops::plan::{Plan, Ran, Request};
use tidydrive::safe::{Engine, Refusal};
use tidydrive::web_safe::{Access, Caller};

struct World {
    place: Place,
    config: Config,
    conn: Connection,
    root_id: i64,
    engine: Engine,
}

fn world() -> World {
    let place = Place::new();
    // Two of each content, so the scan hashes them in full.
    place.put("Photos/Trip 2019/a.jpg", b"aaaa");
    place.put("Photos/Trip 2019/Album/0.jpg", b"bbbbb");
    place.put("Old/a.jpg", b"aaaa");
    place.put("Old/0.jpg", b"bbbbb");
    place.put("Old/notes.txt", b"notes");
    place.put("Keep/notes.txt", b"notes");
    place.put("Keep/Spare/.nomedia", b"");
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    let (engine, _) = engine(&config);
    World {
        place,
        config,
        conn,
        root_id,
        engine,
    }
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn refusal(e: anyhow::Error) -> Refusal {
    e.downcast::<Refusal>()
        .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"))
}

impl World {
    fn owner(&self) -> Seen {
        tidydrive::access::seen(&self.conn, Caller(0), Access::Owner)
            .ok()
            .unwrap()
    }
    fn plan(&self, req: Value) -> Result<(i64, Plan), Refusal> {
        let seen = self.owner();
        let cx = Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: self.root_id,
            seen: &seen,
        };
        let req: Request = serde_json::from_value(req).unwrap();
        self.engine
            .plan_files(&self.conn, &cx, &req)
            .map_err(refusal)
    }
    /// Plan and run at once, as the page does for an action with no dialog.
    fn act(&self, req: Value) -> Result<(String, i64), Refusal> {
        let (id, plan) = self.plan(req)?;
        let seen = self.owner();
        let cx = Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: self.root_id,
            seen: &seen,
        };
        match self
            .engine
            .run_files(&self.conn, &cx, id, &plan.button, None)
            .map_err(refusal)?
        {
            Ran::Done { text, seq } => Ok((text, seq.unwrap())),
            Ran::Job(_) => panic!("an instant action became a job"),
        }
    }
    fn undo(&self, seq: i64) -> Result<String, Refusal> {
        self.engine
            .undo_action(&self.conn, &tidydrive::safe::Who::Owner, seq)
            .map_err(refusal)
    }
    fn undo_can(&self, seq: i64) -> (bool, String) {
        let line = history::one(&self.conn, seq).unwrap().unwrap();
        let done = tidydrive::safe::ops::undo::undone_map(&self.conn).unwrap();
        let st = self
            .engine
            .undo_state(&self.conn, &tidydrive::safe::Who::Owner, &line, &done);
        (st.can, st.why)
    }
    fn at(&self, path: &str) -> std::path::PathBuf {
        self.place.root().join(path)
    }
    fn row(&self, path: &str) -> Option<index::Row> {
        index_rows(&self.conn).remove(path.as_bytes())
    }
}

#[test]
fn a_new_folder_and_a_new_file_are_made_once_and_the_index_has_them_at_once() {
    let w = world();
    let before = tree(&w.place);
    let (text, seq) = w
        .act(json!({"action": "new_folder", "to": rel("Photos"), "name": hex_of(b"Day 1")}))
        .unwrap();
    assert_eq!(text, "Made the folder 'Day 1'.");
    assert!(w.at("Photos/Day 1").is_dir());
    let (_, file_seq) = w
        .act(json!({"action": "new_file", "to": rel("Photos/Day 1"), "name": hex_of(b"notes.txt")}))
        .unwrap();
    assert_eq!(std::fs::read(w.at("Photos/Day 1/notes.txt")).unwrap(), b"");
    tree_check(
        &w.place,
        &before,
        &[b"Photos/Day 1", b"Photos/Day 1/notes.txt"],
    );
    // On the screen at once: rows with no scan, and the new file is checked (an empty file has
    // nothing to read; backlog 18, deploy 2, Part D).
    assert!(w.row("Photos/Day 1").unwrap().folder);
    assert_eq!(w.row("Photos/Day 1/notes.txt").unwrap().status, "ok");
    // History lines of their own kind, with Undo offered.
    let line = history::one(&w.conn, seq).unwrap().unwrap();
    assert_eq!(line.kind, "made");
    assert_eq!(line.text, "Sam made the folder 'Day 1' in Photos.");
    assert_eq!(
        history::one(&w.conn, file_seq).unwrap().unwrap().kind,
        "made"
    );
    // A taken name is refused, in any capitals, and nothing is replaced.
    for name in [&b"Day 1"[..], b"DAY 1", b"a.JPG"] {
        let to = if name == b"a.JPG" {
            "Photos/Trip 2019"
        } else {
            "Photos"
        };
        let e = w
            .act(json!({"action": "new_folder", "to": rel(to), "name": hex_of(name)}))
            .unwrap_err();
        assert!(e.text.contains("there already"), "{name:?}: {}", e.text);
    }
    let e = w
        .act(json!({"action": "new_file", "to": rel("Photos/Day 1"), "name": hex_of(b"Notes.TXT")}))
        .unwrap_err();
    assert!(e.text.contains("there already"), "{}", e.text);
    // Windows names in the Archive (ruling N2).
    let e = w
        .act(json!({"action": "new_folder", "to": rel("Photos"), "name": hex_of(b"a:b")}))
        .unwrap_err();
    assert!(e.text.contains("Windows"), "{}", e.text);
    // The settling scan finds the index as the actions left it.
    index_matches_disk(&w.place, &w.config);
}

#[test]
fn a_rename_never_replaces_and_records_kept_by_path_follow_it() {
    let w = world();
    let c = &w.conn;
    c.execute(
        "INSERT INTO folder_labels(path,label,set_by,created) VALUES(?1,'main','owner',1)",
        [b"Photos/Trip 2019".to_vec()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO protect_marks(mark_key,kind,path,set_by,created) VALUES('k1','tree',?1,'owner',1)",
        [b"Photos/Trip 2019/Album".to_vec()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO people(name,password,folders,role,created) VALUES('Asha','x','[\"Photos/Trip 2019\"]','family',1)",
        [],
    )
    .unwrap();
    let id = w.row("Photos/Trip 2019").unwrap().id;
    let file_id = w.row("Old/notes.txt").unwrap().id;
    // A taken name is refused (in any capitals); nothing is replaced.
    let e = w
        .act(
            json!({"action": "rename", "things": [rel("Old/notes.txt")], "name": hex_of(b"A.jpg")}),
        )
        .unwrap_err();
    assert_eq!(
        e.text,
        "'a.jpg' is there already. Names that differ only in capitals cannot be told apart by Windows."
    );
    assert_eq!(std::fs::read(w.at("Old/a.jpg")).unwrap(), b"aaaa");
    // A file: same row, not hashed again.
    let (text, _) = w
        .act(json!({"action": "rename", "things": [rel("Old/notes.txt")], "name": hex_of(b"Tax 2024.txt")}))
        .unwrap();
    assert_eq!(text, "Renamed to 'Tax 2024.txt'.");
    assert_eq!(w.row("Old/Tax 2024.txt").unwrap().id, file_id);
    // Capitals only: allowed in the Archive, the thing itself does not count as a clash.
    w.act(json!({"action": "rename", "things": [rel("Old/Tax 2024.txt")], "name": hex_of(b"TAX 2024.txt")}))
        .unwrap();
    assert!(w.at("Old/TAX 2024.txt").is_file());
    // A person's own folder: refused by the stop-gap of ruling T until 3c; since T1b-2 (T
    // item 3) the owner renames it and her list follows, and back again.
    let folders = |c: &rusqlite::Connection| -> String {
        c.query_row("SELECT folders FROM people WHERE name='Asha'", [], |r| {
            r.get(0)
        })
        .unwrap()
    };
    w.act(json!({"action": "rename", "things": [{"place": "archive", "id": format!("d{id}")}], "name": hex_of(b"Trip 2019b")}))
        .unwrap();
    assert_eq!(folders(c), "[\"Photos/Trip 2019b\"]");
    w.act(json!({"action": "rename", "things": [{"place": "archive", "id": format!("d{id}")}], "name": hex_of(b"Trip 2019")}))
        .unwrap();
    assert_eq!(folders(c), "[\"Photos/Trip 2019\"]");
    c.execute(
        "UPDATE people SET folders='[\"Keep\"]' WHERE name='Asha'",
        [],
    )
    .unwrap();
    // A folder: same id, and the Main folder label and the protect mark follow it.
    let (_, seq) = w
        .act(json!({"action": "rename", "things": [{"place": "archive", "id": format!("d{id}")}], "name": hex_of(b"Trip 2020")}))
        .unwrap();
    assert_eq!(w.row("Photos/Trip 2020").unwrap().id, id);
    let label: Vec<u8> = c
        .query_row("SELECT path FROM folder_labels", [], |r| r.get(0))
        .unwrap();
    assert_eq!(label, b"Photos/Trip 2020");
    let mark: Vec<u8> = c
        .query_row("SELECT path FROM protect_marks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mark, b"Photos/Trip 2020/Album");
    let line = history::one(c, seq).unwrap().unwrap();
    assert_eq!(line.kind, "renamed_to");
    assert_eq!(
        line.text,
        "Sam renamed 'Trip 2019' to 'Trip 2020' in Photos."
    );
    // A protected thing is refused.
    let e = w
        .act(json!({"action": "rename", "things": [rel("Photos/Trip 2020/Album")], "name": hex_of(b"Album 2")}))
        .unwrap_err();
    assert!(e.text.contains("protected"), "{}", e.text);
    index_matches_disk(&w.place, &w.config);
}

#[test]
fn a_move_inside_the_archive_is_one_rename_each_and_a_taken_name_arrives_numbered() {
    let w = world();
    let before = tree(&w.place);
    let a = w.row("Old/a.jpg").unwrap().id;
    let notes = w.row("Old/notes.txt").unwrap().id;
    let (id, plan) = w
        .plan(json!({"action": "move", "things": [rel("Old/a.jpg"), rel("Old/notes.txt")], "to": rel("Keep")}))
        .unwrap();
    assert!(plan.instant);
    assert_eq!(plan.button, "Move 2 files to Keep");
    // UI review 3a U3: the real name it arrives as, and "keeps its name" only when it does.
    assert_eq!(
        plan.lines[1..],
        [
            "'notes.txt' is taken there: it arrives as 'notes (2).txt'.".to_string(),
            "Nothing is replaced.".to_string()
        ],
        "{:?}",
        plan.lines
    );
    let _ = id;
    let (text, seq) = w
        .act(json!({"action": "move", "things": [rel("Old/a.jpg"), rel("Old/notes.txt")], "to": rel("Keep")}))
        .unwrap();
    assert_eq!(
        text,
        "Moved 2 files to Keep. 'notes.txt' arrived as 'notes (2).txt'."
    );
    assert_eq!(std::fs::read(w.at("Keep/notes.txt")).unwrap(), b"notes");
    assert_eq!(std::fs::read(w.at("Keep/notes (2).txt")).unwrap(), b"notes");
    assert_eq!(w.row("Keep/a.jpg").unwrap().id, a);
    assert_eq!(w.row("Keep/notes (2).txt").unwrap().id, notes);
    let line = history::one(&w.conn, seq).unwrap().unwrap();
    assert_eq!(line.kind, "moved_to");
    // A folder with things inside moves whole; into itself and to where it is are refused.
    w.act(json!({"action": "move", "things": [rel("Photos/Trip 2019")], "to": rel("Keep/Spare")}))
        .unwrap();
    assert!(w.at("Keep/Spare/Trip 2019/Album/0.jpg").is_file());
    for (thing, to, words) in [
        ("Keep/Spare", "Keep/Spare/Trip 2019", "into itself"),
        ("Keep/Spare", "Keep/Spare", "into itself"),
        ("Keep/a.jpg", "Keep", "in that folder already"),
    ] {
        let e = w
            .plan(json!({"action": "move", "things": [rel(thing)], "to": rel(to)}))
            .unwrap_err();
        assert!(e.text.contains(words), "{thing} -> {to}: {}", e.text);
    }
    // A left-alone folder is neither moved nor written into.
    w.conn
        .execute(
            "INSERT INTO leave_marks(mark_key,path,label,set_by,created) VALUES('l1',?1,'their own','owner',1)",
            [b"Old".to_vec()],
        )
        .unwrap();
    let e = w
        .act(json!({"action": "move", "things": [rel("Old/0.jpg")], "to": rel("Keep")}))
        .unwrap_err();
    assert!(e.text.contains("is left alone (their own)"), "{}", e.text);
    let e = w
        .act(json!({"action": "move", "things": [rel("Keep/a.jpg")], "to": rel("Old")}))
        .unwrap_err();
    assert!(e.text.contains("left alone"), "{}", e.text);
    let e = w
        .act(json!({"action": "new_folder", "to": rel("Old"), "name": hex_of(b"Day 1")}))
        .unwrap_err();
    assert!(e.text.contains("left alone"), "{}", e.text);
    w.conn.execute("DELETE FROM leave_marks", []).unwrap();
    tree_check(&w.place, &before, &[]);
    index_matches_disk(&w.place, &w.config);
}

#[test]
fn ticks_of_one_folder_move_whole_and_others_keep_the_layout() {
    let w = world();
    let base = rel("Old");
    // T1b-2 (file 17 T1, planning AQ 3): ticks in two folders, and a ticked folder with an
    // unticked thing inside, were refused in 3a; they now make a move that keeps the layout,
    // a job (tests/move_layout.rs runs them).
    let (_, plan) = w
        .plan(json!({"action": "move", "pick": {"base": rel(""), "include": [rel("Old/a.jpg"), rel("Keep/notes.txt")]}, "to": rel("Photos")}))
        .unwrap();
    assert_eq!(plan.problem, "");
    assert!(!plan.instant);
    assert!(
        plan.lines.iter().any(|l| l.contains("keeps the layout")),
        "{:?}",
        plan.lines
    );
    let (_, plan) = w
        .plan(json!({"action": "move", "pick": {"base": rel(""), "include": [rel("Photos")], "exclude": [rel("Photos/Trip 2019/a.jpg")]}, "to": rel("Keep")}))
        .unwrap();
    assert_eq!(plan.problem, "");
    assert!(!plan.instant);
    let (_, plan) = w
        .plan(json!({"action": "move", "pick": {"base": base, "include": [rel("Old/a.jpg"), rel("Old/0.jpg")]}, "to": rel("Keep/Spare")}))
        .unwrap();
    assert_eq!(plan.button, "Move 2 files to Keep > Spare");
    w.act(json!({"action": "move", "pick": {"base": rel("Old"), "include": [rel("Old/a.jpg"), rel("Old/0.jpg")]}, "to": rel("Keep/Spare")}))
        .unwrap();
    assert!(w.at("Keep/Spare/a.jpg").is_file() && w.at("Keep/Spare/0.jpg").is_file());
}

#[test]
fn undo_puts_a_rename_and_a_move_back_and_refuses_when_things_changed() {
    let w = world();
    let before = tree(&w.place);
    let id = w.row("Photos/Trip 2019").unwrap().id;
    let (_, rename) = w
        .act(json!({"action": "rename", "things": [rel("Photos/Trip 2019")], "name": hex_of(b"Trip 2020")}))
        .unwrap();
    let (_, moved) = w
        .act(json!({"action": "move", "things": [rel("Old/a.jpg"), rel("Old/notes.txt")], "to": rel("Keep")}))
        .unwrap();
    assert_eq!(w.undo_can(moved), (true, String::new()));
    assert_eq!(w.undo(moved).unwrap(), "Undone: 2 files went back to Old.");
    assert!(w.at("Old/notes.txt").is_file() && !w.at("Keep/notes (2).txt").exists());
    // Not twice.
    assert_eq!(
        w.undo_can(moved),
        (false, "This was undone already.".into())
    );
    assert!(w.undo(moved).is_err());
    // The old name taken meanwhile: refused, nothing changed.
    std::fs::create_dir(w.at("Photos/trip 2019")).unwrap();
    let (can, why) = w.undo_can(rename);
    assert!(
        !can && why.starts_with("'trip 2019' is there already."),
        "{why}"
    );
    std::fs::remove_dir(w.at("Photos/trip 2019")).unwrap();
    assert_eq!(w.undo(rename).unwrap(), "'Trip 2020' is 'Trip 2019' again.");
    assert_eq!(w.row("Photos/Trip 2019").unwrap().id, id);
    tree_check(&w.place, &before, &[]);
    let undone = history::page(&w.conn, None, 1).unwrap().remove(0);
    assert_eq!(undone.kind, "undone");
    assert_eq!(undone.detail["of"], rename);
    // A thing changed since the action: no Undo.
    let (_, again) = w
        .act(json!({"action": "rename", "things": [rel("Keep/notes.txt")], "name": hex_of(b"0.txt")}))
        .unwrap();
    std::fs::write(w.at("Keep/0.txt"), b"changed").unwrap();
    let (can, why) = w.undo_can(again);
    assert!(!can && why.contains("not as the action left it"), "{why}");
}

/// What is gone is named: the folder the things came from, or the thing itself. Before, a thing
/// that nobody touched was said to be changed when its old folder was gone.
#[test]
fn an_undo_whose_old_folder_is_gone_names_that_folder() {
    let w = world();
    let (_, moved) = w
        .act(json!({"action": "move", "things": [rel("Old/a.jpg"), rel("Old/notes.txt")], "to": rel("Keep")}))
        .unwrap();
    let old = w.at("Old");
    std::fs::rename(&old, w.at("Gone")).unwrap();
    let (can, why) = w.undo_can(moved);
    assert!(!can, "{why}");
    let said = w.undo(moved).unwrap_err().to_string();
    for words in [&why, &said] {
        assert!(
            words.contains("The folder Old is not there any more, and the things came from it"),
            "{words}"
        );
    }
    // One of the things is gone too: that one is named.
    std::fs::remove_file(w.at("Keep/notes (2).txt")).unwrap();
    let (_, why) = w.undo_can(moved);
    assert!(
        why.contains("notes (2).txt is not as the action left it"),
        "{why}"
    );
}

#[test]
fn undo_of_a_new_folder_or_file_puts_it_in_the_safe_bin_never_removes_it() {
    let w = world();
    let (_, folder) = w
        .act(json!({"action": "new_folder", "to": rel("Photos"), "name": hex_of(b"Day 1")}))
        .unwrap();
    let (_, file) = w
        .act(json!({"action": "new_file", "to": rel("Keep"), "name": hex_of(b"todo.txt")}))
        .unwrap();
    // A folder that holds something now is not taken by Undo.
    std::fs::write(w.at("Photos/Day 1/0.jpg"), b"x").unwrap();
    let (can, why) = w.undo_can(folder);
    assert!(!can && why.contains("holds 1 thing now"), "{why}");
    std::fs::remove_file(w.at("Photos/Day 1/0.jpg")).unwrap();
    assert_eq!(
        w.undo(folder).unwrap(),
        "Undone: the folder 'Day 1' is in the Safe Bin. Put back brings it back."
    );
    assert!(!w.at("Photos/Day 1").exists());
    w.undo(file).unwrap();
    assert!(!w.at("Keep/todo.txt").exists());
    // Both wait in the Safe Bin as only copies, never removed by time.
    let items: Vec<(Vec<u8>, i64, String)> = w
        .conn
        .prepare("SELECT path,retention_days,state FROM bin_items ORDER BY path")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(items.len(), 2, "{items:?}");
    for (path, days, state) in &items {
        assert_eq!(*days, tidydrive::safe::manifest::NEVER, "{path:?}");
        assert_eq!(state, "in_bin");
    }
    let binned = bin_picture(&w.place);
    assert_eq!(binned.len(), 2, "both are in the Safe Bin itself");
}

/// The overlap rule reaches the jobs that write into the Archive besides file jobs (design
/// review of the handover #15): while a Copy to Archive runs into a folder, that folder and
/// what holds it are not renamed or moved, nothing is made in it; elsewhere is free.
#[test]
fn nothing_is_renamed_or_moved_under_a_running_copy_to_archive() {
    let w = world();
    w.conn
        .execute(
            "INSERT INTO drive_copies(scan,drive,part,label,path,who,state,target,created,files,bytes)
             VALUES(0,'7e57d71e_fde44e5888ba','sdb1','Cam','/nowhere','Sam','running',?1,1,0,0)",
            [b"Photos/Trip 2019".to_vec()],
        )
        .unwrap();
    let wait = "Wait for Copy to Archive to finish: it is copying into this folder.";
    for req in [
        json!({"action": "rename", "things": [rel("Photos")], "name": hex_of(b"Pictures")}),
        json!({"action": "move", "things": [rel("Photos/Trip 2019")], "to": rel("Keep")}),
        json!({"action": "new_folder", "to": rel("Photos/Trip 2019"), "name": hex_of(b"Day 1")}),
    ] {
        assert_eq!(w.plan(req.clone()).unwrap().1.problem, wait, "{req}");
    }
    assert_eq!(
        w.plan(json!({"action": "rename", "things": [rel("Old")], "name": hex_of(b"Older")}))
            .unwrap()
            .1
            .problem,
        ""
    );
    // Once it ended, the same is free.
    w.conn
        .execute("UPDATE drive_copies SET state='done'", [])
        .unwrap();
    w.act(json!({"action": "rename", "things": [rel("Photos")], "name": hex_of(b"Pictures")}))
        .unwrap();
}
