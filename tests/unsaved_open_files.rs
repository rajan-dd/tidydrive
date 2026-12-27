//! Of a folder that may not be saved, everything below it is written down, also when it holds more
//! folders than the program may have open. A file of its own: it lowers that limit for its whole
//! process. Made-up names only (file 13).

mod common;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use rustix::process::{Resource, Rlimit, setrlimit};
use safe_kit::*;
use tidydrive::places::Place::Archive;
use tidydrive::safe::disk::Folder;

const MAY_OPEN: u64 = 200;
const FOLDERS: usize = 300;

/// Folders that could not be opened, as too many were open, were passed by with all in them.
#[test]
fn all_below_a_folder_in_doubt_is_noted_with_more_folders_than_may_be_open() {
    let place = Place::new();
    for n in 0..FOLDERS {
        place.put(&format!("Keep/{n}/a.jpg"), &noise(n as u64, 100));
    }
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let root = Folder::open_path(&place.root()).unwrap();
    let st = root.stat(b"Keep").unwrap();
    let limit = Rlimit {
        current: Some(MAY_OPEN),
        maximum: Some(MAY_OPEN),
    };
    setrlimit(Resource::Nofile, limit).unwrap();
    tidydrive::safe::unsaved::note(&conn, &Archive, &root, b"Keep", &st).unwrap();
    let files: i64 = conn
        .query_row("SELECT count(*) FROM unsaved WHERE NOT folder", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(files, FOLDERS as i64);
}
