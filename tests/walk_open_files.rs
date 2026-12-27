//! A walk keeps open only the folders on the way down, never the ones that wait their turn, so
//! a folder with more folders in it than the program may have open files is walked like any other.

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
use rustix::process::{Pid, Resource, Rlimit, getrlimit, prlimit, setrlimit};
use safe_kit::*;
use serde_json::json;
use tidydrive::safe::Who;
use tidydrive::safe::plan::Ask;

/// The files the server may have open in these tests, and the folders side by side.
const MAY_OPEN: u64 = 200;
const FOLDERS: usize = 300;

/// Lowers the limit of a server.
fn may_open(server: &Server, files: u64) {
    let limit = Rlimit {
        current: Some(files),
        maximum: Some(files),
    };
    prlimit(
        Some(Pid::from_child(&server.child)),
        Resource::Nofile,
        limit,
    )
    .unwrap();
}

/// One test of this program at a time: the limit is of the whole program, and a test that takes
/// its very deep folder away again holds hundreds of folders open itself. Made before the
/// `Place`, so that it is let go after that is gone.
struct Alone {
    _turn: std::sync::MutexGuard<'static, ()>,
    was: Rlimit,
}

fn alone() -> Alone {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    Alone {
        _turn: TURN.lock().unwrap_or_else(|e| e.into_inner()),
        was: getrlimit(Resource::Nofile),
    }
}

impl Alone {
    /// Lowers the limit of this program until the test is over.
    fn may_open(&self, files: u64) {
        let limit = Rlimit {
            current: Some(files),
            ..self.was
        };
        setrlimit(Resource::Nofile, limit).unwrap();
    }
}

impl Drop for Alone {
    fn drop(&mut self) {
        setrlimit(Resource::Nofile, self.was).unwrap();
    }
}

/// Finding R3-5 of the shares review: the count of what is chosen opened every folder it found
/// and kept them all, so about 1,100 folders in one folder were refused as "cannot be read".
#[test]
fn a_choice_with_more_folders_than_may_be_open_is_counted() {
    let _alone = alone();
    let place = Place::new();
    place.put("Photos/x.jpg", &noise(1, 1000));
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    for n in 0..FOLDERS {
        put_on(&drive, &format!("Cam/{n}/Album/{n}.jpg"), &noise(2, 10));
    }
    // And far deeper than may be open, one folder in the other: that always worked.
    let deep = vec!["d"; MAY_OPEN as usize + 100].join("/");
    put_on(&drive, &format!("Cam/Old/{deep}/a.jpg"), &noise(3, 10));
    let socket = place.dir.path().join("drives.sock");
    let _helper = fake_drives(&socket, vec![test_part(&drive, "mounted-ro", "exfat")]);
    let (server, _config) = serve_env(
        &place,
        "data",
        "",
        &format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            socket.display(),
            drives.display()
        ),
        &[("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())],
    );
    let owner = server.login();
    server.scan(&owner);
    may_open(&server, MAY_OPEN);
    let ask = json!({"part": "7e57d71e_fde44e5888ba", "pick": {"include": [hex_of(b"Cam")]}});
    let plan = server.post("/api/drives/plan", &owner, &ask.to_string());
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let files = FOLDERS as i64 + 1;
    assert_eq!(
        plan.json()["chosen"],
        json!({"files": files, "bytes": files * 10})
    );
}

/// The bytes a folder of the Safe Bin frees when its time is over (file 15 F7) are read by the
/// same walk. When it could not be done, the whole size was said to be freed.
#[test]
fn what_a_folder_with_more_folders_than_may_be_open_frees_is_counted() {
    let alone = alone();
    const DAY: i64 = 86_400;
    let place = Place::new();
    let config = place.config(&safety_extra(""));
    for n in 0..FOLDERS {
        place.put(&format!("Keep/{n}/a.jpg"), &noise(n as u64, 100));
        place.put(&format!("Old/{n}/a.jpg"), &noise(n as u64, 100));
    }
    // One file keeps a name outside: it frees nothing.
    place.link("Old/0/a.jpg", "Spare/a.jpg");
    for dir in ["Old/0", "Spare"] {
        std::fs::File::open(place.root().join(dir))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000))
            .unwrap();
    }
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    let old = conn
        .query_row(
            "SELECT m.group_id,m.item_id FROM group_members m JOIN groups g ON g.id=m.group_id
               JOIN dirs d ON d.id=m.item_id WHERE g.kind='folder' AND d.name=?1",
            [&b"Old"[..]],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let ask = Ask::Members { members: vec![old] };
    let plan = engine
        .plan(&conn, &Who::Owner, &ask, 30)
        .unwrap_or_else(|e| panic!("{e:#}"));
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 1, "{:?}", out.skipped);
    clock.set(T0 + 31 * DAY);
    engine.purge_due().unwrap();
    clock.set(T0 + 32 * DAY);
    alone.may_open(MAY_OPEN);
    let purged = engine.purge_due().unwrap();
    let freed = (FOLDERS as i64 - 1) * 100;
    assert_eq!((purged.purged, purged.bytes), (1, freed), "{purged:?}");
    assert!(place.root().join("Spare/a.jpg").exists());
}

/// What a merge left goes for good after the empty twins of its files are looked at one by one:
/// the folders that wait their turn are not kept open, else such a folder was held for ever.
#[test]
fn a_merge_leftover_with_more_folders_than_may_be_open_goes_on_its_day() {
    let alone = alone();
    const DAY: i64 = 86_400;
    let place = Place::new();
    let config = place.config(&safety_extra(""));
    place.put("Keep/a.jpg", b"keep me");
    place.put("Spare/x.txt", b"keep me");
    for n in 0..FOLDERS {
        place.put(&format!("Keep/Sub/{n}/.nomedia"), b"");
        place.put(&format!("Other/Sub/{n}/.nomedia"), b"");
    }
    let conn = place.scan(&config);
    let (engine, clock) = engine(&config);
    let planted = plant_binned(&place, &[b"Spare/x.txt"], &[Some(b"Keep/a.jpg")], 30, T0);
    let left = [tidydrive::safe::run::Leftover {
        path: b"Other/Sub".to_vec(),
        folder: true,
        twin: None,
        keep: Some(b"Keep/Sub".to_vec()),
    }];
    let out = engine
        .bin_leftovers(&conn, &Who::Owner, &planted.batch, 30, &left)
        .unwrap();
    assert_eq!(out.moved, 1, "{:?}", out.stayed);
    alone.may_open(MAY_OPEN);
    let mut purged = 0;
    for day in [30, 31, 32] {
        clock.set(T0 + day * DAY);
        let out = engine.purge_due().unwrap();
        assert_eq!(out.held, 0, "{:?}", history_texts(&config));
        purged += out.purged;
    }
    assert_eq!(purged, 2);
}
