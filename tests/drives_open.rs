//! Design review F3: one drive-top opening for the places, Scan and Copy to Archive. A drive's
//! folder must be one name inside the place for drives, not a link, and a mount of its own;
//! Scan and Copy to Archive now keep the same rules as the places.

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
use safe_kit::*;

#[test]
fn scan_and_copy_refuse_a_drive_folder_deeper_than_one_name() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 1000));
    let drives = place.dir.path().join("drives");
    let deep = drives.join("Test Drive (7E57D71E)").join("Cam");
    put_on(&deep, "b.jpg", &noise(2, 1000));
    let socket = place.dir.path().join("drives.sock");
    let _helper = fake_drives(&socket, vec![test_part(&deep, "mounted-ro", "exfat")]);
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
        &[("TIDYDRIVE_FAKE_MOUNT", deep.display().to_string())],
    );
    let owner = server.login();
    server.scan(&owner);
    assert_eq!(
        server
            .post(
                "/api/drives/scan",
                &owner,
                r#"{"part":"7e57d71e_fde44e5888ba"}"#
            )
            .code,
        200
    );
    let scan = wait_scan(&server, &owner);
    assert_eq!(scan["state"], "failed", "{scan}");
    assert!(
        scan["message"]
            .as_str()
            .unwrap()
            .contains(tidydrive::drives::NOT_IN_PLACE),
        "{scan}"
    );
    // The places say the same.
    let got = server.get(
        "/api/place/list?place=drive:7e57d71e_fde44e5888ba&rel=",
        &owner,
    );
    assert_eq!(got.code, 409);
    assert_eq!(got.json()["error"], tidydrive::drives::NOT_IN_PLACE);
}

/// Safety review R2-2: what is known about a drive gone for a month is let go only by the
/// Drives page, never by a look at a place, and never a copy whose part-file is still written
/// down (the clean-up at start finds the part-file by that row).
#[test]
fn old_drive_records_go_only_from_the_drives_page_and_never_a_noted_part_file() {
    let place = Place::new();
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    put_on(&drive, "b.jpg", &noise(2, 1000));
    let socket = place.dir.path().join("drives.sock");
    let _helper = fake_drives(&socket, vec![test_part(&drive, "mounted-ro", "exfat")]);
    let (server, config) = serve_env(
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
    // The first answer comes after the start's own clean-up of part-files: rows written before it
    // could be taken for ones of the last run.
    let owner = server.login();
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let old = tidydrive::db::now() - 40 * 86_400;
    for (id, part) in [(901, None), (902, Some(b".tidydrive-part-d902-1".to_vec()))] {
        conn.execute(
            "INSERT INTO drive_copies(id,scan,drive,part,label,path,who,state,target,created,finished,files,bytes,part_name)
             VALUES(?1,0,'0ldd15c','sdc1','Cam','/x','Sam','failed',X'4472697665732f43616d',?2,?2,0,0,?3)",
            rusqlite::params![id, old, part],
        )
        .unwrap();
    }
    let left = || -> Vec<i64> {
        conn.prepare("SELECT id FROM drive_copies ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let viewer = server.person(&owner, "Tara", "viewer", &[]);
    // Design review 2b #13: each person looks for themselves; a viewer is refused drives.
    for (cookie, code) in [(&owner, 200), (&viewer, 403)] {
        assert_eq!(server.get("/api/places", cookie).code, 200);
        assert_eq!(
            server
                .get(
                    "/api/place/list?place=drive:7e57d71e_fde44e5888ba&rel=",
                    cookie
                )
                .code,
            code
        );
    }
    assert_eq!(left(), [901, 902], "a look at a place lets nothing go");
    // Safety review 2b NIT 6: the lists of a forgotten copy go with it.
    let lists = tidydrive::drive_copy::list_path(&config, 901);
    std::fs::create_dir_all(&lists).unwrap();
    std::fs::write(
        lists.join("copied.csv"),
        "drive path,size,blake3,copied to\n",
    )
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(server.get("/api/drives", &owner).code, 200);
    assert_eq!(left(), [902], "the row of a noted part-file stays");
    assert!(!lists.exists(), "the lists of a forgotten copy go too");
}
