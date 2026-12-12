//! `index_matches_disk` (06, helpers to add): after an action edited the index in place, a full
//! scan must leave it with the same rows: the same paths, sizes and hashes, the same ids for
//! things that were only moved or renamed, nothing marked gone, and no file hashed again.
#![allow(dead_code)]

use crate::common::Place;
use rusqlite::Connection;
use std::collections::BTreeMap;
use tidydrive::config::Config;

/// One row of the index of the last finished scan, by path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: i64,
    pub folder: bool,
    /// A file's size; a folder's total of the files below it.
    pub size: i64,
    /// A folder's count of the files below it; 1 for a file.
    pub files: i64,
    pub full_hash: Option<Vec<u8>>,
    pub hashed_at: Option<i64>,
    pub status: String,
}

/// Every folder and file of the index as the pages read it (the last finished scan, nothing
/// gone), by path below the top.
pub fn index_rows(conn: &Connection) -> BTreeMap<Vec<u8>, Row> {
    let done: i64 = conn
        .query_row(
            "SELECT coalesce(max(generation),0) FROM runs WHERE state='done'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let mut paths = tidydrive::db::Paths::default();
    let mut out = BTreeMap::new();
    let dirs: Vec<(i64, i64, i64)> = conn
        .prepare("SELECT id,total_size,file_count FROM dirs WHERE generation>=?1")
        .unwrap()
        .query_map([done], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for (id, size, files) in dirs {
        let path = paths.names(conn, id).unwrap().join(&b'/');
        out.insert(
            path,
            Row {
                id,
                folder: true,
                size,
                files,
                full_hash: None,
                hashed_at: None,
                status: String::new(),
            },
        );
    }
    type FileRow = (i64, i64, Vec<u8>, i64, Option<Vec<u8>>, Option<i64>, String);
    let files: Vec<FileRow> = conn
        .prepare(
            "SELECT id,dir_id,name,size,full_hash,hashed_at,status FROM files
              WHERE generation>=?1 AND status<>'gone'",
        )
        .unwrap()
        .query_map([done], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for (id, dir, name, size, full_hash, hashed_at, status) in files {
        let mut names = paths.names(conn, dir).unwrap();
        names.push(name);
        out.insert(
            names.join(&b'/'),
            Row {
                id,
                folder: false,
                size,
                files: 1,
                full_hash,
                hashed_at,
                status,
            },
        );
    }
    out
}

/// Runs a full scan and checks it found the index exactly as the edits left it. Returns the
/// index after the scan.
pub fn index_matches_disk(place: &Place, config: &Config) -> BTreeMap<Vec<u8>, Row> {
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let before = index_rows(&conn);
    drop(conn);
    let conn = place.scan(config);
    let after = index_rows(&conn);
    let show = |p: &Vec<u8>| String::from_utf8_lossy(p).into_owned();
    assert_eq!(
        before.keys().map(show).collect::<Vec<_>>(),
        after.keys().map(show).collect::<Vec<_>>(),
        "the scan found other paths than the index had"
    );
    for (path, was) in &before {
        let now = &after[path];
        let p = show(path);
        assert_eq!(was.id, now.id, "{p}: another row");
        assert_eq!(was.folder, now.folder, "{p}");
        assert_eq!((was.size, was.files), (now.size, now.files), "{p}: totals");
        if was.full_hash.is_some() {
            assert_eq!(was.full_hash, now.full_hash, "{p}: hash");
            assert_eq!(was.hashed_at, now.hashed_at, "{p}: hashed again");
        }
        if !now.folder {
            assert!(
                now.status == "ok" || now.status == "fresh",
                "{p}: {}",
                now.status
            );
        }
    }
    after
}
