//! Put back (PB-01 to PB-12), proven against items a fixture plants in the Safe Bin exactly
//! as a move would, before Move is used at all. Every test ends with the tree check.

mod common;
#[path = "common/safe.rs"]
mod fix;

use common::*;
use fix::*;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use tidydrive::safe::back::Target;
use tidydrive::safe::manifest::NEVER;
use tidydrive::safe::{Refusal, Who};

fn setup() -> (Place, tidydrive::config::Config) {
    let place = Place::new();
    let config = place.config(&safety_extra(""));
    (place, config)
}

fn refusal(e: anyhow::Error) -> Refusal {
    e.downcast::<Refusal>().expect("a refusal, not a failure")
}

#[test]
fn pb01_put_back_is_a_rename_and_keeps_everything() {
    let (place, config) = setup();
    place.put("a/x.txt", b"hello there");
    let p = place.root().join("a/x.txt");
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o640)).unwrap();
    set_xattr(&p, "user.note", b"keep me");
    let before = tree(&place);
    let planted = plant_binned(&place, &[b"a/x.txt"], &[Some(b"b/x.txt")], 30, T0);
    assert!(!exists(&place, "a/x.txt"));
    tree_check(&place, &before, &[]);
    let (engine, _) = engine(&config);
    let out = engine
        .put_back(&Who::Owner, Target::Batch(&planted.batch))
        .unwrap();
    assert_eq!(out.back.len(), 1);
    assert_eq!(out.back[0].now_at, None);
    let after = tree(&place);
    assert_eq!(
        after[&b"a/x.txt".to_vec()],
        before[&b"a/x.txt".to_vec()],
        "content, time, mode, owner, xattrs and inode are kept"
    );
    assert_eq!(
        after[&b"a/x.txt".to_vec()].xattrs,
        vec![(b"user.note".to_vec(), b"keep me".to_vec())]
    );
    tree_check(&place, &before, &[]);
}

#[test]
fn pb02_a_batch_of_500_in_40_folders() {
    let (place, config) = setup();
    let mut paths = Vec::new();
    for i in 0..500 {
        let p = format!("f{:02}/sub/file{i}.bin", i % 40);
        place.put(&p, &noise(i, 100 + i as usize));
        paths.push(p);
    }
    let before = tree(&place);
    let refs: Vec<&[u8]> = paths.iter().map(|p| p.as_bytes()).collect();
    let keepers: Vec<Option<&[u8]>> = refs.iter().map(|_| Some(&b"k"[..])).collect();
    let planted = plant_binned(&place, &refs, &keepers, 30, T0);
    let (engine, _) = engine(&config);
    let out = engine
        .put_back(&Who::Owner, Target::Batch(&planted.batch))
        .unwrap();
    assert_eq!(out.files, 500);
    assert_eq!(out.batch_state, "put back");
    assert!(
        last_history(&config).contains("Put back 500 files"),
        "{}",
        last_history(&config)
    );
    tree_check(&place, &before, &[]);
}

#[test]
fn pb03_one_file_of_a_batch() {
    let (place, config) = setup();
    for i in 0..3 {
        place.put(&format!("d/{i}.txt"), &noise(i, 50));
    }
    let before = tree(&place);
    let planted = plant_binned(
        &place,
        &[b"d/0.txt", b"d/1.txt", b"d/2.txt"],
        &[Some(b"k"), Some(b"k"), Some(b"k")],
        30,
        T0,
    );
    let (engine, _) = engine(&config);
    let out = engine
        .put_back(&Who::Owner, Target::Item(&planted.batch, 1))
        .unwrap();
    assert_eq!(out.back.len(), 1);
    assert_eq!(out.batch_state, "partly put back");
    assert!(exists(&place, "d/1.txt") && !exists(&place, "d/0.txt") && !exists(&place, "d/2.txt"));
    tree_check(&place, &before, &[]);
}

#[test]
fn pb04_a_new_file_at_the_old_place_is_never_replaced() {
    let (place, config) = setup();
    place.put("a/photo.jpg", b"first");
    let before = tree(&place);
    let one = plant_binned(&place, &[b"a/photo.jpg"], &[Some(b"k")], 30, T0);
    place.put("a/photo.jpg", b"second");
    let mut before2 = before.clone();
    before2.insert(
        b"#second".to_vec(),
        tree(&place)[&b"a/photo.jpg".to_vec()].clone(),
    );
    let two = plant_binned(&place, &[b"a/photo.jpg"], &[Some(b"k")], 30, T0 + 1);
    place.put("a/photo.jpg", b"third, new");
    let third = tree(&place)[&b"a/photo.jpg".to_vec()].clone();
    let (engine, _) = engine(&config);
    let out = engine
        .put_back(&Who::Owner, Target::Batch(&one.batch))
        .unwrap();
    assert_eq!(
        out.back[0].now_at.as_deref(),
        Some("a/photo (restored).jpg")
    );
    assert!(out.text.contains("new name"), "{}", out.text);
    let out = engine
        .put_back(&Who::Owner, Target::Batch(&two.batch))
        .unwrap();
    assert_eq!(
        out.back[0].now_at.as_deref(),
        Some("a/photo (restored 2).jpg")
    );
    let after = tree(&place);
    assert_eq!(
        after[&b"a/photo.jpg".to_vec()],
        third,
        "the new file is untouched"
    );
    assert_eq!(
        std::fs::read(place.root().join("a/photo (restored).jpg")).unwrap(),
        b"first"
    );
    assert_eq!(
        std::fs::read(place.root().join("a/photo (restored 2).jpg")).unwrap(),
        b"second"
    );
    tree_check(&place, &before2, &[b"a/photo.jpg"]);
}

