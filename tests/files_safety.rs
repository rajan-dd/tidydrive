//! Stage 3a fix round 1 (reviews in fm-build/reviews/stage-3a): Undo makes every check of an
//! action (safety MUST 1, security 3), an action stopped part-way still ends in History and can
//! be undone (safety MUST 2, design D1), the rules of hidden, people's and shared folders
//! (rulings S and T), a thing inside another chosen thing (safety SHOULD 4), records kept by
//! path and Put back follow a rename and a move (06 #12, design D2), a running copy's target not
//! made yet (safety SHOULD 6), and the small 06 gaps (design D16). Made-up names only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/index.rs"]
mod index;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use server::hex_of;
use std::sync::Arc;
use tidydrive::access::Seen;
use tidydrive::config::Config;
use tidydrive::places::Ctx;
use tidydrive::safe::clock::FakeClock;
use tidydrive::safe::history;
use tidydrive::safe::ops::plan::{Plan, Ran, Request};
use tidydrive::safe::{Engine, Refusal, Who};
use tidydrive::web_safe::{Access, Caller};

struct World {
    place: Place,
    config: Config,
    conn: Connection,
    root_id: i64,
    engine: Engine,
    clock: Arc<FakeClock>,
}

fn world_with(hidden: &[&str], put: impl FnOnce(&Place)) -> World {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", b"aaaa");
    place.put("Photos/Trip 2019/Album/0.jpg", b"bbbbb");
    place.put("Old/a.jpg", b"aaaa");
    place.put("Old/0.jpg", b"bbbbb");
    place.put("Old/notes.txt", b"notes");
    place.put("Keep/notes.txt", b"notes");
    place.put("Keep/Spare/.nomedia", b"");
    put(&place);
    let mut config = place.config(&safety_extra(""));
    config.root.hidden_prefixes = hidden.iter().map(|h| h.to_string()).collect();
    let conn = place.scan(&config);
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    let (engine, clock) = engine(&config);
    World {
        place,
        config,
        conn,
        root_id,
        engine,
        clock,
    }
}

