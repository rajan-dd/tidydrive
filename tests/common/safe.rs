//! For the Safe Bin tests: an independent picture of the tree, the tree check, and a fixture
//! that plants items in the Safe Bin exactly as a move would, so Put back can be proven before
//! Move exists.
#![allow(dead_code)]

use crate::common::Place;
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::sync::Arc;
use tidydrive::config::Config;
use tidydrive::safe::clock::FakeClock;
use tidydrive::safe::manifest::{self, Item, Line, Parent};
use tidydrive::safe::{Engine, Who};

/// One file, link or folder as the disk has it, read by handles so any path length works.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub kind: String,
    pub size: i64,
    pub mtime: (i64, i64),
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub ino: u64,
    pub content: Option<String>,
    pub link: Option<Vec<u8>>,
    pub xattrs: Vec<(Vec<u8>, Vec<u8>)>,
}

/// Path -> entry for everything below a folder.
pub type Picture = BTreeMap<Vec<u8>, Entry>;

/// Everything below the root, leaving out the Safe Bin.
pub fn tree(place: &Place) -> Picture {
    let fd = rustix::fs::openat(CWD, place.root(), OFlags::DIRECTORY, Mode::empty()).unwrap();
    let mut out = BTreeMap::new();
    walk(&fd, b"", &mut out, true);
    out
}

/// Everything in the Safe Bin's item folders, by inode.
pub fn bin_picture(place: &Place) -> BTreeMap<u64, Entry> {
    let mut out = BTreeMap::new();
    let bin = place.root().join(".tidydrive-safebin");
    let Ok(batches) = std::fs::read_dir(&bin) else {
        return out;
    };
    for b in batches {
        let items = b.unwrap().path().join("items");
        let Ok(fd) = rustix::fs::openat(CWD, &items, OFlags::DIRECTORY, Mode::empty()) else {
            continue;
        };
        let mut found = BTreeMap::new();
        walk(&fd, b"", &mut found, false);
        for (_, e) in found {
            out.insert(e.ino, e);
        }
    }
    out
}

fn xattrs(fd: &OwnedFd, name: &std::ffi::CStr) -> Vec<(Vec<u8>, Vec<u8>)> {
    let _ = (fd, name);
    Vec::new()
}

fn walk(fd: &OwnedFd, at: &[u8], out: &mut Picture, skip_bin: bool) {
    for entry in Dir::read_from(fd.as_fd()).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        if skip_bin && at.is_empty() && name.to_bytes() == b".tidydrive-safebin" {
            continue;
        }
        let mut path = at.to_vec();
        if !path.is_empty() {
            path.push(b'/');
        }
        path.extend(name.to_bytes());
        let st = rustix::fs::statat(fd, name, AtFlags::SYMLINK_NOFOLLOW).unwrap();
        let kind = FileType::from_raw_mode(st.st_mode);
        let mut e = Entry {
            kind: format!("{kind:?}"),
            size: st.st_size,
            mtime: (st.st_mtime, st.st_mtime_nsec as i64),
            mode: st.st_mode & 0o7777,
            uid: st.st_uid,
            gid: st.st_gid,
            ino: st.st_ino,
            content: None,
            link: None,
            xattrs: Vec::new(),
        };
        match kind {
            FileType::Directory => {
                let sub = rustix::fs::openat(
                    fd,
                    name,
                    OFlags::DIRECTORY | OFlags::NOFOLLOW,
                    Mode::empty(),
                )
                .unwrap();
                walk(&sub, &path, out, false);
                e.size = 0;
            }
            FileType::RegularFile => {
                let file =
                    rustix::fs::openat(fd, name, OFlags::RDONLY | OFlags::NOFOLLOW, Mode::empty())
                        .unwrap();
                e.xattrs = list_xattrs(&file);
                let mut content = Vec::new();
                std::fs::File::from(file).read_to_end(&mut content).unwrap();
                e.content = Some(blake3::hash(&content).to_hex().to_string());
            }
            FileType::Symlink => {
                e.link = Some(
                    rustix::fs::readlinkat(fd, name, Vec::new())
                        .unwrap()
                        .into_bytes(),
                );
            }
            _ => {}
        }
        let _ = xattrs;
        out.insert(path, e);
    }
}

fn list_xattrs(fd: &OwnedFd) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut names = vec![0u8; 4096];
    let Ok(n) = rustix::fs::flistxattr(fd, &mut names) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for name in names[..n].split(|b| *b == 0).filter(|n| !n.is_empty()) {
        let c = std::ffi::CString::new(name).unwrap();
        let mut value = vec![0u8; 4096];
        if let Ok(len) = rustix::fs::fgetxattr(fd, &*c, &mut value) {
            out.push((name.to_vec(), value[..len].to_vec()));
        }
    }
    out.sort();
    out
}