#[test]
fn pb05_folders_above_are_made_again_with_their_mode() {
    let (place, config) = setup();
    place.put("a/b/c/x.txt", b"deep");
    std::fs::set_permissions(
        place.root().join("a/b"),
        std::fs::Permissions::from_mode(0o750),
    )
    .unwrap();
    std::fs::set_permissions(
        place.root().join("a/b/c"),
        std::fs::Permissions::from_mode(0o705),
    )
    .unwrap();
    let before = tree(&place);
    let planted = plant_binned(&place, &[b"a/b/c/x.txt"], &[Some(b"k")], 30, T0);
    std::fs::remove_dir(place.root().join("a/b/c")).unwrap();
    std::fs::remove_dir(place.root().join("a/b")).unwrap();
    let (engine, _) = engine(&config);
    engine
        .put_back(&Who::Owner, Target::Batch(&planted.batch))
        .unwrap();
    assert_eq!(
        std::fs::metadata(place.root().join("a/b")).unwrap().mode() & 0o7777,
        0o750
    );
    assert_eq!(
        std::fs::metadata(place.root().join("a/b/c"))
            .unwrap()
            .mode()
            & 0o7777,
        0o705
    );
    tree_check(&place, &before, &[]);
}

#[test]
fn pb06_a_whole_folder_with_empty_folders() {
    let (place, config) = setup();
    place.put("Old/one.txt", b"1");
    place.put("Old/deep/two.txt", b"2");
    std::fs::create_dir_all(place.root().join("Old/empty/also empty")).unwrap();
    let before = tree(&place);
    let ino = std::fs::metadata(place.root().join("Old")).unwrap().ino();
    let planted = plant_binned(&place, &[b"Old"], &[Some(b"New")], 30, T0);
    assert!(!exists(&place, "Old"));
    let (engine, _) = engine(&config);
    let out = engine
        .put_back(&Who::Owner, Target::Batch(&planted.batch))
        .unwrap();
    assert_eq!(out.files, 2);
    assert!(exists(&place, "Old/empty/also empty"));
    assert_eq!(
        std::fs::metadata(place.root().join("Old")).unwrap().ino(),
        ino
    );
    assert_eq!(tree(&place), before);
    tree_check(&place, &before, &[]);
}

#[test]
fn pb07_put_back_from_the_manifests_alone() {
    let (place, config) = setup();
    let mut paths = Vec::new();
    for i in 0..60 {
        let p = format!("g{}/n{i}.dat", i % 7);
        place.put(&p, &noise(100 + i, 300));
        paths.push(p);
    }
    let before = tree(&place);
    let refs: Vec<&[u8]> = paths.iter().map(|p| p.as_bytes()).collect();
    let keepers: Vec<Option<&[u8]>> = refs.iter().map(|_| Some(&b"k"[..])).collect();
    let planted = plant_binned(&place, &refs, &keepers, 30, T0);
    // The index is lost.
    for f in std::fs::read_dir(&config.data_dir).unwrap() {
        let p = f.unwrap().path();
        if p.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("tidydrive.db")
        {
            std::fs::remove_file(p).unwrap();
        }
    }
    let (engine, _) = engine(&config);
    engine.recover().unwrap();
    let out = engine
        .put_back(&Who::Owner, Target::Batch(&planted.batch))
        .unwrap();
    assert_eq!(out.files, 60);
    tree_check(&place, &before, &[]);
}

#[test]
fn pb08_put_back_twice_is_a_plain_no_op() {
    let (place, config) = setup();
    place.put("x.txt", b"x");
    let before = tree(&place);
    let planted = plant_binned(&place, &[b"x.txt"], &[Some(b"k")], 30, T0);
    let (engine, _) = engine(&config);
    engine
        .put_back(&Who::Owner, Target::Batch(&planted.batch))
        .unwrap();
    let again = engine
        .put_back(&Who::Owner, Target::Item(&planted.batch, 0))
        .unwrap();
    assert!(again.back.is_empty());
    assert!(
        again.text.contains("put back on") && again.text.contains("already"),
        "{}",
        again.text
    );
    tree_check(&place, &before, &[]);
}

