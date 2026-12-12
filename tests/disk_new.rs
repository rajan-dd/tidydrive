//! The new write primitives of disk.rs (04 D, ruling M6): each makes only something new, never
//! replaces anything, follows no link, gives no set-id or sticky bit, and refuses TidyDrive's
//! own names. Nothing here removes anything but our own part-file.

use rustix::io::Errno;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use tidydrive::safe::disk::{
    Folder, make_empty_file, make_new_folder, new_file, open_mount, remove_own_part,
};

fn mode(p: &Path) -> u32 {
    std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777
}

#[test]
fn a_new_folder_is_made_once_and_never_over_anything() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = Folder::open_path(tmp.path()).unwrap();
    make_new_folder(&dir, b"Album", 0o7755).unwrap();
    assert!(tmp.path().join("Album").is_dir());
    assert_eq!(
        mode(&tmp.path().join("Album")) & 0o7000,
        0,
        "no set-id or sticky bit"
    );
    // Taken by a folder, by a file, by a link: EXIST, and nothing changes.
    std::fs::write(tmp.path().join("notes.txt"), b"notes").unwrap();
    std::os::unix::fs::symlink("Other", tmp.path().join("Keep")).unwrap();
    for name in [&b"Album"[..], b"notes.txt", b"Keep"] {
        assert_eq!(
            make_new_folder(&dir, name, 0o755),
            Err(Errno::EXIST),
            "{name:?}"
        );
    }
    assert_eq!(
        std::fs::read(tmp.path().join("notes.txt")).unwrap(),
        b"notes"
    );
    assert!(
        !tmp.path().join("Other").exists(),
        "the link was not followed"
    );
    // TidyDrive's own names and names that leave the folder.
    for name in [
        &b".tidydrive-safebin"[..],
        b".zfs",
        b".tidydrive-part-x",
        b"..",
        b"Old/Spare",
        b"",
    ] {
        assert!(make_new_folder(&dir, name, 0o755).is_err(), "{name:?}");
    }
    assert!(!tmp.path().join(".tidydrive-safebin").exists());
}

#[test]
fn a_new_empty_file_is_made_once_and_never_over_anything() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = Folder::open_path(tmp.path()).unwrap();
    make_empty_file(&dir, b".nomedia", 0o6755).unwrap();
    let made = tmp.path().join(".nomedia");
    assert_eq!(std::fs::read(&made).unwrap(), b"");
    assert_eq!(mode(&made), 0o755, "the mode asked, without set-id bits");
    std::fs::write(tmp.path().join("notes.txt"), b"notes").unwrap();
    std::fs::create_dir(tmp.path().join("Album")).unwrap();
    // A dangling link: the file it points at is never made.
    std::os::unix::fs::symlink("a.jpg", tmp.path().join("0.jpg")).unwrap();
    for name in [&b"notes.txt"[..], b".nomedia", b"Album", b"0.jpg"] {
        assert_eq!(
            make_empty_file(&dir, name, 0o644),
            Err(Errno::EXIST),
            "{name:?}"
        );
    }
    assert_eq!(
        std::fs::read(tmp.path().join("notes.txt")).unwrap(),
        b"notes"
    );
    assert!(!tmp.path().join("a.jpg").exists());
    for name in [
        &b".tidydrive-part-1"[..],
        b".tidydrive-safebin",
        b".zfs",
        b"..",
        b"Old/Spare",
    ] {
        assert!(make_empty_file(&dir, name, 0o644).is_err(), "{name:?}");
    }
}

#[test]
fn a_new_file_from_a_stream_is_a_part_file_until_it_is_named() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = Folder::open_path(tmp.path()).unwrap();
    // Only a part-file name, never a person's name.
    assert!(matches!(new_file(&dir, b"a.jpg"), Err(Errno::INVAL)));
    let name = b".tidydrive-part-upload-1-0";
    let mut file = new_file(&dir, name).unwrap();
    let path = tmp.path().join(std::str::from_utf8(name).unwrap());
    let made = file.made();
    assert_eq!(made.ino as u64, std::fs::metadata(&path).unwrap().ino());
    assert_eq!(mode(&path), 0o600, "0600 while it is filled");
    // Made once: a second at the same name is refused.
    assert!(matches!(new_file(&dir, name), Err(Errno::EXIST)));
    file.write(b"first part, ").unwrap();
    file.write(b"second part").unwrap();
    let hash = file
        .finish(0o4644, Some(1_600_000_000_123_456_789))
        .unwrap();
    assert_eq!(hash, blake3::hash(b"first part, second part").as_bytes());
    assert_eq!(std::fs::read(&path).unwrap(), b"first part, second part");
    assert_eq!(mode(&path), 0o644, "no set-id bit");
    let meta = std::fs::metadata(&path).unwrap();
    assert_eq!(
        (meta.mtime(), meta.mtime_nsec()),
        (1_600_000_000, 123_456_789)
    );
    // Our own part-file, and only it, can be taken away.
    assert_eq!(remove_own_part(&dir, name, made.dev, made.ino), Ok(true));
    assert!(!path.exists());
}

#[test]
fn a_mount_folder_is_opened_without_following_a_link() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("Cam")).unwrap();
    std::os::unix::fs::symlink("Cam", tmp.path().join("Test Drive")).unwrap();
    std::fs::write(tmp.path().join("notes.txt"), b"notes").unwrap();
    let parent = Folder::open_path(tmp.path()).unwrap();
    assert!(open_mount(&parent, b"Cam").is_ok());
    assert!(open_mount(&parent, b"Test Drive").is_err());
    assert!(open_mount(&parent, b"notes.txt").is_err());
    assert!(open_mount(&parent, b"..").is_err());
}
