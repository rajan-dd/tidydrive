//! Who may use the routes of places, table-driven: every new route against the owner, a family
//! member, a viewer of everything and a viewer of some folders (06 test 7 and 8, ruling 12 G).
//! Family may look at drives, preview and download from them; viewers get nothing of drives;
//! everyone sees only their own part of the Archive and its Safe Bin.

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
use tidydrive::web_safe::{family_may_use, viewer_may_use};

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

fn png(seed: u64) -> Vec<u8> {
    [PNG, &noise(seed, 3000)].concat()
}

#[test]
fn every_route_of_places_against_every_role() {
    let place = Place::new();
    place.put("Kids/Asha/a.png", &png(1));
    place.put("Kids/Asha/old.png", &png(2));
    place.put("Owner/Private/b.png", &png(3));
    place.put("Owner/Private/gone.png", &png(4));
    let own = plant_binned(&place, &[b"Kids/Asha/old.png"], &[None], 30, T0);
    let private = plant_binned(&place, &[b"Owner/Private/gone.png"], &[None], 30, T0 + 1);
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    put_on(&drive, "Pictures/c.png", &png(5));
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
    let owner = server.login();
    server.scan(&owner);
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let viewer_all = server.person(&owner, "Tara", "viewer", &[]);
    let viewer_some = server.person(&owner, "Neha", "viewer", &["Kids"]);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let id_of = |name: &str| -> i64 {
        conn.query_row(
            "SELECT id FROM files WHERE CAST(name AS TEXT)=?1",
            [name],
            |r| r.get(0),
        )
        .unwrap()
    };
    let (a, b) = (id_of("a.png"), id_of("b.png"));
    let c = hex_of(b"Pictures/c.png");

    // Owner, family, viewer of everything, viewer of some folders.
    let table: Vec<(String, [u16; 4])> = vec![
        ("/api/places".into(), [200, 200, 200, 200]),
        (
            "/api/place/list?place=drive:7e57d71e_fde44e5888ba&rel=".into(),
            [200, 200, 403, 403],
        ),
        (
            "/api/place/list?place=drive%3A7e57d71e_fde44e5888ba".into(),
            [200, 200, 403, 403],
        ),
        (
            "/api/place/tree?place=drive:7e57d71e_fde44e5888ba&rel=".into(),
            [200, 200, 403, 403],
        ),
        (
            format!("/api/view?place=drive:7e57d71e_fde44e5888ba&rel={c}"),
            [200, 200, 403, 403],
        ),
        (
            format!("/api/view?place=drive:7e57d71e_fde44e5888ba&rel={c}&download=1"),
            [200, 200, 403, 403],
        ),
        (
            format!("/api/view?place=drive:7e57d71e_fde44e5888ba&rel={c}&what=1"),
            [200, 200, 403, 403],
        ),
        // No drive has a Safe Bin in this version; a viewer is not even told that.
        (
            "/api/place/list?place=bin:7e57d71e_fde44e5888ba".into(),
            [409, 409, 403, 403],
        ),
        ("/api/place/list?place=bin".into(), [200, 200, 200, 200]),
        // A file is not a folder to list. Safe Bin items are looked at by what the person may see
        // (planning ruling 2a-I): a viewer of everything sees every item, read-only.
        (
            format!("/api/place/list?place=bin&batch={}&n=0", own.batch),
            [409, 409, 409, 409],
        ),
        (
            format!("/api/view?place=bin&batch={}&n=0", own.batch),
            [200, 200, 200, 200],
        ),
        (
            format!("/api/view?place=bin&batch={}&n=0", private.batch),
            [200, 403, 200, 403],
        ),
        (
            format!("/api/view?place=archive&id=f{a}"),
            [200, 200, 200, 200],
        ),
        // By its number, a thing out of sight answers as one that is not there.
        (
            format!("/api/view?place=archive&id=f{b}"),
            [200, 409, 200, 409],
        ),
        (
            format!(
                "/api/view?place=archive&rel={}",
                hex_of(b"Owner/Private/b.png")
            ),
            [200, 403, 200, 403],
        ),
        ("/api/place/list?place=archive".into(), [409, 409, 409, 409]),
        // A place that does not exist, two places, none: only the owner hears why.
        ("/api/view?place=usb:1&rel=".into(), [400, 403, 403, 403]),
        (
            "/api/view?place=archive&place=drive:7e57d71e_fde44e5888ba".into(),
            [400, 403, 403, 403],
        ),
        ("/api/place/list".into(), [400, 403, 403, 403]),
    ];
    let people = [&owner, &family, &viewer_all, &viewer_some];
    let names = ["owner", "family", "viewer of everything", "viewer of some"];
    for (path, want) in &table {
        for (i, who) in people.iter().enumerate() {
            let got = server.get(path, who);
            assert_eq!(
                got.code,
                want[i],
                "{path} as {}: {}",
                names[i],
                String::from_utf8_lossy(&got.body)
            );
        }
        // Nothing of places takes a POST: it is refused for everyone.
        for who in people {
            let got = server.post(path, who, "{}");
            assert!(matches!(got.code, 403 | 405), "POST {path}: {}", got.code);
        }
    }

    // The lists themselves: a viewer sees the drive's name greyed, never open.
    for (who, open) in [
        (&owner, true),
        (&family, true),
        (&viewer_all, false),
        (&viewer_some, false),
    ] {
        let places = server.get("/api/places", who).json();
        let d = places["places"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["kind"] == "drive")
            .unwrap()
            .clone();
        assert_eq!(d["name"], "Test Drive");
        assert_eq!(d["open"], open, "{places}");
    }

    // The allow-lists hold the routes on purpose, and the viewer's only for reading.
    for path in tidydrive::places::ROUTES {
        assert!(family_may_use(path), "{path}");
        assert!(viewer_may_use(path, true, true), "{path}");
        assert!(viewer_may_use(path, true, false), "{path}");
        assert!(!viewer_may_use(path, false, true), "{path}");
        assert!(!viewer_may_use(path, false, false), "{path}");
    }
}

/// Group 4, security NIT 1: a route under /api/shares/ is never a viewer's, also one that is
/// added later and forgets to ask.
#[test]
fn no_viewer_reaches_a_route_of_the_shares() {
    for path in [
        "/api/shares/add",
        "/api/shares/connect",
        "/api/shares/disconnect",
        "/api/shares/forget",
        "/api/shares/x",
    ] {
        for (get, everything) in [(true, true), (true, false), (false, true), (false, false)] {
            assert!(
                !viewer_may_use(path, get, everything),
                "{path} get={get} everything={everything}"
            );
        }
        assert!(!family_may_use(path), "{path}");
    }
}