fn world() -> World {
    world_with(&[], |_| {})
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn refusal(e: anyhow::Error) -> Refusal {
    e.downcast::<Refusal>()
        .unwrap_or_else(|e| panic!("a refusal, not a failure: {e:#}"))
}

impl World {
    fn seen(&self, caller: i64, access: Access) -> Seen {
        tidydrive::access::seen(&self.conn, Caller(caller), access)
            .ok()
            .unwrap()
    }
    fn owner(&self) -> Seen {
        self.seen(0, Access::Owner)
    }
    fn plan_as(&self, seen: &Seen, req: Value) -> Result<(i64, Plan), Refusal> {
        let cx = Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: self.root_id,
            seen,
        };
        let req: Request = serde_json::from_value(req).unwrap();
        self.engine
            .plan_files(&self.conn, &cx, &req)
            .map_err(refusal)
    }
    fn plan(&self, req: Value) -> Result<(i64, Plan), Refusal> {
        self.plan_as(&self.owner(), req)
    }
    fn act_as(&self, seen: &Seen, req: Value) -> Result<(String, i64), Refusal> {
        let (id, plan) = self.plan_as(seen, req)?;
        if !plan.problem.is_empty() {
            return Err(Refusal::new(plan.problem));
        }
        let cx = Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: self.root_id,
            seen,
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
    fn act(&self, req: Value) -> Result<(String, i64), Refusal> {
        self.act_as(&self.owner(), req)
    }
    fn undo(&self, seq: i64) -> Result<String, Refusal> {
        self.engine
            .undo_action(&self.conn, &Who::Owner, seq)
            .map_err(refusal)
    }
    fn undo_can(&self, seq: i64) -> (bool, String) {
        let line = history::one(&self.conn, seq).unwrap().unwrap();
        let done = tidydrive::safe::ops::undo::undone_map(&self.conn).unwrap();
        let st = self
            .engine
            .undo_state(&self.conn, &Who::Owner, &line, &done);
        (st.can, st.why)
    }
    fn at(&self, path: &str) -> std::path::PathBuf {
        self.place.root().join(path)
    }
    /// A Copy to Archive running into `target` (as the worker leaves the row).
    fn running_copy(&self, target: &str) {
        self.conn
            .execute(
                "INSERT INTO drive_copies(scan,drive,part,label,path,who,state,target,created,files,bytes)
                 VALUES(0,'7e57d71e_fde44e5888ba','sdb1','Cam','/nowhere','Sam','running',?1,1,0,0)",
                [target.as_bytes().to_vec()],
            )
            .unwrap();
    }
    fn asha(&self, folders: &[&str]) -> Seen {
        self.conn
            .execute(
                "INSERT INTO people(name,password,folders,role,created) VALUES('Asha','x',?1,'family',1)",
                [serde_json::to_string(folders).unwrap()],
            )
            .unwrap();
        let id = self.conn.last_insert_rowid();
        self.seen(id, Access::Family)
    }
}

// ---- Safety MUST 1, security 3: Undo makes every check the action makes ----

#[test]
fn undo_waits_for_a_copy_to_archive_running_into_the_folder_or_about_to_make_it() {
    let w = world();
    let (_, seq) = w
        .act(json!({"action": "rename", "things": [rel("Photos/Trip 2019")], "name": hex_of(b"Trip 2020")}))
        .unwrap();
    // Safety probe P1: a copy runs into the renamed folder.
    w.running_copy("Photos/Trip 2020");
    let (can, why) = w.undo_can(seq);
    assert!(!can && why.contains("Wait for Copy to Archive"), "{why}");
    assert!(
        w.undo(seq)
            .unwrap_err()
            .text
            .contains("Wait for Copy to Archive")
    );
    assert!(w.at("Photos/Trip 2020").is_dir(), "nothing was renamed");
    // A copy about to make a folder below the old name (its target not made yet): the Undo
    // would make that path (safety SHOULD 6).
    w.conn
        .execute("UPDATE drive_copies SET state='done'", [])
        .unwrap();
    w.running_copy("Photos/Trip 2019/From Cam");
    let (can, why) = w.undo_can(seq);
    assert!(!can && why.contains("Wait for Copy to Archive"), "{why}");
    w.conn
        .execute("UPDATE drive_copies SET state='done'", [])
        .unwrap();
    w.undo(seq).unwrap();
}

#[test]
fn undo_puts_nothing_into_a_folder_left_alone_since() {
    // Security probe 3 and safety P2a.
    let w = world();
    let (_, seq) = w
        .act(json!({"action": "move", "things": [rel("Old/notes.txt")], "to": rel("Keep/Spare")}))
        .unwrap();
    w.conn
        .execute(
            "INSERT INTO leave_marks(mark_key,path,label,set_by,created) VALUES('l1',?1,'tax papers','owner',1)",
            [b"Old".to_vec()],
        )
        .unwrap();
    let e = w.undo(seq).unwrap_err();
    assert!(
        e.text.contains("Old is left alone (tax papers)"),
        "{}",
        e.text
    );
    assert!(w.at("Keep/Spare/notes.txt").is_file() && !w.at("Old/notes.txt").exists());
}

#[test]
fn undo_does_not_rename_a_thing_protected_since() {
    // Safety P2b.
    let w = world();
    let (_, seq) = w
        .act(json!({"action": "rename", "things": [rel("Keep/notes.txt")], "name": hex_of(b"tax.txt")}))
        .unwrap();
    w.conn
        .execute(
            "INSERT INTO protect_marks(mark_key,kind,path,set_by,created) VALUES('k1','copy',?1,'owner',1)",
            [b"Keep/tax.txt".to_vec()],
        )
        .unwrap();
    let e = w.undo(seq).unwrap_err();
    assert!(e.text.contains("is protected"), "{}", e.text);
    assert!(!e.text.contains("It is protected"), "said once: {}", e.text);
    assert!(w.at("Keep/tax.txt").is_file());
}

#[test]
fn undo_does_not_move_a_file_open_in_another_program() {
    let w = world();
    let (_, seq) = w
        .act(json!({"action": "rename", "things": [rel("Keep/notes.txt")], "name": hex_of(b"tax.txt")}))
        .unwrap();
    let writer = std::fs::OpenOptions::new()
        .append(true)
        .open(w.at("Keep/tax.txt"))
        .unwrap();
    let e = w.undo(seq).unwrap_err();
    assert!(e.text.contains("open in another program"), "{}", e.text);
    // The forward action is refused the same way (design D16).
    let e = w
        .act(json!({"action": "rename", "things": [rel("Keep/tax.txt")], "name": hex_of(b"tax 2.txt")}))
        .unwrap_err();
    assert!(e.text.contains("open in another program"), "{}", e.text);
    drop(writer);
    w.undo(seq).unwrap();
}

#[test]
fn undo_of_a_new_folder_waits_for_a_copy_whose_part_files_wait_in_it() {
    // Safety, Undo of a made folder under a running copy: its part-files wait in that folder.
    let w = world();
    let (_, seq) = w
        .act(json!({"action": "new_folder", "to": rel("Photos"), "name": hex_of(b"Day 1")}))
        .unwrap();
    w.running_copy("Photos/Day 1/From Cam");
    let (can, why) = w.undo_can(seq);
    assert!(!can && why.contains("Wait for Copy to Archive"), "{why}");
    assert!(w.undo(seq).is_err());
    assert!(w.at("Photos/Day 1").is_dir());
}

#[test]
fn undo_of_a_new_folder_that_holds_something_now_is_refused() {
    // Ruling U(c).
    let w = world();
    let (_, seq) = w
        .act(json!({"action": "new_folder", "to": rel("Photos"), "name": hex_of(b"Day 1")}))
        .unwrap();
    std::fs::write(w.at("Photos/Day 1/0.jpg"), b"x").unwrap();
    let e = w.undo(seq).unwrap_err();
    assert!(
        e.text.contains("holds 1 thing now that Undo did not make"),
        "{}",
        e.text
    );
    assert!(w.at("Photos/Day 1/0.jpg").is_file());
}

// ---- Safety MUST 2, design D1: every step journaled; a part-way end is in History ----

#[test]
fn a_move_that_fails_part_way_ends_in_history_and_what_moved_can_be_undone() {
    // Safety probe P4: the record beside the Safe Bin cannot be written.
    let w = world();
    let bin = w.at(".tidydrive-safebin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("renames.jsonl"), b"").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
        bin.join("renames.jsonl"),
        std::fs::Permissions::from_mode(0o444),
    )
    .unwrap();
    let before = history::page(&w.conn, None, 100).unwrap().len();
    let (id, plan) = w
        .plan(json!({"action": "move", "things": [rel("Old/a.jpg"), rel("Old/0.jpg")], "to": rel("Keep")}))
        .unwrap();
    let cx_seen = w.owner();
    let cx = Ctx {
        conn: &w.conn,
        config: &w.config,
        root_id: w.root_id,
        seen: &cx_seen,
    };
    let e = refusal(
        w.engine
            .run_files(&w.conn, &cx, id, &plan.button, None)
            .unwrap_err(),
    );
    assert!(
        e.text.starts_with("1 of 2 things moved; then it stopped"),
        "{}",
        e.text
    );
    assert!(w.at("Keep/a.jpg").is_file() && w.at("Old/0.jpg").is_file());
    let lines = history::page(&w.conn, None, 100).unwrap();
    assert_eq!(lines.len(), before + 1, "a History line for what moved");
    assert_eq!(lines[0].kind, "moved_to");
    let state: (String, Option<i64>) = w
        .conn
        .query_row("SELECT state,seq FROM file_jobs WHERE id=?1", [id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(state, ("failed".into(), Some(lines[0].seq)));
    std::fs::set_permissions(
        bin.join("renames.jsonl"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert_eq!(
        w.undo(lines[0].seq).unwrap(),
        "Undone: 1 file went back to Old."
    );
    assert!(w.at("Old/a.jpg").is_file());
}

#[test]
fn an_undo_that_fails_part_way_says_what_went_back_and_the_rest_can_still_be_undone() {
    let w = world();
    let (_, seq) = w
        .act(json!({"action": "move", "things": [rel("Old/a.jpg"), rel("Old/0.jpg")], "to": rel("Keep")}))
        .unwrap();
    let bin = w.at(".tidydrive-safebin");
    std::fs::create_dir_all(&bin).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(bin.join("renames.jsonl"), b"").unwrap();
    let names = |m| {
        std::fs::set_permissions(
            bin.join("renames.jsonl"),
            std::fs::Permissions::from_mode(m),
        )
        .unwrap()
    };
    names(0o444);
    let e = w.undo(seq).unwrap_err();
    assert!(e.text.starts_with("1 of 2 things went back"), "{}", e.text);
    let line = history::page(&w.conn, None, 1).unwrap().remove(0);
    assert_eq!(
        (line.kind.as_str(), &line.detail["of"]),
        ("undone", &json!(seq))
    );
    names(0o644);
    let (can, why) = w.undo_can(seq);
    assert!(can, "{why}");
    w.undo(seq).unwrap();
    assert!(w.at("Old/a.jpg").is_file() && w.at("Old/0.jpg").is_file());
    assert_eq!(w.undo_can(seq).1, "This was undone already.");
}

// ---- Rulings S and T: hidden, people's and shared folders ----

#[test]
fn a_hidden_folder_or_one_above_it_is_renamed_by_the_owner_and_stays_hidden() {
    // S(i), in any letter case and with a name that is not ASCII (safety probe P7): refused
    // until 3c; since T1b-2 (S item 4) the owner renames or moves it and the hidden folder
    // follows, in any capitals, so nothing leaves hidden.
    let w = world_with(&["owner/PRIVATE", "Privé"], |p| {
        p.put("Owner/Private/a.jpg", b"pppp");
        p.put("Privé/b.jpg", b"qqqq");
    });
    for (thing, name) in [
        ("Owner/Private", "Private 2"),
        ("Owner", "Owner 2"),
        ("Privé", "Diary"),
    ] {
        let (_, plan) = w
            .plan(json!({"action": "rename", "things": [rel(thing)], "name": hex_of(name.as_bytes())}))
            .unwrap();
        assert_eq!(plan.problem, "", "{thing}");
        assert!(!plan.leaves_hidden, "{thing}: it stays hidden");
    }
    let (_, plan) = w
        .plan(json!({"action": "move", "things": [rel("Owner")], "to": rel("Keep")}))
        .unwrap();
    assert!(!plan.leaves_hidden);
    w.act(
        json!({"action": "rename", "things": [rel("Owner/Private")], "name": hex_of(b"Private 2")}),
    )
    .unwrap();
    let hidden: String = w
        .conn
        .query_row("SELECT hidden_prefixes FROM roots", [], |r| r.get(0))
        .unwrap();
    assert!(hidden.contains("Owner/Private 2"), "{hidden}");
    assert!(w.at("Owner/Private 2/a.jpg").is_file());
}

#[test]
fn taking_things_out_of_a_hidden_folder_is_the_owners_and_asks_first() {
    // S(ii).
    let w = world_with(&["Owner/Private"], |p| {
        p.put("Owner/Private/a.jpg", b"pppp")
    });
    let (_, plan) = w
        .plan(json!({"action": "move", "things": [rel("Owner/Private/a.jpg")], "to": rel("Keep")}))
        .unwrap();
    assert!(plan.needs_dialog && plan.leaves_hidden, "{plan:?}");
    assert!(
        plan.lines
            .iter()
            .any(|l| l.contains("Family and viewers will see it there"))
    );
    // A rename inside the hidden folder stays hidden: no dialog.
    let (_, plan) = w
        .plan(json!({"action": "rename", "things": [rel("Owner/Private/a.jpg")], "name": hex_of(b"b.jpg")}))
        .unwrap();
    assert!(!plan.needs_dialog);
    // The owner moves something into the hidden folder: the dialog says family will no longer
    // see it (S addition 1); the Undo of that move would take it out, so Undo is refused.
    let (_, plan) = w
        .plan(json!({"action": "move", "things": [rel("Keep/notes.txt")], "to": rel("Owner/Private")}))
        .unwrap();
    assert!(plan.needs_dialog && plan.enters_hidden);
    let (_, seq) = w
        .act(json!({"action": "move", "things": [rel("Keep/notes.txt")], "to": rel("Owner/Private")}))
        .unwrap();
    let (can, why) = w.undo_can(seq);
    assert!(!can && why.contains("hidden by a setting"), "{why}");
}

#[test]
fn a_family_member_may_not_give_a_name_below_a_hidden_prefix() {
    // S addition 1, in words that do not say why; the same rule as copy landing.
    let w = world_with(&["Kids/Asha/Private"], |p| {
        p.put("Kids/Asha/Box/a.jpg", b"kkkk")
    });
    let asha = w.asha(&["Kids/Asha"]);
    let e = w
        .act_as(&asha, json!({"action": "rename", "things": [rel("Kids/Asha/Box")], "name": hex_of(b"PRIVATE")}))
        .unwrap_err();
    assert_eq!(
        e.text,
        "'PRIVATE' cannot be used as a name here. Choose another name."
    );
    let e = w
        .act_as(
            &asha,
            json!({"action": "new_folder", "to": rel("Kids/Asha"), "name": hex_of(b"private")}),
        )
        .unwrap_err();
    assert_eq!(
        e.text,
        "'private' cannot be used as a name here. Choose another name."
    );
    assert!(!w.at("Kids/Asha/private").exists());
    // The owner may, through the dialog.
    let (_, plan) = w
        .plan(json!({"action": "rename", "things": [rel("Kids/Asha/Box")], "name": hex_of(b"Private")}))
        .unwrap();
    assert!(plan.needs_dialog && plan.enters_hidden);
}

#[test]
fn undo_of_a_new_folder_made_in_a_hidden_folder_stays_hidden_in_the_safe_bin() {
    // S addition 2: what goes to the Safe Bin from a hidden folder stays hidden by its old path.
    let w = world_with(&["Owner/Private"], |p| {
        p.put("Owner/Private/a.jpg", b"pppp")
    });
    let (_, seq) = w
        .act(json!({"action": "new_folder", "to": rel("Owner/Private"), "name": hex_of(b"Day 1")}))
        .unwrap();
    w.undo(seq).unwrap();
    let path: Vec<u8> = w
        .conn
        .query_row("SELECT path FROM bin_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(path, b"Owner/Private/Day 1");
    let viewer = Seen::of(&w.conn, Who::Owner, Access::Viewer { everything: true }).unwrap();
    assert!(!viewer.sees_binned(&path));
    assert!(w.owner().sees_binned(&path));
}

#[test]
fn a_persons_folder_a_shared_folder_and_the_folders_above_them_follow_the_owners_rename() {
    // Ruling T: the stop-gap refused these until 3c; since T1b-2 (T item 3) the owner's rename
    // or move takes the lists along. The permanent rule stands (security probe: Kids/Asha moved
    // into Owner/Private).
    let w = world_with(&["Owner/Private"], |p| {
        p.put("Kids/Asha/a.jpg", b"kkkk");
        p.put("Owner/Private/a.jpg", b"pppp");
        p.put("Shared/s.jpg", b"ssss");
    });
    w.asha(&["Kids/Asha"]);
    tidydrive::db::set_setting(&w.conn, "shared_folders", "[\"Shared\"]").unwrap();
    // The permanent rule: a person's folder never below a hidden prefix.
    let e = w
        .plan(json!({"action": "move", "things": [rel("Kids/Asha")], "to": rel("Owner/Private")}))
        .unwrap_err();
    assert_eq!(
        e.text,
        "A person's own folder or a shared folder can never be inside a folder hidden by a setting."
    );
    for req in [
        json!({"action": "move", "things": [rel("Kids/Asha")], "to": rel("Keep")}),
        json!({"action": "rename", "things": [rel("Kids/Asha")], "name": hex_of(b"Asha 2")}),
        json!({"action": "rename", "things": [rel("Kids")], "name": hex_of(b"Children")}),
        json!({"action": "rename", "things": [rel("Shared")], "name": hex_of(b"Ours")}),
    ] {
        let (_, plan) = w.plan(req.clone()).unwrap();
        assert_eq!(plan.problem, "", "{req}");
    }
    w.act(json!({"action": "rename", "things": [rel("Shared")], "name": hex_of(b"Ours")}))
        .unwrap();
    assert_eq!(
        tidydrive::db::setting(&w.conn, "shared_folders")
            .unwrap()
            .as_deref(),
        Some("[\"Ours\"]")
    );
    // Inside a person's folder, things are renamed as before.
    w.act(
        json!({"action": "rename", "things": [rel("Kids/Asha/a.jpg")], "name": hex_of(b"b.jpg")}),
    )
    .unwrap();
    let folders: String = w
        .conn
        .query_row("SELECT folders FROM people WHERE name='Asha'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(folders, "[\"Kids/Asha\"]");
}

// ---- Safety SHOULD 4, 6; ruling U ----

#[test]
fn a_thing_inside_another_chosen_thing_is_refused_before_anything_moves() {
    let w = world();
    let e = w
        .plan(json!({"action": "move", "things": [rel("Photos/Trip 2019"), rel("Photos/Trip 2019/a.jpg")], "to": rel("Keep")}))
        .unwrap_err();
    assert!(
        e.text
            .contains("is inside Photos > Trip 2019, which is chosen too"),
        "{}",
        e.text
    );
    // Through ticks (T1b-2): a thing ticked inside a ticked folder goes with the folder, whole;
    // the Plan names the folder only (it was refused in 3a).
    let (_, plan) = w
        .plan(json!({"action": "move", "pick": {"base": rel("Photos"), "include": [rel("Photos/Trip 2019"), rel("Photos/Trip 2019/a.jpg")]}, "to": rel("Keep")}))
        .unwrap();
    assert_eq!(plan.things.len(), 1, "{plan:?}");
    assert_eq!(plan.things[0].shown, "Photos/Trip 2019");
    assert!(plan.layout.is_empty(), "the folder goes whole into Keep");
    assert!(w.at("Photos/Trip 2019/a.jpg").is_file());
}

#[test]
fn nothing_is_made_at_the_folder_a_running_copy_is_about_to_make() {
    let w = world();
    w.running_copy("Photos/From Cam");
    let wait = "Wait for Copy to Archive to finish: it is copying into this folder.";
    for req in [
        json!({"action": "new_folder", "to": rel("Photos"), "name": hex_of(b"From Cam")}),
        json!({"action": "rename", "things": [rel("Photos/Trip 2019")], "name": hex_of(b"From Cam")}),
        json!({"action": "move", "things": [rel("Keep/Spare")], "to": rel("Photos")}),
    ] {
        let problem = w
            .plan(req.clone())
            .map(|p| p.1.problem)
            .unwrap_or_else(|e| e.text);
        if req["action"] == "move" {
            assert_eq!(problem, "", "{req}: Spare is beside it");
        } else {
            assert_eq!(problem, wait, "{req}");
        }
    }
}

#[test]
fn ticks_of_part_of_a_folder_or_of_two_folders_keep_the_layout_and_one_rename_is_whole() {
    let w = world();
    // T1b-2 (planning AQ 3, file 17 T1): refused in 3a; now a move or a copy that keeps the
    // layout.
    for req in [
        json!({"action": "move", "pick": {"base": rel(""), "include": [rel("Photos/Trip 2019")], "exclude": [rel("Photos/Trip 2019/a.jpg")]}, "to": rel("Keep")}),
        json!({"action": "move", "pick": {"base": rel(""), "include": [rel("Old/a.jpg"), rel("Keep/notes.txt")]}, "to": rel("Photos")}),
        json!({"action": "copy", "pick": {"base": rel(""), "include": [rel("Old/a.jpg"), rel("Keep/notes.txt")]}, "to": rel("Photos")}),
    ] {
        let (_, plan) = w.plan(req.clone()).unwrap();
        assert_eq!(plan.problem, "", "{req}");
        assert!(!plan.layout.is_empty(), "{req}");
    }
    // A rename of one ticked folder keeps all that is inside it: unticked things do not count.
    w.act(json!({"action": "rename", "pick": {"base": rel("Photos"), "include": [rel("Photos/Trip 2019")], "exclude": [rel("Photos/Trip 2019/a.jpg")]}, "name": hex_of(b"Trip 2020")}))
        .unwrap();
    assert!(w.at("Photos/Trip 2020/a.jpg").is_file());
}

#[test]
fn a_move_of_more_than_200_things_is_a_job_and_nothing_changes_at_the_plan() {
    // Ruling U(a) refused it in 3a; file 17 T1 (T1b-2) makes it a move job.
    let w = world_with(&[], |p| {
        for i in 0..201 {
            p.put(&format!("Old/Many/{i}.jpg"), format!("{i}").as_bytes());
        }
    });
    let things: Vec<Value> = (0..201)
        .map(|i| rel(&format!("Old/Many/{i}.jpg")))
        .collect();
    let rows = index::index_rows(&w.conn);
    let before = tree(&w.place);
    let (_, plan) = w
        .plan(json!({"action": "move", "things": things, "to": rel("Keep")}))
        .unwrap();
    assert_eq!(plan.problem, "");
    assert!(!plan.instant, "a job");
    tree_check(&w.place, &before, &[]);
    assert_eq!(index::index_rows(&w.conn), rows);
}

// ---- 06 #12, design D2: records kept by path, and Put back, follow a rename and a move ----

#[test]
fn records_kept_by_path_and_put_back_follow_a_rename_and_a_move() {
    let w = world();
    // In the Safe Bin before: an extra whose kept copy is in the folder renamed below, and a
    // thing that was in that folder.
    let planted = plant_binned(
        &w.place,
        &[b"Old/a.jpg", b"Photos/Trip 2019/Album/0.jpg"],
        &[Some(b"Photos/Trip 2019/a.jpg"), Some(b"Old/0.jpg")],
        30,
        T0,
    );
    w.engine.recover().unwrap();
    for (key, path) in [
        ("l1", "Photos/Trip 2019/Album"),
        ("k1", "Photos/Trip 2019/a.jpg"),
    ] {
        w.conn.execute(
            if key == "l1" {
                "INSERT INTO leave_marks(mark_key,path,label,set_by,created) VALUES(?1,?2,'their own','owner',1)"
            } else {
                "INSERT INTO protect_marks(mark_key,kind,path,set_by,created) VALUES(?1,'copy',?2,'owner',1)"
            },
            rusqlite::params![key, path.as_bytes().to_vec()],
        )
        .unwrap();
    }
    w.clock.set(T0 + 10);
    w.act(json!({"action": "rename", "things": [rel("Photos/Trip 2019")], "name": hex_of(b"Trip 2020")}))
        .unwrap();
    w.act(json!({"action": "move", "things": [rel("Photos/Trip 2020")], "to": rel("Keep")}))
        .unwrap();
    let one = |sql: &str| -> Vec<u8> { w.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(one("SELECT path FROM leave_marks"), b"Keep/Trip 2020/Album");
    assert_eq!(
        one("SELECT path FROM protect_marks"),
        b"Keep/Trip 2020/a.jpg"
    );
    assert_eq!(
        one("SELECT keeper FROM bin_items WHERE n=0"),
        b"Keep/Trip 2020/a.jpg"
    );
    // The Safe Bin's own record says the same, as Put back and the keeper checks read it.
    let bin = tidydrive::safe::disk::Folder::open_path(&w.at(".tidydrive-safebin")).unwrap();
    let bd = tidydrive::safe::back::BatchDir::open(&bin, &planted.batch)
        .unwrap()
        .unwrap();
    assert_eq!(
        bd.batch.items[&0].item.keeper_bytes().unwrap(),
        b"Keep/Trip 2020/a.jpg"
    );
    assert_eq!(
        bd.batch.items[&1].item.path_bytes(),
        b"Keep/Trip 2020/Album/0.jpg"
    );
    // Put back lands at the new place and never makes the old folder again.
    w.engine
        .put_back(
            &Who::Owner,
            tidydrive::safe::back::Target::Item(&planted.batch, 1),
        )
        .unwrap();
    assert_eq!(
        std::fs::read(w.at("Keep/Trip 2020/Album/0.jpg")).unwrap(),
        b"bbbbb"
    );
    assert!(!w.at("Photos/Trip 2019").exists() && !w.at("Photos/Trip 2020").exists());
}

// ---- Design D16: the small 06 gaps ----

#[test]
fn a_name_taken_between_the_plan_and_the_run_is_refused_and_nothing_is_replaced() {
    let w = world();
    let (id, plan) = w
        .plan(json!({"action": "new_folder", "to": rel("Photos"), "name": hex_of(b"Day 1")}))
        .unwrap();
    std::fs::write(w.at("Photos/day 1"), b"someone else's").unwrap();
    let seen = w.owner();
    let cx = Ctx {
        conn: &w.conn,
        config: &w.config,
        root_id: w.root_id,
        seen: &seen,
    };
    let e = refusal(
        w.engine
            .run_files(&w.conn, &cx, id, &plan.button, None)
            .unwrap_err(),
    );
    assert!(e.text.contains("'day 1' is there already"), "{}", e.text);
    assert_eq!(
        std::fs::read(w.at("Photos/day 1")).unwrap(),
        b"someone else's"
    );
    let state: String = w
        .conn
        .query_row("SELECT state FROM file_jobs WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(state, "failed", "the Plan does not stay planned");
}

#[test]
fn an_action_during_a_running_scan_is_done_and_one_more_scan_follows() {
    let w = world();
    // A scan that began, not finished.
    let run = tidydrive::scan::begin(&w.conn, &w.config).unwrap();
    w.act(json!({"action": "new_folder", "to": rel("Photos"), "name": hex_of(b"Day 1")}))
        .unwrap();
    assert!(w.at("Photos/Day 1").is_dir());
    tidydrive::safe::reindex::scan_finished(&w.conn, run).unwrap();
    assert!(
        tidydrive::safe::reindex::scan_wanted(&w.conn).unwrap(),
        "the running scan does not settle an action made during it"
    );
    let owed = w
        .conn
        .query_row(
            "SELECT count(*) FROM whole_owed WHERE why=?1",
            [tidydrive::scan::owed::DURING_SCAN],
            |r| r.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(owed, 1, "a whole scan, not only the pass");
}

#[test]
fn a_second_action_moves_the_pass_on() {
    let w = world();
    w.act(json!({"action": "new_folder", "to": rel("Photos"), "name": hex_of(b"Day 1")}))
        .unwrap();
    w.clock.set(T0 + 8);
    w.act(json!({"action": "new_folder", "to": rel("Photos"), "name": hex_of(b"Day 2")}))
        .unwrap();
    w.clock.set(T0 + 11);
    assert!(
        !w.engine.settle_due(),
        "10 seconds after the last action, not the first (ruling CO a)"
    );
    w.clock.set(T0 + 18);
    assert!(w.engine.settle_due());
    assert!(!w.engine.settle_due(), "once");
}

#[test]
fn undo_of_a_new_item_is_not_one_of_the_first_three_moves() {
    // Safety NIT 9: the typed-MOVE rule counts the person's own moves only.
    let w = world();
    for name in ["Day 1", "Day 2", "Day 3"] {
        let (_, seq) = w
            .act(json!({"action": "new_folder", "to": rel("Photos"), "name": hex_of(name.as_bytes())}))
            .unwrap();
        w.undo(seq).unwrap();
    }
    let moves: i64 = w
        .conn
        .query_row(
            "SELECT count(*) FROM history WHERE kind='moved' AND who='Sam' AND coalesce(json_extract(detail,'$.undo'),0)=0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(moves, 0);
    let all: i64 = w
        .conn
        .query_row("SELECT count(*) FROM history WHERE kind='moved'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(all, 3, "each Undo is a Safe Bin move, written as one");
}

// ---- Fix round 2: security R2-1, the hidden crossing on the name a thing really arrives under ----

#[test]
fn a_move_that_arrives_numbered_out_of_a_hidden_folder_asks_first() {
    // The reviewer's probe: `Owner/Private/Private` into `Owner` arrives as `Owner/Private (2)`,
    // which family and viewers see.
    let w = world_with(&["Owner/Private"], |p| {
        p.put("Owner/Private/Private/y.txt", b"yyyy");
    });
    let (_, plan) = w
        .plan(
            json!({"action": "move", "things": [rel("Owner/Private/Private")], "to": rel("Owner")}),
        )
        .unwrap();
    assert!(plan.leaves_hidden && plan.needs_dialog, "{plan:?}");
    assert!(
        plan.lines
            .iter()
            .any(|l| l == "'Private' is taken there: it arrives as 'Private (2)'."),
        "{:?}",
        plan.lines
    );
    assert!(
        plan.lines.iter().any(|l| l
            == "Family and viewers will see it there: it leaves a folder hidden by a setting."),
        "{:?}",
        plan.lines
    );
    w.act(json!({"action": "move", "things": [rel("Owner/Private/Private")], "to": rel("Owner")}))
        .unwrap();
    assert!(w.at("Owner/Private (2)/y.txt").is_file());
}

#[test]
fn a_move_that_arrives_numbered_into_a_visible_name_is_not_said_to_be_hidden() {
    // The reverse: `Work/Private` into `Owner` arrives as the visible `Owner/Private (2)`.
    let w = world_with(&["Owner/Private"], |p| {
        p.put("Owner/Private/a.jpg", b"pppp");
        p.put("Work/Private/b.txt", b"bbbb");
    });
    let (_, plan) = w
        .plan(json!({"action": "move", "things": [rel("Work/Private")], "to": rel("Owner")}))
        .unwrap();
    assert!(!plan.enters_hidden && !plan.leaves_hidden, "{plan:?}");
    assert!(
        !plan.lines.iter().any(|l| l.contains("no longer see it")),
        "{:?}",
        plan.lines
    );
}

#[test]
fn a_name_taken_after_the_plan_that_changes_the_crossing_stops_the_move() {
    // The Plan: `Work/Private` arrives as `Owner/Private`, hidden (no such folder yet). Before
    // the run a folder `Owner/private` is made: it would arrive as the visible
    // `Owner/Private (2)`. The run decides again on the real name and moves nothing.
    let w = world_with(&["Owner/Private"], |p| {
        p.put("Owner/Album/0.jpg", b"oooo");
        p.put("Work/Private/b.txt", b"bbbb");
    });
    let (id, plan) = w
        .plan(json!({"action": "move", "things": [rel("Work/Private")], "to": rel("Owner")}))
        .unwrap();
    assert!(plan.enters_hidden, "{plan:?}");
    std::fs::create_dir(w.at("Owner/private")).unwrap();
    let seen = w.owner();
    let cx = Ctx {
        conn: &w.conn,
        config: &w.config,
        root_id: w.root_id,
        seen: &seen,
    };
    let e = refusal(
        w.engine
            .run_files(&w.conn, &cx, id, &plan.button, None)
            .unwrap_err(),
    );
    assert_eq!(
        e.text,
        // One sentence for "it changed under the lock", the exact words of ruling Z (3b
        // design review round 2, NIT D).
        "Something changed since this was asked. Nothing was changed."
    );
    assert!(w.at("Work/Private/b.txt").is_file());
    assert!(!w.at("Owner/Private (2)").exists() && !w.at("Owner/private (2)").exists());
}

// ---- Fix round 2: security R2-2 = safety R2-1, a left-alone way-back folder at the Plan ----

#[test]
fn history_and_the_move_plan_say_at_once_that_a_left_alone_folder_takes_nothing() {
    let w = world();
    let (_, seq) = w
        .act(json!({"action": "move", "things": [rel("Old/notes.txt")], "to": rel("Keep/Spare")}))
        .unwrap();
    w.conn
        .execute(
            "INSERT INTO leave_marks(mark_key,path,label,set_by,created) VALUES('l1',?1,'tax papers','owner',1)",
            [b"Old".to_vec()],
        )
        .unwrap();
    let words = "Old is left alone (tax papers), so TidyDrive puts nothing into it.";
    let (can, why) = w.undo_can(seq);
    assert!(!can, "History offers an Undo the run refuses");
    assert_eq!(why, words);
    // The forward Move dialog: the button is off, with the words.
    let (_, plan) = w
        .plan(json!({"action": "move", "things": [rel("Keep/notes.txt")], "to": rel("Old")}))
        .unwrap();
    assert_eq!(plan.problem, words);
}

// ---- Fix round 2: safety R2-3, a rename in the same second as a Safe Bin move ----

#[test]
fn a_safe_bin_item_binned_in_the_second_of_a_rename_keeps_its_own_place() {
    // In one second (the clock does not move): Keep/Spare is renamed to 'Spare 2', a new
    // Keep/Spare is made with a file in it, and that file goes to the Safe Bin (Undo of making
    // it). Put back brings it to Keep/Spare, not into 'Spare 2'.
    let w = world();
    std::fs::create_dir_all(w.at(".tidydrive-safebin")).unwrap();
    w.act(json!({"action": "rename", "things": [rel("Keep/Spare")], "name": hex_of(b"Spare 2")}))
        .unwrap();
    w.act(json!({"action": "new_folder", "to": rel("Keep"), "name": hex_of(b"Spare")}))
        .unwrap();
    let (_, seq) = w
        .act(json!({"action": "new_file", "to": rel("Keep/Spare"), "name": hex_of(b"notes.txt")}))
        .unwrap();
    w.undo(seq).unwrap();
    let (batch, n): (String, u32) = w
        .conn
        .query_row("SELECT batch,n FROM bin_items", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    let bin = tidydrive::safe::disk::Folder::open_path(&w.at(".tidydrive-safebin")).unwrap();
    let bd = tidydrive::safe::back::BatchDir::open(&bin, &batch)
        .unwrap()
        .unwrap();
    assert_eq!(
        bd.batch.items[&n].item.path_bytes(),
        b"Keep/Spare/notes.txt"
    );
    w.engine
        .put_back(&Who::Owner, tidydrive::safe::back::Target::Item(&batch, n))
        .unwrap();
    assert!(w.at("Keep/Spare/notes.txt").is_file());
    assert!(!w.at("Keep/Spare 2/notes.txt").exists());
}

// ---- Fix round 2: safety R2-4, true words for a part-way end ----

#[test]
fn a_part_way_undo_says_the_rest_can_still_be_undone() {
    let w = world();
    let (_, seq) = w
        .act(json!({"action": "move", "things": [rel("Old/a.jpg"), rel("Old/0.jpg")], "to": rel("Keep")}))
        .unwrap();
    let bin = w.at(".tidydrive-safebin");
    std::fs::create_dir_all(&bin).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(bin.join("renames.jsonl"), b"").unwrap();
    std::fs::set_permissions(
        bin.join("renames.jsonl"),
        std::fs::Permissions::from_mode(0o444),
    )
    .unwrap();
    let e = w.undo(seq).unwrap_err();
    assert_eq!(
        e.text,
        "1 of 2 things went back; then it stopped: the rename could not be written beside the Safe Bin. The rest can still be undone from History."
    );
    let line = history::page(&w.conn, None, 1).unwrap().remove(0);
    assert_eq!(line.kind, "undone");
    assert!(
        !line.text.contains("What was done can be undone"),
        "an undone line has no Undo: {}",
        line.text
    );
    assert!(
        line.text.starts_with("Sam undid part of a move: 1 of 2 things went back (")
            && line.text.ends_with(
                "); then it stopped: the rename could not be written beside the Safe Bin. The rest can still be undone from the line of the move."
            ),
        "{}",
        line.text
    );
}
