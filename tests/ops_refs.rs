//! Naming things for an action (03 section 3, 04 E): each Ref found for the person with the
//! need the action has, through the one change rule (`Seen::may_change`), then opened again
//! through disk.rs as the very thing that was found.

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use rusqlite::Connection;
use server::hex_of;
use tidydrive::access::Seen;
use tidydrive::config::Config;
use tidydrive::places::{Ctx, Need, Ref};
use tidydrive::safe::Refusal;
use tidydrive::safe::ops::Action;
use tidydrive::safe::ops::refs::{
    self, CHANGED, MOST_THINGS, NOT_THIS_VERSION, PICK_FOLDER, TOP, TWICE, open_to_change,
    resolve_for,
};
use tidydrive::web_safe::{Access, Caller};

struct World {
    place: Place,
    config: Config,
    conn: Connection,
    root_id: i64,
    asha: i64,
}

fn world() -> World {
    let place = Place::new();
    place.put("Kids/Asha/Album/a.jpg", b"a");
    place.put("Kids/Asha/0.jpg", b"b");
    place.put("Shared/1.jpg", b"s");
    place.put("Owner/a.jpg", b"o");
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    tidydrive::db::set_setting(&conn, "shared_folders", r#"["Shared"]"#).unwrap();
    conn.execute(
        "INSERT INTO people(name,password,folders,role,created) VALUES('Asha','x','[\"Kids/Asha\"]','family',1)",
        [],
    )
    .unwrap();
    let asha = conn.last_insert_rowid();
    World {
        place,
        config,
        conn,
        root_id,
        asha,
    }
}

impl World {
    fn seen(&self, caller: i64, access: Access) -> Seen {
        tidydrive::access::seen(&self.conn, Caller(caller), access)
            .ok()
            .expect("a person")
    }
    fn ctx<'a>(&'a self, seen: &'a Seen) -> Ctx<'a> {
        Ctx {
            conn: &self.conn,
            config: &self.config,
            root_id: self.root_id,
            seen,
        }
    }
    fn resolve(
        &self,
        seen: &Seen,
        action: Action,
        things: &[&[u8]],
        to: Option<&[u8]>,
    ) -> Result<refs::Found, Refusal> {
        let things: Vec<Ref> = things.iter().map(|p| rel(p)).collect();
        let to = to.map(rel);
        resolve_for(&self.ctx(seen), action, &things, to.as_ref())
            .map_err(|e| e.downcast::<Refusal>().unwrap())
    }
}

fn rel(path: &[u8]) -> Ref {
    Ref::from_parts("archive", None, Some(&hex_of(path)), None, None).unwrap()
}

#[test]
fn each_action_asks_what_it_needs_of_its_things_and_its_target() {
    assert_eq!(
        refs::needs(Action::Copy),
        (Some(Need::See), Some(Need::Into))
    );
    assert_eq!(
        refs::needs(Action::Move),
        (Some(Need::Change), Some(Need::Into))
    );
    for a in [Action::Delete, Action::Rename] {
        assert_eq!(refs::needs(a), (Some(Need::Change), None));
    }
    for a in [Action::NewFolder, Action::NewFile, Action::Upload] {
        assert_eq!(refs::needs(a), (None, Some(Need::Into)));
    }
}

/// 03 section 10 through the one rule: family copies from a shared folder into their own, but
/// cannot move or delete there, nor touch the top of their own list; viewers change nothing.
#[test]
fn family_changes_only_below_their_own_folders_and_copies_from_what_they_see() {
    let w = world();
    let asha = w.seen(w.asha, Access::Family);
    let album: &[u8] = b"Kids/Asha/Album";
    assert!(
        w.resolve(&asha, Action::Copy, &[b"Shared/1.jpg"], Some(album))
            .is_ok()
    );
    assert!(
        w.resolve(&asha, Action::Move, &[b"Kids/Asha/0.jpg"], Some(album))
            .is_ok()
    );
    assert!(
        w.resolve(&asha, Action::NewFolder, &[], Some(album))
            .is_ok()
    );
    // Into the top of her own folder, yes; renaming or deleting it, no (below).
    assert!(
        w.resolve(&asha, Action::NewFolder, &[], Some(&b"Kids/Asha"[..]))
            .is_ok()
    );
    for (action, things, to) in [
        (Action::Move, &[&b"Shared/1.jpg"[..]][..], Some(album)),
        (Action::Delete, &[&b"Shared/1.jpg"[..]][..], None),
        (Action::Copy, &[&b"Owner/a.jpg"[..]][..], Some(album)),
        (
            Action::Copy,
            &[&b"Kids/Asha/0.jpg"[..]][..],
            Some(&b"Shared"[..]),
        ),
        (Action::Rename, &[&b"Kids/Asha"[..]][..], None),
        (Action::Delete, &[&b"Kids/Asha"[..]][..], None),
        (Action::NewFile, &[][..], Some(&b"Kids"[..])),
        (Action::NewFile, &[][..], Some(&b""[..])),
    ] {
        let no = w.resolve(&asha, action, things, to).err().unwrap();
        assert!(no.not_allowed, "{action:?} {things:?} {to:?}: {no:?}");
    }
    for everything in [true, false] {
        let viewer = w.seen(w.asha, Access::Viewer { everything });
        let no = w
            .resolve(&viewer, Action::Copy, &[b"Kids/Asha/0.jpg"], Some(album))
            .err()
            .unwrap();
        assert!(no.not_allowed);
    }
}

#[test]
fn what_no_action_may_do_is_refused_before_anything_is_opened_for_writing() {
    let w = world();
    let owner = w.seen(0, Access::Owner);
    let text =
        |action, things: &[&[u8]], to| w.resolve(&owner, action, things, to).err().unwrap().text;
    // The top of the Archive is never a thing to rename, move or delete; it can be a target.
    assert_eq!(text(Action::Rename, &[b""], None), TOP);
    assert_eq!(text(Action::Delete, &[b""], None), TOP);
    assert_eq!(text(Action::Move, &[b""], Some(b"Owner")), TOP);
    assert!(
        w.resolve(&owner, Action::Move, &[b"Owner/a.jpg"], Some(b""))
            .is_ok()
    );
    // A target that is a file, or none.
    assert_eq!(
        text(Action::Copy, &[b"Owner/a.jpg"], Some(b"Shared/1.jpg")),
        PICK_FOLDER
    );
    assert_eq!(text(Action::Copy, &[b"Owner/a.jpg"], None), PICK_FOLDER);
    assert_eq!(text(Action::NewFolder, &[], None), PICK_FOLDER);
    // Counts.
    assert_eq!(
        text(Action::Copy, &[], Some(b"Owner")),
        "Choose something first."
    );
    assert_eq!(
        text(Action::Rename, &[b"Owner/a.jpg", b"Shared/1.jpg"], None),
        "Rename one thing at a time."
    );
    assert_eq!(
        text(Action::NewFile, &[b"Owner/a.jpg"], Some(b"Owner")),
        "This action takes no chosen things."
    );
    assert_eq!(
        text(Action::Delete, &[b"Owner/a.jpg"], Some(b"Owner")),
        "This action has no target folder."
    );
    assert_eq!(
        text(Action::Delete, &[b"Owner/a.jpg", b"Owner/a.jpg"], None),
        TWICE
    );
    let many: Vec<Ref> = (0..=MOST_THINGS as i64)
        .map(|n| Ref::from_parts("archive", Some(&format!("f{n}")), None, None, None).unwrap())
        .collect();
    let no = resolve_for(&w.ctx(&owner), Action::Delete, &many, None)
        .err()
        .unwrap()
        .downcast::<Refusal>()
        .unwrap();
    assert_eq!(no.text, "At most 10,000 things can be chosen at once.");
    // TidyDrive's own names are never reachable.
    let bin = Ref::from_parts(
        "archive",
        None,
        Some(&hex_of(b".tidydrive-safebin")),
        None,
        None,
    );
    assert!(bin.is_err());
}

/// The thing opened for writing is the very thing that was found and checked; one swapped in
/// between is refused and nothing is done.
#[test]
fn the_thing_opened_to_change_is_the_one_that_was_checked() {
    let w = world();
    let (engine, _clock) = engine(&w.config);
    let owner = w.seen(0, Access::Owner);
    let found = w
        .resolve(
            &owner,
            Action::Move,
            &[b"Owner/a.jpg", b"Kids/Asha/Album"],
            Some(b""),
        )
        .unwrap();
    let file = open_to_change(&engine, &found.things[0]).unwrap();
    assert_eq!(file.name, b"a.jpg");
    assert_eq!(
        file.stat.ino,
        std::fs::metadata(w.place.root().join("Owner/a.jpg"))
            .map(|m| std::os::unix::fs::MetadataExt::ino(&m) as i64)
            .unwrap()
    );
    let folder = open_to_change(&engine, &found.things[1]).unwrap();
    assert_eq!(folder.name, b"Album");
    assert!(folder.folder().unwrap().stat_self().is_ok());
    let top = open_to_change(&engine, found.to.as_ref().unwrap()).unwrap();
    assert!(top.name.is_empty());
    assert_eq!(
        top.folder().unwrap().names().unwrap(),
        vec![b"Kids".to_vec(), b"Owner".to_vec(), b"Shared".to_vec()]
    );

    // Swapped for another file of the same name: refused.
    let root = w.place.root();
    std::fs::rename(root.join("Owner/a.jpg"), root.join("Owner/2.jpg")).unwrap();
    std::fs::write(root.join("Owner/a.jpg"), b"o").unwrap();
    let no = open_to_change(&engine, &found.things[0])
        .err()
        .unwrap()
        .downcast::<Refusal>()
        .unwrap();
    assert_eq!(no.text, CHANGED);
    // A folder swapped for a file, and a name gone.
    std::fs::rename(
        root.join("Kids/Asha/Album"),
        root.join("Kids/Asha/Album copy"),
    )
    .unwrap();
    std::fs::write(root.join("Kids/Asha/Album"), b"not a folder").unwrap();
    assert!(open_to_change(&engine, &found.things[1]).is_err());
    std::fs::remove_file(root.join("Kids/Asha/Album")).unwrap();
    assert!(open_to_change(&engine, &found.things[1]).is_err());
}

/// Only the Archive is changed in this version: an item of the Safe Bin found to look at is
/// never opened to change.
#[test]
fn only_the_archive_is_opened_to_change() {
    let w = world();
    let (engine, _clock) = engine(&w.config);
    let planted = plant_binned(&w.place, &[b"Owner/a.jpg"], &[None], 30, T0);
    tidydrive::db::create(&w.config.db_path()).unwrap();
    engine.recover().unwrap();
    let owner = w.seen(0, Access::Owner);
    let r = Ref::from_parts("bin", None, None, Some(&planted.batch), Some(0)).unwrap();
    let open = tidydrive::places::resolve(&w.ctx(&owner), &r, Need::See).unwrap();
    let no = open_to_change(&engine, &open)
        .err()
        .unwrap()
        .downcast::<Refusal>()
        .unwrap();
    assert_eq!(no.text, NOT_THIS_VERSION);
}

/// `Need::Into`, case 1: family may make a folder or file in, and copy into, the top of their
/// own folder (which they may not rename, move or delete).
#[test]
fn family_may_write_into_the_top_of_their_own_folder() {
    let w = world();
    let asha = w.seen(w.asha, Access::Family);
    let top: &[u8] = b"Kids/Asha";
    for (action, things) in [
        (Action::NewFolder, &[][..]),
        (Action::NewFile, &[][..]),
        (Action::Copy, &[&b"Shared/1.jpg"[..]][..]),
        (Action::Move, &[&b"Kids/Asha/Album/a.jpg"[..]][..]),
    ] {
        assert!(
            w.resolve(&asha, action, things, Some(top)).is_ok(),
            "{action:?}"
        );
    }
}

/// `Need::Into`, case 2: never into a folder above their own, though they see it on the way.
#[test]
fn family_may_not_write_into_a_parent_of_their_own_folder() {
    let w = world();
    let asha = w.seen(w.asha, Access::Family);
    for parent in [&b"Kids"[..], b""] {
        for (action, things) in [
            (Action::NewFolder, &[][..]),
            (Action::Copy, &[&b"Kids/Asha/0.jpg"[..]][..]),
        ] {
            let no = w
                .resolve(&asha, action, things, Some(parent))
                .err()
                .unwrap();
            assert!(no.not_allowed, "{action:?} into {parent:?}: {no:?}");
        }
    }
}

/// `Need::Into`, case 3: never into a shared folder, which they may only look at.
#[test]
fn family_may_not_write_into_a_shared_folder_they_only_see() {
    let w = world();
    let asha = w.seen(w.asha, Access::Family);
    assert!(
        w.resolve(&asha, Action::Copy, &[b"Shared/1.jpg"], Some(b"Kids/Asha"))
            .is_ok(),
        "she sees it"
    );
    for (action, things) in [
        (Action::NewFolder, &[][..]),
        (Action::NewFile, &[][..]),
        (Action::Copy, &[&b"Kids/Asha/0.jpg"[..]][..]),
    ] {
        let no = w
            .resolve(&asha, action, things, Some(b"Shared"))
            .err()
            .unwrap();
        assert!(no.not_allowed, "{action:?}: {no:?}");
    }
}