/// The tree check: every file and link that was there before is in exactly one place, at its
/// old path or in the Safe Bin, with the same bytes, size, modified time, mode, owner and inode.
/// Nothing is in both places, nothing is missing. Things that are new must be named in `new`.
pub fn tree_check(place: &Place, before: &Picture, new: &[&[u8]]) {
    let live = tree(place);
    let bin = bin_picture(place);
    let mut seen_inodes: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    let mut by_inode_live: BTreeMap<u64, (&Vec<u8>, &Entry)> = BTreeMap::new();
    for (p, e) in &live {
        if e.kind != "Directory" {
            by_inode_live.insert(e.ino, (p, e));
        }
    }
    for (path, want) in before.iter().filter(|(_, e)| e.kind != "Directory") {
        let mut places = Vec::new();
        if let Some((p, got)) = by_inode_live.get(&want.ino) {
            assert_eq!(
                &want_without_inode_time(want),
                &want_without_inode_time(got),
                "{} changed (now at {})",
                show(path),
                show(p)
            );
            places.push(format!("live:{}", show(p)));
        }
        if let Some(got) = bin.get(&want.ino) {
            assert_eq!(
                &want_without_inode_time(want),
                &want_without_inode_time(got),
                "{} changed in the Safe Bin",
                show(path)
            );
            places.push("bin".to_string());
        }
        assert_eq!(
            places.len(),
            1,
            "{} is in {} places: {places:?}",
            show(path),
            places.len()
        );
        seen_inodes.insert(want.ino, places);
    }
    let before_inodes: BTreeSet<u64> = before.values().map(|e| e.ino).collect();
    for (p, e) in &live {
        if e.kind == "Directory" {
            continue;
        }
        if !before_inodes.contains(&e.ino) {
            assert!(
                new.contains(&p.as_slice()),
                "{} is new and was not expected",
                show(p)
            );
        }
    }
    for ino in bin.keys() {
        if bin[ino].kind == "Directory" {
            continue;
        }
        assert!(
            before_inodes.contains(ino),
            "the Safe Bin has something that was not there before"
        );
    }
}

fn want_without_inode_time(e: &Entry) -> Entry {
    // The inode is how the entry was found; everything else must match.
    e.clone()
}

pub fn show(p: &[u8]) -> String {
    String::from_utf8_lossy(p).escape_default().to_string()
}

pub const T0: i64 = 1_780_000_000;

pub fn safety_extra(more: &str) -> String {
    format!("[safety]\nsnapshots='off'\nowner_name='Sam'\n{more}")
}

pub fn engine(config: &Config) -> (Engine, Arc<FakeClock>) {
    let clock = FakeClock::at(T0);
    (Engine::new(config, clock.clone()), clock)
}

pub fn family(folders: &[&str]) -> Who {
    Who::Family {
        id: 7,
        name: "Asha".into(),
        folders: folders.iter().map(|f| f.as_bytes().to_vec()).collect(),
    }
}

/// `family`, known to the index too, as a person who logged in is: the actions ask it what they
/// may do now.
pub fn known_family(conn: &rusqlite::Connection, folders: &[&str]) -> Who {
    let who = family(folders);
    conn.execute(
        "INSERT OR REPLACE INTO people(id,name,password,folders,created) VALUES(7,'Asha','',?1,0)",
        [serde_json::to_string(folders).unwrap()],
    )
    .unwrap();
    who
}

/// What the fixture planted in the Safe Bin.
pub struct Planted {
    pub batch: String,
    pub items: Vec<Vec<u8>>,
}

