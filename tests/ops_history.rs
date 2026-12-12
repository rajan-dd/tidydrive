//! History kinds of the file actions (04 I, ruling M17): their own words, never an earlier kind
//! with a new meaning; lines that keep the chain whole; Undo offered only on a file action's
//! own line, never on an old `copied`, `copy` or `renamed` line.

mod common;
#[path = "common/safe.rs"]
mod fix;

use common::*;
use fix::*;
use serde_json::json;
use tidydrive::safe::ops::Action;
use tidydrive::safe::ops::kinds::{self, Detail, EARLIER, offers_undo};

#[test]
fn every_action_has_its_own_kind_and_none_takes_an_earlier_one() {
    for a in Action::ALL {
        let kind = a.history_kind();
        if a == Action::Delete {
            assert_eq!(kind, "moved", "delete stays a Safe Bin move");
        } else {
            assert!(!EARLIER.contains(&kind), "{a:?} reuses {kind}");
        }
    }
    assert!(!EARLIER.contains(&kinds::UNDONE));
    assert_eq!(Action::Copy.history_kind(), "copied_to");
    assert_eq!(Action::Rename.history_kind(), "renamed_to");
    assert_eq!(Action::Move.history_kind(), "moved_to");
    assert_eq!(Action::NewFolder.history_kind(), "made");
    assert_eq!(Action::NewFile.history_kind(), "made");
    assert_eq!(Action::Upload.history_kind(), "uploaded");
}

#[test]
fn action_lines_keep_the_chain_and_only_they_offer_undo() {
    let place = Place::new();
    place.put("Keep/notes.txt", b"notes");
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, _clock) = engine(&config);
    // An old Main folder copy line and a merge's rename line, as earlier versions wrote them.
    engine
        .log(
            Some(&conn),
            "Sam",
            "copied",
            "",
            "Sam copied 2 files into Photos.",
            json!({"job": 3}),
        )
        .unwrap();
    engine
        .log(
            Some(&conn),
            "Sam",
            "renamed",
            "",
            "Sam renamed Old to Keep.",
            json!({"job": 4}),
        )
        .unwrap();
    let from = vec![b"Keep/notes.txt".to_vec()];
    for action in [
        Action::Copy,
        Action::Move,
        Action::Rename,
        Action::NewFolder,
        Action::NewFile,
        Action::Upload,
    ] {
        let detail = Detail {
            action,
            job: (action == Action::Copy).then_some(41),
            place: "archive",
            from: &from,
            to: Some(b"Old"),
            files: 1,
            bytes: 5,
        };
        let line = engine
            .log_action(
                &conn,
                "Sam",
                &detail,
                "Sam did a thing to notes.txt in Keep.",
            )
            .unwrap();
        assert_eq!(line.kind, action.history_kind());
        assert_eq!(line.detail["action"], action.word());
        assert_eq!(line.detail["from"][0], hex::encode(b"Keep/notes.txt"));
        assert_eq!(line.detail["to"], hex::encode(b"Old"));
        assert_eq!(line.detail.get("job").is_some(), action == Action::Copy);
        assert!(offers_undo(&line), "{action:?}");
    }
    // Delete is written by the Safe Bin run, with its batch, not here.
    let delete = Detail {
        action: Action::Delete,
        job: None,
        place: "archive",
        from: &from,
        to: None,
        files: 1,
        bytes: 5,
    };
    assert!(engine.log_action(&conn, "Sam", &delete, "x").is_err());
    let (lines, check) = engine.history.read_all().unwrap();
    assert!(check.problems.is_empty(), "{:?}", check.problems);
    assert_eq!(lines.len(), 8);
    for old in &lines[..2] {
        assert!(!offers_undo(old), "{}", old.kind);
    }
    // A new kind without its action, or with another action's, offers nothing.
    let mut bare = lines[2].clone();
    bare.detail = json!({"job": 41});
    assert!(!offers_undo(&bare));
    bare.detail = json!({"action": "rename"});
    assert!(!offers_undo(&bare), "a copied_to line naming a rename");
    for kind in ["moved", "undone", "put_back"] {
        bare.kind = kind.into();
        bare.detail = json!({"action": "copy"});
        assert!(!offers_undo(&bare), "{kind}");
    }
}
