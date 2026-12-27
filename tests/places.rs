//! Places, read side (04 B; 06 tests 1 to 6): a drive is listed live, one name at a time from
//! its own top, without TidyDrive's own names; every way out of a place is refused and nothing
//! is opened; a drive that is not really there is refused; the Safe Bin is a place to look
//! into; the rules of `resolve` for changes; sorting of the Archive lists.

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
use serde_json::{Value, json};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use tidydrive::access::Seen;
use tidydrive::config::Config;
use tidydrive::places::{self, Ctx, Need, Ref};
use tidydrive::web_safe::{Access, Caller};

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

fn config_extra(socket: &Path, drives: &Path) -> String {
    format!(
        "{}[drives]\nsocket='{}'\nroot='{}'\n",
        safety_extra(""),
        socket.display(),
        drives.display()
    )
}

/// A server with one fake drive, taken as a mount of its own.
fn drive_server(place: &Place, state: &str, fstype: &str) -> (Server, Config, PathBuf, FakeDrives) {
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(&drive).unwrap();
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, state, fstype)]);
    let (server, config) = serve_env(
        place,
        "data",
        "",
        &config_extra(&socket, &drives),
        &[("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())],
    );
    (server, config, drive, helper)
}

fn list(server: &Server, cookie: &str, rel: &[u8], more: &str) -> Reply {
    server.get(
        &format!(
            "/api/place/list?place=drive:7e57d71e_fde44e5888ba&rel={}{more}",
            hex_of(rel)
        ),
        cookie,
    )
}

fn names(v: &Value) -> Vec<String> {
    v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_drive_is_listed_live_folders_first_without_our_own_names() {
    let place = Place::new();
    let (server, _config, drive, _helper) = drive_server(&place, "mounted-ro", "exfat");
    put_on(&drive, "b.txt", &noise(1, 300));
    put_on(&drive, "A.txt", &noise(2, 100));
    put_on(&drive, "c.jpg", &noise(3, 200));
    put_on(&drive, "Photos/x.jpg", b"x");
    put_on(&drive, "albums/y.jpg", b"y");
    put_on(
        &drive,
        ".tidydrive-safebin/20260101-000000-abcdef/manifest.jsonl",
        b"{}",
    );
    put_on(&drive, ".zfs/snap", b"s");
    put_on(&drive, ".tidydrive-part-f1-1", b"half");
    put_on(&drive, ".TIDYDRIVE-PART-f1-2", b"half");
    put_on(&drive, "odd", b"o");
    std::fs::write(
        drive.join(std::ffi::OsStr::from_bytes(b"bad \xff name.txt")),
        b"z",
    )
    .unwrap();
    std::os::unix::fs::symlink("/etc/passwd", drive.join("passwd link")).unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        drive.join("pipe"),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    let owner = server.login();

    let got = list(&server, &owner, b"", "");
    assert_eq!(got.code, 200, "{}", String::from_utf8_lossy(&got.body));
    let v = got.json();
    assert_eq!(
        names(&v),
        [
            "albums",
            "Photos",
            "A.txt",
            "b.txt",
            "bad \u{fffd} name.txt",
            "c.jpg",
            "odd",
            "passwd link",
            "pipe"
        ]
    );
    assert_eq!(v["total"], 9);
    assert_eq!(v["crumbs"], json!([{"rel": "", "name": "Test Drive"}]));
    assert_eq!(v["writable"], false);
    let rows = v["rows"].as_array().unwrap();
    let row = |name: &str| rows.iter().find(|r| r["name"] == name).unwrap().clone();
    assert_eq!(row("Photos")["kind"], "folder");
    assert_eq!(row("b.txt")["size"], 300);
    assert_eq!(row("b.txt")["rel"], hex_of(b"b.txt"));
    assert_eq!(row("passwd link")["kind"], "link");
    assert_eq!(row("pipe")["kind"], "other");
    // Names are bytes: one that is not UTF-8 keeps its own bytes in `rel`.
    assert_eq!(
        row("bad \u{fffd} name.txt")["rel"],
        hex_of(b"bad \xff name.txt")
    );

    // Sorted by size, the other way round; folders stay first.
    let v = list(&server, &owner, b"", "&sort=size&desc=1").json();
    assert_eq!(
        &names(&v)[..5],
        ["Photos", "albums", "b.txt", "c.jpg", "A.txt"]
    );
    let v = list(&server, &owner, b"", "&sort=name&desc=1").json();
    assert_eq!(&names(&v)[..3], ["Photos", "albums", "pipe"]);
    assert_eq!(list(&server, &owner, b"", "&sort=owner").code, 400);
    // A name filter, a slice, and the most rows one answer holds.
    let v = list(&server, &owner, b"", "&name=TXT").json();
    assert_eq!(names(&v), ["A.txt", "b.txt", "bad \u{fffd} name.txt"]);
    let v = list(&server, &owner, b"", "&offset=2&limit=2").json();
    assert_eq!(names(&v), ["A.txt", "b.txt"]);
    assert_eq!(v["total"], 9);
    assert_eq!(list(&server, &owner, b"", "&limit=100000").code, 200);

    // One level down, with its crumbs.
    let v = list(&server, &owner, b"Photos", "").json();
    assert_eq!(names(&v), ["x.jpg"]);
    assert_eq!(
        v["crumbs"][1],
        json!({"rel": hex_of(b"Photos"), "name": "Photos"})
    );
    assert_eq!(v["rows"][0]["rel"], hex_of(b"Photos/x.jpg"));

    // The tree: folders only, each saying whether it holds folders.
    put_on(&drive, "Photos/Trip 2019/a.jpg", b"a");
    let t = server
        .get(
            "/api/place/tree?place=drive:7e57d71e_fde44e5888ba&rel=",
            &owner,
        )
        .json();
    assert_eq!(
        t["children"],
        json!([
            {"name": "albums", "rel": hex_of(b"albums"), "more": false},
            {"name": "Photos", "rel": hex_of(b"Photos"), "more": true},
        ])
    );
}

#[test]
fn every_way_out_of_a_place_is_refused_and_nothing_is_opened() {
    let place = Place::new();
    place.put("Secret/s.txt", b"in the Archive");
    let (server, config, drive, _helper) = drive_server(&place, "mounted-ro", "exfat");
    put_on(&drive, "Photos/a.txt", b"a");
    std::os::unix::fs::symlink(place.root(), drive.join("Archive link")).unwrap();
    std::os::unix::fs::symlink(drive.join("Photos"), drive.join("inner link")).unwrap();
    std::os::unix::fs::symlink(drive.join("Photos/a.txt"), drive.join("file link.txt")).unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        drive.join("pipe.txt"),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    std::os::unix::net::UnixListener::bind(drive.join("sock.txt")).unwrap();
    let owner = server.login();
    let raw_rels: Vec<(String, u16)> = vec![
        (hex_of(b".."), 400),
        (hex_of(b"Photos/../.."), 400),
        (hex_of(b"/etc/passwd"), 400),
        (hex_of(b"."), 400),
        (hex_of(b"Photos//a.txt"), 400),
        (hex_of(b"a\0b"), 400),
        (hex_of(&[b'a'; 256]), 400),
        (hex_of(&vec![b"a".repeat(200); 21].join(&b'/')), 400),
        ("abc".into(), 400),
        ("zz".into(), 400),
        (hex_of(b".tidydrive-safebin"), 400),
        (hex_of(b".zfs/snapshot"), 400),
        (hex_of(b".tidydrive-part-f1-1"), 400),
        // Our own names in any letter case, on every place (security review #3 changed this
        // from "refused while walking a Windows drive" (409) to "refused at once" (400)).
        (hex_of(b".TidyDrive-SafeBin"), 400),
        (hex_of(".tidydrive-ſafebin".as_bytes()), 400),
        (hex_of(b"Photos/.ZFS"), 400),
        (hex_of(b"Archive link/Secret/s.txt"), 409),
        (hex_of(b"inner link/a.txt"), 409),
        (hex_of(b"file link.txt"), 409),
        (hex_of(b"pipe.txt"), 409),
        (hex_of(b"sock.txt"), 409),
        (hex_of(b"Photos/a.txt/x"), 409),
        (hex_of(b"no such"), 409),
    ];
    for (rel, code) in &raw_rels {
        for route in ["/api/place/list", "/api/place/tree", "/api/view"] {
            let got = server.get(
                &format!("{route}?place=drive:7e57d71e_fde44e5888ba&rel={rel}"),
                &owner,
            );
            assert_eq!(
                got.code,
                *code,
                "{route} {rel}: {}",
                String::from_utf8_lossy(&got.body)
            );
            assert!(!String::from_utf8_lossy(&got.body).contains("in the Archive"));
        }
    }
    let said = |rel: &[u8]| {
        server
            .get(
                &format!(
                    "/api/view?place=drive:7e57d71e_fde44e5888ba&rel={}",
                    hex_of(rel)
                ),
                &owner,
            )
            .json()["error"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(said(b"file link.txt"), places::LINK);
    assert_eq!(said(b"Archive link/Secret/s.txt"), places::LINK);
    assert_eq!(said(b"pipe.txt"), places::ODD_THING);
    // The pipe was never opened: a reader would have waited on it, and the answer came.

    // The same rules in the Archive, by rel.
    for (rel, code) in [
        (hex_of(b"Secret/../Secret/s.txt"), 400),
        (hex_of(b".tidydrive-safebin"), 400),
        (hex_of(b"Secret/s.txt"), 200),
    ] {
        let got = server.get(&format!("/api/view?place=archive&rel={rel}"), &owner);
        assert_eq!(got.code, code, "{rel}");
    }
    let _ = config;
}

#[test]
fn a_drive_that_is_not_really_there_is_refused() {
    let place = Place::new();
    let drives = place.dir.path().join("drives");
    let real = drives.join("Test Drive (7E57D71E)");
    let empty = drives.join("Cam (7E57D71E)");
    let elsewhere = place.dir.path().join("elsewhere");
    put_on(&real, "a.txt", b"a");
    put_on(&empty, "a.txt", b"a");
    put_on(&elsewhere, "a.txt", b"a");
    std::os::unix::fs::symlink(&elsewhere, drives.join("Linked (7E57D71E)")).unwrap();
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&real, "mounted-ro", "vfat")]);
    let (server, _config) = serve_env(
        &place,
        "data",
        "",
        &config_extra(&socket, &drives),
        &[("TIDYDRIVE_FAKE_MOUNT", real.display().to_string())],
    );
    let owner = server.login();
    let ask = || {
        server.get(
            "/api/place/list?place=drive:7e57d71e_fde44e5888ba&rel=",
            &owner,
        )
    };
    assert_eq!(ask().code, 200);
    // A key that is not plugged in.
    let other = server.get("/api/place/list?place=drive:0be7ce11&rel=", &owner);
    assert_eq!(other.code, 409);
    assert_eq!(
        other.json()["error"],
        "That drive is not connected any more."
    );
    // A folder with nothing mounted on it (on the same device as the place for drives).
    helper.set("path", json!(empty.display().to_string()));
    let got = ask();
    assert_eq!(got.code, 409);
    assert!(
        got.json()["error"]
            .as_str()
            .unwrap()
            .contains("nothing is mounted there")
    );
    // A mount folder that is a symlink.
    helper.set(
        "path",
        json!(drives.join("Linked (7E57D71E)").display().to_string()),
    );
    let got = ask();
    assert_eq!(got.code, 409);
    assert!(
        got.json()["error"]
            .as_str()
            .unwrap()
            .contains("shortcut (link)"),
        "the words of a link (design review F10)"
    );
    // A path outside the place for drives, or deeper than one name.
    helper.set("path", json!(elsewhere.display().to_string()));
    assert_eq!(ask().code, 409);
    helper.set("path", json!(real.join("a").display().to_string()));
    assert_eq!(ask().code, 409);
    // Not open: the helper's own words.
    helper.set("path", json!(real.display().to_string()));
    helper.set("state", json!("locked"));
    helper.set("message", json!("This drive is locked with a password."));
    let got = ask();
    assert_eq!(got.code, 409);
    assert_eq!(got.json()["error"], "This drive is locked with a password.");
    let places = server.get("/api/places", &owner).json();
    let d = &places["places"][1];
    assert_eq!(d["open"], false);
    assert_eq!(d["message"], "This drive is locked with a password.");
}

/// While the wait after a jump of the clock runs, the pages say the later day, and why (BIN-6).
#[test]
fn the_safe_bin_says_that_removal_waits_after_the_clock_jumped() {
    let place = Place::new();
    place.put("Kids/a.txt", b"words");
    place.put("Keep/a.txt", b"words");
    plant_binned(&place, &[b"Kids/a.txt"], &[Some(b"Keep/a.txt")], 30, T0);
    let (server, config, _drive, _helper) = drive_server(&place, "mounted-ro", "exfat");
    let owner = server.login();
    let look = || {
        let days = server.get("/api/place/list?place=bin", &owner).json();
        let bin = server.get("/api/safebin", &owner).json();
        (
            days["rows"][0]["binned"]["daysLeft"].clone(),
            bin["items"][0]["purgeAfter"].as_i64().unwrap(),
            bin["line"]["text"].as_str().unwrap().to_string(),
        )
    };
    let (days, _, text) = look();
    assert_eq!(days, 0);
    assert!(!text.contains("the clock jumped"), "{text}");
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let now = tidydrive::db::now();
    for (key, value) in [("purge_round_at", now), ("purge_wait_left", 5 * 86_400)] {
        tidydrive::db::set_setting(&conn, key, &value.to_string()).unwrap();
    }
    let (days, after, text) = look();
    assert_eq!(days, 5);
    assert_eq!(after, now + 5 * 86_400);
    let want = format!(
        "nothing goes for good before {}, as the clock jumped or TidyDrive was off for days",
        tidydrive::safe::date_words(after)
    );
    assert!(text.ends_with(&want), "{text}");
}

#[test]
fn the_safe_bin_is_a_place_with_each_persons_items() {
    let place = Place::new();
    place.put("Kids/Asha/Trip 2019/a.png", &[PNG, &noise(1, 100)].concat());
    place.put("Kids/Asha/Trip 2019/b.txt", b"words");
    place.put("Owner/Private/c.txt", b"private");
    let one = plant_binned(&place, &[b"Kids/Asha/Trip 2019"], &[None], 30, T0);
    let two = plant_binned(
        &place,
        &[b"Owner/Private/c.txt"],
        &[None],
        manifest_never(),
        T0 + 1,
    );
    let (server, _config, _drive, _helper) = drive_server(&place, "mounted-ro", "exfat");
    let owner = server.login();
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha"]);

    let all = server.get("/api/place/list?place=bin", &owner).json();
    assert_eq!(names(&all), ["Kids/Asha/Trip 2019", "Owner/Private/c.txt"]);
    assert_eq!(all["rows"][0]["kind"], "folder");
    assert_eq!(all["rows"][0]["binned"]["batch"], one.batch);
    assert_eq!(all["rows"][0]["binned"]["daysLeft"], 0, "its days are over");
    assert_eq!(
        all["rows"][1]["binned"]["daysLeft"],
        Value::Null,
        "until you delete it"
    );
    assert_eq!(all["rows"][1]["binned"]["batch"], two.batch);
    let mine = server.get("/api/place/list?place=bin", &family).json();
    assert_eq!(names(&mine), ["Kids/Asha/Trip 2019"]);

    // Inside a binned folder, read live.
    let inside = server
        .get(
            &format!("/api/place/list?place=bin&batch={}&n=0&rel=", one.batch),
            &family,
        )
        .json();
    assert_eq!(names(&inside), ["a.png", "b.txt"]);
    assert_eq!(inside["crumbs"][1]["name"], "Kids/Asha/Trip 2019");
    let a = server.get(
        &format!(
            "/api/view?place=bin&batch={}&n=0&rel={}",
            one.batch,
            hex_of(b"a.png")
        ),
        &family,
    );
    assert_eq!(a.code, 200);
    assert_eq!(a.header("content-type"), Some("image/png"));
    // Not the other person's, and not a batch by a made-up name.
    let c = server.get(
        &format!("/api/view?place=bin&batch={}&n=0", two.batch),
        &family,
    );
    assert_eq!(c.code, 403);
    for batch in ["..", "x/../y", "20260101-000000-zzzzzz"] {
        let got = server.get(&format!("/api/view?place=bin&batch={batch}&n=0"), &owner);
        assert_eq!(got.code, 409, "{batch}");
    }

    // The list of places, per person.
    let p = server.get("/api/places", &owner).json();
    let bin = p["places"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "bin")
        .unwrap()
        .clone();
    assert_eq!(bin["items"], 2);
    let p = server.get("/api/places", &family).json();
    let bin = p["places"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "bin")
        .unwrap()
        .clone();
    assert_eq!(bin["items"], 1);
    assert_eq!(
        p["places"][0],
        json!({"id": "archive", "name": "Archive", "kind": "archive", "state": "open", "open": true, "writable": true})
    );
}

fn manifest_never() -> i64 {
    tidydrive::safe::manifest::NEVER
}

#[test]
fn drive_rows_say_what_a_scan_found_and_where_only_inside_the_persons_folders() {
    let place = Place::new();
    place.put("Kids/Asha/a.jpg", &noise(1, 4000));
    place.put("Owner/Private/b.jpg", &noise(2, 4000));
    let (server, _config, drive, _helper) = drive_server(&place, "mounted-ro", "exfat");
    put_on(&drive, "Cam/a copy.jpg", &noise(1, 4000));
    put_on(&drive, "Cam/b copy.jpg", &noise(2, 4000));
    put_on(&drive, "Cam/new.jpg", &noise(3, 4000));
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
    server.wait_for(&owner, "/api/drives", |l| {
        l["drives"][0]["parts"][0]["scan"]["state"] == "done"
    });
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let row = |cookie: &str, name: &str| {
        let v = list(&server, cookie, b"Cam", "").json();
        v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(row(&owner, "a copy.jpg")["note"], "in the Archive");
    assert_eq!(row(&owner, "a copy.jpg")["where"], "Kids/Asha/a.jpg");
    assert_eq!(row(&owner, "b copy.jpg")["where"], "Owner/Private/b.jpg");
    assert_eq!(row(&owner, "new.jpg")["note"], "new");
    assert_eq!(row(&family, "a copy.jpg")["where"], "Kids/Asha/a.jpg");
    // Family hears only "in the Archive" for a copy in someone else's folder.
    assert_eq!(row(&family, "b copy.jpg")["note"], "in the Archive");
    assert_eq!(row(&family, "b copy.jpg").get("where"), None);
}

/// A person's view, for calling `resolve` directly.
fn seen_of(conn: &rusqlite::Connection, caller: i64, access: Access) -> Seen {
    tidydrive::access::seen(conn, Caller(caller), access)
        .ok()
        .expect("a person")
}

#[test]
fn resolve_for_a_change_keeps_every_rule() {
    let place = Place::new();
    place.put("Kids/Asha/Album/a.jpg", b"a");
    place.put("Shared/s.jpg", b"s");
    place.put("Owner/o.jpg", b"o");
    // Below a hidden prefix of the config (the default one): the owner's only.
    place.put("Private-configs/k.txt", b"k");
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    put_on(&drive, "a.jpg", b"a");
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-ro", "exfat")]);
    let config = place.config(&config_extra(&socket, &drives));
    let conn = place.scan(&config);
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    tidydrive::db::set_setting(&conn, "shared_folders", r#"["Shared"]"#).unwrap();
    conn.execute(
        "INSERT INTO people(name,password,folders,role,created) VALUES('Asha','x','[\"Kids/Asha\"]','family',1)",
        [],
    )
    .unwrap();
    let asha: i64 = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO people(name,password,folders,role,created) VALUES('Ravi','x','[\"Private-configs\"]','family',1)",
        [],
    )
    .unwrap();
    let ravi: i64 = conn.last_insert_rowid();
    let try_as = |seen: &Seen, r: &Ref, need: Need| {
        let cx = Ctx {
            conn: &conn,
            config: &config,
            root_id,
            seen,
        };
        places::resolve(&cx, r, need)
            .map(|_| ())
            .map_err(|e| e.downcast::<tidydrive::safe::Refusal>().unwrap())
    };
    let rel =
        |p: &str, path: &[u8]| Ref::from_parts(p, None, Some(&hex_of(path)), None, None).unwrap();
    let owner = seen_of(&conn, 0, Access::Owner);
    let family = seen_of(&conn, asha, Access::Family);
    let viewer = seen_of(&conn, asha, Access::Viewer { everything: true });

    // The Archive: the owner anywhere; family inside their own folders only, never the top of
    // their own list itself, never a shared folder; a viewer never.
    assert!(try_as(&owner, &rel("archive", b"Owner/o.jpg"), Need::Change).is_ok());
    assert!(
        try_as(
            &family,
            &rel("archive", b"Kids/Asha/Album/a.jpg"),
            Need::Change
        )
        .is_ok()
    );
    assert!(try_as(&family, &rel("archive", b"Kids/Asha/Album"), Need::Change).is_ok());
    for path in [
        &b"Kids/Asha"[..],
        b"Shared/s.jpg",
        b"Owner/o.jpg",
        b"",
        b"Kids",
    ] {
        let no = try_as(&family, &rel("archive", path), Need::Change).unwrap_err();
        assert!(no.not_allowed, "{path:?}");
    }
    assert!(
        try_as(
            &viewer,
            &rel("archive", b"Kids/Asha/Album/a.jpg"),
            Need::Change
        )
        .unwrap_err()
        .not_allowed
    );
    // To look: family sees their own and the shared folders, and the folders on the way.
    assert!(try_as(&family, &rel("archive", b"Shared/s.jpg"), Need::See).is_ok());
    assert!(try_as(&family, &rel("archive", b"Kids"), Need::See).is_ok());
    assert!(
        try_as(&family, &rel("archive", b"Owner/o.jpg"), Need::See)
            .unwrap_err()
            .not_allowed
    );

    // Hidden prefixes stay the owner's, even inside a person's own folder.
    let k = rel("archive", b"Private-configs/k.txt");
    assert!(try_as(&owner, &k, Need::See).is_ok());
    let ravi = seen_of(&conn, ravi, Access::Family);
    assert!(try_as(&ravi, &k, Need::See).unwrap_err().not_allowed);
    assert!(
        try_as(&ravi, &rel("archive", b"PRIVATE-CONFIGS/k.txt"), Need::See)
            .unwrap_err()
            .not_allowed
    );

    // A drive: changes are the owner's, only with changes allowed. T8 (brief 18 a) opens a
    // drive with changes allowed for the owner; the write probe is made by the run under the
    // drive's lock, so `resolve` no longer refuses it as "not checked". Here the drive's folder
    // is no mount of its own, which is refused when it is opened.
    let d = rel("drive:7e57d71e_fde44e5888ba", b"a.jpg");
    assert!(try_as(&family, &d, Need::Change).unwrap_err().not_allowed);
    assert!(try_as(&viewer, &d, Need::Change).unwrap_err().not_allowed);
    assert!(try_as(&viewer, &d, Need::See).unwrap_err().not_allowed);
    let no = try_as(&owner, &d, Need::Change).unwrap_err();
    assert_eq!(
        no.text,
        "Allow changes on this drive first (More > Drives and shares)."
    );
    helper.set("state", json!("mounted-rw"));
    let no = try_as(&owner, &d, Need::Change).unwrap_err();
    assert_eq!(no.text, tidydrive::drives::NOTHING_MOUNTED);
    helper.set("state", json!("mounted-ro"));
    helper.set("can_allow_changes", json!(false));
    let no = try_as(&owner, &d, Need::Change).unwrap_err();
    assert_eq!(no.text, "This drive's format can only be read.");

    // The Safe Bin only puts back; a drive's Safe Bin does not exist in this version.
    let bin = Ref::from_parts("bin", None, None, Some("20260101-000000-abcdef"), Some(0)).unwrap();
    assert!(try_as(&owner, &bin, Need::Change).is_err());
    assert!(try_as(&owner, &rel("bin:7e57d71e_fde44e5888ba", b""), Need::See).is_err());
    // Numbers name only Archive things.
    assert!(Ref::from_parts("drive:7e57d71e_fde44e5888ba", Some("f1"), None, None, None).is_err());
    assert!(Ref::from_parts("archive", Some("f-1"), None, None, None).is_err());
    assert!(Ref::from_parts("archive", Some("x1"), None, None, None).is_err());
    assert!(Ref::from_parts("archive", Some("f1"), Some(""), None, None).is_err());
}

#[test]
fn the_archive_lists_sort_by_name_size_or_time_with_folders_first() {
    let place = Place::new();
    place.put("Photos/zz.jpg", &noise(1, 100));
    place.put("Photos/aa.jpg", &noise(2, 300));
    place.put("Photos/MM.jpg", &noise(3, 200));
    place.put("Photos/Big/x.jpg", &noise(4, 5000));
    place.put("Photos/small/x.jpg", &noise(5, 10));
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let photos: i64 = conn
        .query_row(
            "SELECT id FROM dirs WHERE CAST(name AS TEXT)='Photos'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let order = |path: String| -> Vec<String> { names(&server.get(&path, &owner).json()) };
    let panel = |q: &str| order(format!("/api/panel/{photos}?{q}"));
    assert_eq!(panel(""), ["Big", "small", "aa.jpg", "MM.jpg", "zz.jpg"]);
    assert_eq!(
        panel("sort=name&desc=1"),
        ["small", "Big", "zz.jpg", "MM.jpg", "aa.jpg"]
    );
    assert_eq!(
        panel("sort=size"),
        ["small", "Big", "zz.jpg", "MM.jpg", "aa.jpg"]
    );
    assert_eq!(
        panel("sort=size&desc=1"),
        ["Big", "small", "aa.jpg", "MM.jpg", "zz.jpg"]
    );
    // Put in this order: zz, aa, MM; the folders after them.
    assert_eq!(
        panel("sort=modified"),
        ["Big", "small", "zz.jpg", "aa.jpg", "MM.jpg"]
    );
    assert_eq!(
        server
            .get(&format!("/api/panel/{photos}?sort=colour"), &owner)
            .code,
        400
    );
    let rows = |q: &str| order(format!("/api/tree/{photos}/rows?{q}"));
    assert_eq!(
        rows("sort=size&desc=1"),
        ["Big", "small", "aa.jpg", "MM.jpg", "zz.jpg"]
    );
    assert_eq!(
        rows("sort=name"),
        ["Big", "small", "aa.jpg", "MM.jpg", "zz.jpg"]
    );
    let tree = server
        .get(&format!("/api/tree/{photos}?sort=size"), &owner)
        .json();
    let kids: Vec<&str> = tree["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(kids, ["small", "Big"]);
    assert_eq!(
        server
            .get(&format!("/api/tree/{photos}/rows?sort=x"), &owner)
            .code,
        400
    );
}

/// 06 test 2 and 3 in the Archive (design review F6): a link in the middle and at the end of a
/// path, a file swapped for a link after the scan (by its index id), a pipe and a socket. Each
/// is refused with its own words and never opened. A device node cannot be made without root,
/// so it is not tried here; `open_for_view` opens a name as a path only (O_PATH) before it
/// opens it to read, so a device is never opened either way.
#[test]
fn links_and_odd_files_in_the_archive_are_refused_by_path_and_by_id() {
    let place = Place::new();
    place.put("Photos/a.png", &[PNG, &noise(1, 100)].concat());
    place.put("Photos/b.png", &[PNG, &noise(2, 100)].concat());
    place.put("Secret/s.txt", b"elsewhere");
    let root = place.root();
    std::os::unix::fs::symlink(root.join("Secret"), root.join("Linked")).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", root.join("Photos/out.txt")).unwrap();
    std::os::unix::fs::symlink(root.join("Photos/a.png"), root.join("Photos/in.png")).unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        root.join("Photos/pipe.txt"),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    std::os::unix::net::UnixListener::bind(root.join("Photos/sock.txt")).unwrap();
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let said = |url: &str| {
        let got = server.get(url, &owner);
        (
            got.code,
            got.json()["error"].as_str().unwrap_or("").to_string(),
        )
    };
    let rel = |p: &[u8]| format!("/api/view?place=archive&rel={}", hex_of(p));
    assert_eq!(said(&rel(b"Linked/s.txt")), (409, places::LINK.to_string()));
    assert_eq!(
        said(&rel(b"Photos/out.txt")),
        (409, places::LINK.to_string())
    );
    assert_eq!(
        said(&rel(b"Photos/in.png")),
        (409, places::LINK.to_string())
    );
    assert_eq!(
        said(&rel(b"Photos/pipe.txt")),
        (409, places::ODD_THING.to_string())
    );
    assert_eq!(
        said(&rel(b"Photos/sock.txt")),
        (409, places::ODD_THING.to_string())
    );
    assert_eq!(server.get(&rel(b"Photos/a.png"), &owner).code, 200);
    // By id: the file the scan saw is now a link to another file.
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let b: i64 = conn
        .query_row(
            "SELECT id FROM files WHERE CAST(name AS TEXT)='b.png'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    std::fs::remove_file(root.join("Photos/b.png")).unwrap();
    std::os::unix::fs::symlink(root.join("Photos/a.png"), root.join("Photos/b.png")).unwrap();
    assert_eq!(
        said(&format!("/api/view?place=archive&id=f{b}")),
        (409, places::LINK.to_string())
    );
}