#[test]
fn pb09_removed_for_good_is_refused_with_its_date() {
    let (place, config) = setup();
    place.put("keep/x.txt", b"same");
    place.put("extra/x.txt", b"same");
    let before = tree(&place);
    let planted = plant_binned(&place, &[b"extra/x.txt"], &[Some(b"keep/x.txt")], 30, T0);
    let (engine, _) = engine(&config);
    let (words, _) = engine.delete_words(&planted.batch, 0).unwrap();
    assert_eq!(words, "delete for good");
    engine
        .delete_now(&Who::Owner, &planted.batch, 0, &words)
        .unwrap();
    let r = refusal(
        engine
            .put_back(&Who::Owner, Target::Item(&planted.batch, 0))
            .unwrap_err(),
    );
    assert!(
        r.text.contains("removed for good on") && r.text.contains("History"),
        "{}",
        r.text
    );
    // Only the deleted file is gone.
    let mut expected = before.clone();
    expected.remove(b"extra/x.txt".as_slice());
    tree_check(&place, &expected, &[]);
}

#[test]
fn pb10_changed_in_the_safe_bin_comes_back_marked() {
    let (place, config) = setup();
    place.put("x.txt", b"before");
    let planted = plant_binned(&place, &[b"x.txt"], &[Some(b"k")], 30, T0);
    let in_bin = place
        .root()
        .join(format!(".tidydrive-safebin/{}/items/0", planted.batch));
    std::fs::write(&in_bin, b"changed inside the bin").unwrap();
    let before = tree(&place);
    let (engine, _) = engine(&config);
    let out = engine
        .put_back(&Who::Owner, Target::Batch(&planted.batch))
        .unwrap();
    assert!(out.back[0].changed_in_bin);
    assert!(
        out.text.contains("changed while in the Safe Bin"),
        "{}",
        out.text
    );
    assert_eq!(
        std::fs::read(place.root().join("x.txt")).unwrap(),
        b"changed inside the bin"
    );
    tree_check(&place, &before, &[b"x.txt"]);
}

#[test]
fn pb11_family_only_in_their_own_folders() {
    let (place, config) = setup();
    place.put("Kids/Asha/a.txt", b"a");
    place.put("Work/b.txt", b"b");
    let before = tree(&place);
    let planted = plant_binned(
        &place,
        &[b"Kids/Asha/a.txt", b"Work/b.txt"],
        &[Some(b"k"), Some(b"k")],
        30,
        T0,
    );
    let (engine, _) = engine(&config);
    let asha = family(&["Kids/Asha"]);
    let out = engine
        .put_back(&asha, Target::Item(&planted.batch, 0))
        .unwrap();
    assert_eq!(out.back.len(), 1);
    let r = refusal(
        engine
            .put_back(&asha, Target::Item(&planted.batch, 1))
            .unwrap_err(),
    );
    assert!(r.not_allowed && r.text.contains("Ask Sam"), "{}", r.text);
    assert!(!exists(&place, "Work/b.txt"));
    engine
        .put_back(&Who::Owner, Target::Item(&planted.batch, 1))
        .unwrap();
    tree_check(&place, &before, &[]);
}

#[test]
fn pb12_index_and_manifest_disagree() {
    let (place, config) = setup();
    place.put("real/place.txt", b"r");
    let before = tree(&place);
    let planted = plant_binned(&place, &[b"real/place.txt"], &[Some(b"k")], 30, T0);
    let (engine, _) = engine(&config);
    engine.recover().unwrap();
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    conn.execute(
        "UPDATE bin_items SET path=?1",
        [b"wrong/place.txt".to_vec()],
    )
    .unwrap();
    drop(conn);
    // A family member cannot put back what is held.
    let asha = family(&["real"]);
    let out = engine
        .put_back(&asha, Target::Batch(&planted.batch))
        .unwrap();
    assert!(out.back.is_empty());
    assert!(out.not_back[0].contains("held"), "{:?}", out.not_back);
    assert!(
        history_texts(&config)
            .iter()
            .any(|t| t.contains("disagreed") && t.contains("manifest was followed"))
    );
    // The owner can; it goes where the manifest says.
    let out = engine
        .put_back(&Who::Owner, Target::Batch(&planted.batch))
        .unwrap();
    assert_eq!(out.back[0].path, "real/place.txt");
    assert!(exists(&place, "real/place.txt") && !exists(&place, "wrong/place.txt"));
    tree_check(&place, &before, &[]);
}

#[test]
fn never_kept_items_are_planted_too() {
    let (place, config) = setup();
    place.put("only.txt", b"one");
    let before = tree(&place);
    let planted = plant_binned(&place, &[b"only.txt"], &[None], NEVER, T0);
    let (engine, _) = engine(&config);
    let line = engine.safety_line().unwrap();
    assert_eq!(
        (line.items, line.only_copies, line.on_disk_items),
        (1, 1, 1)
    );
    engine
        .put_back(&Who::Owner, Target::Batch(&planted.batch))
        .unwrap();
    tree_check(&place, &before, &[]);
}