/// Moves `paths` into a new batch of the Safe Bin and writes its manifest, exactly as a move
/// does: the batch line and the item lines first, then for each item "moving", the rename,
/// and "moved". `keepers[i]`, when given, is the copy said to stay.
pub fn plant_binned(
    place: &Place,
    paths: &[&[u8]],
    keepers: &[Option<&[u8]>],
    retention_days: i64,
    now: i64,
) -> Planted {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let root = place.root();
    let bin = root.join(".tidydrive-safebin");
    std::fs::create_dir_all(&bin).unwrap();
    let batch = manifest::batch_name(now);
    let dir = bin.join(&batch);
    std::fs::create_dir_all(dir.join("items")).unwrap();
    let mut lines = vec![Line::Batch {
        batch: batch.clone(),
        version: manifest::VERSION,
        created: now,
        by: "owner".into(),
        plan: "fixture".into(),
        root_dev: std::fs::metadata(&root).unwrap().dev() as i64,
        renames_at: None,
        fs_kind: None,
        place: None,
    }];
    let mut moves = Vec::new();
    for (n, path) in paths.iter().enumerate() {
        let full = root.join(std::ffi::OsStr::from_bytes(path));
        let meta = std::fs::symlink_metadata(&full).unwrap();
        let mut parents = Vec::new();
        let mut at = root.clone();
        let names: Vec<&[u8]> = path.split(|b| *b == b'/').collect();
        for name in &names[..names.len() - 1] {
            at = at.join(std::ffi::OsStr::from_bytes(name));
            let m = std::fs::metadata(&at).unwrap();
            parents.push(Parent {
                mode: m.mode() & 0o7777,
                uid: m.uid(),
                gid: m.gid(),
            });
        }
        let (hash, files, bytes) = content_of(&full);
        let item = Item {
            n: n as u32,
            kind: if meta.is_dir() { "folder" } else { "file" }.into(),
            path: hex::encode(path),
            parents,
            size: meta.len() as i64,
            mtime_ns: meta.mtime() * 1_000_000_000 + meta.mtime_nsec(),
            mode: meta.mode() & 0o7777,
            uid: meta.uid(),
            gid: meta.gid(),
            dev: meta.dev() as i64,
            ino: meta.ino() as i64,
            hash,
            files,
            bytes,
            group: 1,
            keeper: keepers.get(n).copied().flatten().map(hex::encode),
            keeper_ino: None,
            only_copy: keepers.get(n).copied().flatten().is_none(),
            retention_days,
            twins_at: None,
        };
        lines.push(Line::Item(item));
        moves.push((n as u32, full, meta.ino() as i64));
    }
    let write = |lines: &[Line]| {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("manifest.jsonl"))
            .unwrap();
        for l in lines {
            f.write_all(&manifest::encode(l)).unwrap();
            f.write_all(b"\n").unwrap();
        }
        f.sync_all().unwrap();
    };
    write(&lines);
    for (n, full, ino) in moves {
        write(&[Line::Moving { n, at: now }]);
        std::fs::rename(&full, dir.join("items").join(n.to_string())).unwrap();
        let days = if retention_days == manifest::NEVER {
            None
        } else {
            Some(now + retention_days * 86_400)
        };
        write(&[Line::Moved {
            n,
            at: now,
            ino,
            purge_after: days,
            ctime: None,
        }]);
    }
    write(&[Line::Closed { at: now }]);
    Planted {
        batch,
        items: paths.iter().map(|p| p.to_vec()).collect(),
    }
}

/// The hash the engine records: BLAKE3 for a file, its own folder digest for a folder.
pub fn content_of(path: &std::path::Path) -> (String, i64, i64) {
    use tidydrive::safe::disk::Folder;
    use tidydrive::safe::verify::{self, Look};
    let parent = Folder::open_path(path.parent().unwrap()).unwrap();
    let name = path.file_name().unwrap();
    use std::os::unix::ffi::OsStrExt;
    let st = parent.stat(name.as_bytes()).unwrap();
    let look = Look {
        now: 0,
        not_recent: false,
        not_in_use: false,
        shield: None,
        dev: None,
    };
    let c = verify::content(&parent, name.as_bytes(), &st, &look).unwrap();
    (hex::encode(&c.hash), c.files, c.bytes)
}

/// The last History line's text.
pub fn last_history(config: &Config) -> String {
    let h = tidydrive::safe::history::History::new(&config.data_dir);
    let (lines, check) = h.read_all().unwrap();
    assert!(check.problems.is_empty(), "{:?}", check.problems);
    lines.last().map(|l| l.text.clone()).unwrap_or_default()
}

pub fn history_texts(config: &Config) -> Vec<String> {
    let h = tidydrive::safe::history::History::new(&config.data_dir);
    h.read_all()
        .unwrap()
        .0
        .into_iter()
        .map(|l| l.text)
        .collect()
}

pub fn set_xattr(path: &std::path::Path, name: &str, value: &[u8]) {
    rustix::fs::setxattr(path, name, value, rustix::fs::XattrFlags::empty()).unwrap();
}

pub fn exists(place: &Place, path: &str) -> bool {
    std::fs::symlink_metadata(place.root().join(path)).is_ok()
}

pub fn fd_root(place: &Place) -> OwnedFd {
    rustix::fs::openat(CWD, place.root(), OFlags::DIRECTORY, Mode::empty()).unwrap()
}
