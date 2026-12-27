//! T15, the Immich "To delete" list (ROUTE-PLAN-IMMICH sections 1, 2 and 7, tests 1, 2 and 4 to 7;
//! planning's rulings on it, the MUST: `viewer_may_use` keeps every viewer off `/api/immich/`).
//! Who may use each route, and the key: kept in one private file, never sent back, shown by its
//! last four characters only, removed by Forget. Made-up names only (file 13).

mod common;
#[path = "common/immich.rs"]
mod immich;
#[path = "common/server.rs"]
mod running;

use common::*;
use immich::*;
use running::*;
use serde_json::{Value, json};
use std::os::unix::fs::{MetadataExt, PermissionsExt};

/// Every route of the feature, with a body each POST takes.
fn routes(fake: &FakeImmich) -> Vec<(&'static str, &'static str, String)> {
    vec![
        ("GET", "/api/immich/settings", String::new()),
        (
            "POST",
            "/api/immich/settings",
            json!({"address": fake.address(), "archiveFolder": FOLDER, "key": KEY}).to_string(),
        ),
        ("POST", "/api/immich/test", "{}".into()),
        ("POST", "/api/immich/list", "{}".into()),
        ("POST", "/api/immich/forget", "{}".into()),
    ]
}

fn call(server: &Server, method: &str, path: &str, cookie: &str, body: &str) -> Reply {
    if method == "GET" {
        server.get(path, cookie)
    } else {
        server.post(path, cookie, body)
    }
}

fn world() -> (Place, Server, String, FakeImmich) {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", &noise(1, 900));
    place.put("Kids/Asha/0.jpg", &noise(2, 900));
    let (server, owner) = owner_server(&place, "");
    let fake = fake_immich(Says {
        items: vec![asset_of(&place.root(), "Photos/Trip 2019/a.jpg", 1)],
        ..Says::default()
    });
    (place, server, owner, fake)
}

fn key_file(place: &Place) -> std::path::PathBuf {
    place.dir.path().join("data").join("immich.json")
}

#[test]
fn immich_routes_by_role() {
    let (place, server, owner, fake) = world();
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let viewer_all = server.person(&owner, "Tara", "viewer", &[]);
    let viewer_some = server.person(&owner, "Neha", "viewer", &["Kids"]);
    // The owner: every route answers 200 (Forget last, so test and list have settings).
    for (method, path, body) in routes(&fake) {
        let r = call(&server, method, path, &owner, &body);
        assert_eq!(
            r.code,
            200,
            "owner {method} {path}: {}",
            String::from_utf8_lossy(&r.body)
        );
    }
    save(&server, &owner, &fake);
    let before = std::fs::read(key_file(&place)).unwrap();
    fake.forget_heads();
    // Everyone else: 403 on every route, the viewer of everything's GET too (the MUST of
    // planning's rulings: before the exclusion that GET went through the wall).
    for (who, cookie) in [
        ("family", &family),
        ("viewer of everything", &viewer_all),
        ("viewer of some folders", &viewer_some),
    ] {
        for (method, path, body) in routes(&fake) {
            let r = call(&server, method, path, cookie, &body);
            assert_eq!(
                r.code,
                403,
                "{who} {method} {path}: {}",
                String::from_utf8_lossy(&r.body)
            );
        }
    }
    assert!(
        fake.heads().is_empty(),
        "Immich was asked: {:?}",
        fake.heads()
    );
    assert_eq!(
        std::fs::read(key_file(&place)).unwrap(),
        before,
        "the settings changed"
    );
}

#[test]
fn key_never_sent_back() {
    let (_place, server, owner, fake) = world();
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let viewer_all = server.person(&owner, "Tara", "viewer", &[]);
    let viewer_some = server.person(&owner, "Neha", "viewer", &["Kids"]);
    save(&server, &owner, &fake);
    // No 8 characters of the key in a row anywhere: more than its last four never goes out.
    let windows: Vec<&str> = (0..=KEY.len() - 8).map(|i| &KEY[i..i + 8]).collect();
    let clean = |what: &str, body: &[u8]| {
        let text = String::from_utf8_lossy(body);
        for w in &windows {
            assert!(
                !text.contains(w),
                "{what} holds '{w}' of the key: {text:.300}"
            );
        }
    };
    let settings = server.get("/api/immich/settings", &owner).json();
    assert_eq!(settings["keySet"], true, "{settings}");
    assert_eq!(settings["keyEnd"], &KEY[KEY.len() - 4..], "{settings}");
    assert_eq!(settings["address"], fake.address(), "{settings}");
    assert_eq!(settings["archiveFolder"], FOLDER, "{settings}");
    assert!(settings.get("key").is_none(), "{settings}");
    for (who, cookie) in [
        ("owner", &owner),
        ("family", &family),
        ("viewer of everything", &viewer_all),
        ("viewer of some folders", &viewer_some),
    ] {
        // Forget is left out here: it would end the test's settings.
        for (method, path, body) in routes(&fake)
            .into_iter()
            .filter(|r| r.1 != "/api/immich/forget")
        {
            // Saving with an empty key keeps the one set, and answers as the GET.
            let body = if method == "POST" && path == "/api/immich/settings" {
                json!({"address": fake.address(), "archiveFolder": FOLDER, "key": ""}).to_string()
            } else {
                body
            };
            let r = call(&server, method, path, cookie, &body);
            clean(&format!("{who} {method} {path}"), &r.body);
            clean(&format!("{who} {method} {path} head"), r.head.as_bytes());
        }
        clean(
            &format!("{who} /api/me"),
            &server.get("/api/me", cookie).body,
        );
    }
    // The key set is still the one entered.
    let settings = server.get("/api/immich/settings", &owner).json();
    assert_eq!(settings["keyEnd"], &KEY[KEY.len() - 4..], "{settings}");
    // The page and every script and style it loads.
    let page = server.get("/", &owner);
    clean("the page", &page.body);
    let text = String::from_utf8_lossy(&page.body).into_owned();
    for part in text.split('"').filter(|p| p.starts_with("/assets/")) {
        clean(part, &server.get(part, &owner).body);
    }
}

/// Security NIT 2 of group 4: a body of the wrong shape, with the key in a wrong place, is
/// answered in fixed words; the parser's own text can quote what was sent.
#[test]
fn a_key_sent_in_a_wrong_place_never_comes_back() {
    let (_place, server, owner, fake) = world();
    let field: Value = serde_json::from_str(&format!("{{\"{KEY}\": 1}}")).unwrap();
    for body in [
        json!(KEY).to_string(),
        field.to_string(),
        json!({"address": fake.address(), "key": [KEY]}).to_string(),
        format!("{{\"key\": \"{KEY}\""),
        String::new(),
    ] {
        let r = server.post("/api/immich/settings", &owner, &body);
        assert_eq!(r.code, 400, "{body}: {}", String::from_utf8_lossy(&r.body));
        assert_eq!(
            error_of(&r),
            "The Immich settings could not be read. Nothing was changed.",
            "{body}"
        );
        assert!(!String::from_utf8_lossy(&r.body).contains(&KEY[..8]));
    }
    assert_eq!(
        server.get("/api/immich/settings", &owner).json()["keySet"],
        false
    );
}

#[test]
fn settings_file_private() {
    let (place, server, owner, fake) = world();
    let config = place.dir.path().join("data.toml");
    let doctor = || {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_tidydrive"))
            .args(["doctor", "--config"])
            .arg(&config)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    };
    let first = doctor();
    assert!(first.contains("[note]    Immich is not set up"), "{first}");
    save(&server, &owner, &fake);
    let path = key_file(&place);
    let meta = std::fs::metadata(&path).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    assert_eq!(meta.uid(), rustix::process::getuid().as_raw());
    let text = std::fs::read_to_string(&path).unwrap();
    let file: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(file["version"], 1, "{text}");
    assert_eq!(file["key"], KEY);
    assert_eq!(file["address"], fake.address());
    assert_eq!(file["archiveFolder"], FOLDER);
    let port = format!(":{}", fake.port);
    let good = doctor();
    let line = good
        .lines()
        .find(|l| l.contains("Immich"))
        .unwrap_or("")
        .to_string();
    assert!(
        line.starts_with("[ok]")
            && line.contains("the Immich settings file is private (0600) and holds a key"),
        "{good}"
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let bad = doctor();
    let line = bad
        .lines()
        .find(|l| l.contains("Immich"))
        .unwrap_or("")
        .to_string();
    assert!(line.starts_with("[PROBLEM]"), "{bad}");
    for out in [&first, &good, &bad] {
        assert!(
            !out.contains(KEY) && !out.contains(&KEY[KEY.len() - 4..]),
            "{out}"
        );
        assert!(
            !out.contains(&port) && !out.contains(&fake.address()),
            "{out}"
        );
    }
}

#[test]
fn forget_removes_the_file() {
    let (place, server, owner, fake) = world();
    save(&server, &owner, &fake);
    assert!(key_file(&place).exists());
    let r = server.post("/api/immich/forget", &owner, "{}");
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert!(
        !key_file(&place).exists(),
        "the settings file is still there"
    );
    let names: Vec<String> = std::fs::read_dir(place.dir.path().join("data"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(!names.iter().any(|n| n.starts_with("immich")), "{names:?}");
    let settings = server.get("/api/immich/settings", &owner).json();
    assert_eq!(settings["keySet"], false, "{settings}");
    assert_eq!(settings["keyEnd"], "", "{settings}");
    assert_eq!(settings["address"], "", "{settings}");
    fake.forget_heads();
    for path in ["/api/immich/test", "/api/immich/list"] {
        let r = server.post(path, &owner, "{}");
        assert_eq!(r.code, 409, "{path}");
        assert_eq!(error_of(&r), "Enter the Immich address and key first.");
    }
    assert!(
        fake.heads().is_empty(),
        "Immich was asked after Forget: {:?}",
        fake.heads()
    );
}

#[test]
fn address_rules() {
    let (place, server, owner, _fake) = world();
    let save_with = |address: &str, folder: &str, key: &str| {
        server.post(
            "/api/immich/settings",
            &owner,
            &json!({"address": address, "archiveFolder": folder, "key": key}).to_string(),
        )
    };
    let address_words =
        "Enter the Immich address on your home network, like http://<address>:2283.";
    for bad in [
        "https://127.0.0.1:2283",
        "http://127.0.0.1:2283/api",
        "http://127.0.0.1:2283/",
        "http://127.0.0.1:2283?x=1",
        "http://127.0.0.1:2283#top",
        "http://sam@127.0.0.1:2283",
        "http://203.0.113.7:2283",
        "127.0.0.1:2283",
        "ftp://127.0.0.1",
        "http://",
        "http://127.0.0.1:99999",
    ] {
        let r = save_with(bad, FOLDER, KEY);
        assert_eq!(r.code, 409, "{bad} was taken");
        assert_eq!(error_of(&r), address_words, "{bad}");
        assert!(!key_file(&place).exists(), "{bad} was saved");
    }
    for bad_key in [
        "short",
        "TESTKEY 7E57D71E not a real key",
        &"k".repeat(513),
        "TESTKEY-7E57D71E-ñot-a-real-key",
    ] {
        let r = save_with("http://127.0.0.1:2283", FOLDER, bad_key);
        assert_eq!(r.code, 409, "{bad_key}");
        assert_eq!(error_of(&r), "That does not look like an Immich key.");
    }
    for bad_folder in ["mnt/archive", "/mnt/archive/", "/mnt/../archive", "/", ""] {
        let r = save_with("http://127.0.0.1:2283", bad_folder, KEY);
        assert_eq!(r.code, 409, "'{bad_folder}'");
        assert_eq!(
            error_of(&r),
            "Enter the folder where Immich sees the Archive, like /mnt/archive."
        );
    }
    assert!(!key_file(&place).exists());
    for good in [
        "http://127.0.0.1:2283",
        "http://localhost:2283",
        "http://[::1]:2283",
        "http://127.0.0.1",
    ] {
        let r = save_with(good, FOLDER, KEY);
        assert_eq!(r.code, 200, "{good}: {}", String::from_utf8_lossy(&r.body));
        assert_eq!(r.json()["address"], good);
    }
    // No folder given: Immich's usual one.
    let r = server.post(
        "/api/immich/settings",
        &owner,
        &json!({"address": "http://127.0.0.1:2283"}).to_string(),
    );
    assert_eq!(r.code, 200);
    assert_eq!(r.json()["archiveFolder"], FOLDER);
    assert_eq!(r.json()["keySet"], true, "an empty key keeps the one set");
}

#[test]
fn no_history_line() {
    let (_place, server, owner, fake) = world();
    let before = server.get("/api/history", &owner).json();
    save(&server, &owner, &fake);
    assert_eq!(server.post("/api/immich/test", &owner, "{}").code, 200);
    let listed = list(&server, &owner);
    assert_eq!(
        ready_paths(&listed),
        vec!["Photos/Trip 2019/a.jpg"],
        "{listed}"
    );
    let after = server.get("/api/history", &owner).json();
    assert_eq!(before, after);
}

/// Planning's MUST on the plan, tested at the wall itself (code M1 of the T15 panel): every
/// viewer is refused by `viewer_may_use` with the wall's own words, before any handler; family
/// by `family_may_use`.
#[test]
fn the_wall_keeps_viewers_and_family_off_every_immich_route() {
    use tidydrive::web_safe::{family_may_use, viewer_may_use};
    for path in [
        "/api/immich/settings",
        "/api/immich/forget",
        "/api/immich/test",
        "/api/immich/list",
    ] {
        for get in [true, false] {
            for everything in [true, false] {
                assert!(
                    !viewer_may_use(path, get, everything),
                    "{path} get={get} everything={everything}"
                );
            }
        }
        assert!(!family_may_use(path), "{path}");
    }
    let (_place, server, owner, fake) = world();
    let family = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let viewer_all = server.person(&owner, "Tara", "viewer", &[]);
    let viewer_some = server.person(&owner, "Neha", "viewer", &["Kids"]);
    for (who, cookie, words) in [
        (
            "viewer of everything",
            &viewer_all,
            "You can look, but not change anything. Ask Sam.",
        ),
        (
            "viewer of some folders",
            &viewer_some,
            "You can look, but not change anything. Ask Sam.",
        ),
        ("family", &family, "This is for Sam only. Ask Sam."),
    ] {
        for (method, path, body) in routes(&fake) {
            let r = call(&server, method, path, cookie, &body);
            assert_eq!(r.code, 403, "{who} {method} {path}");
            assert_eq!(
                error_of(&r),
                words,
                "{who} {method} {path}: not the wall's words"
            );
        }
    }
}

/// Security S2 of the T15 panel: after every route, every role and every fault this file meets,
/// no 8 characters of the key in a row are anywhere in the server's log.
#[test]
fn key_never_in_any_log() {
    let (_place, server, owner, fake) = world();
    let viewer = server.person(&owner, "Tara", "viewer", &[]);
    save(&server, &owner, &fake);
    for (method, path, body) in routes(&fake) {
        call(&server, method, path, &owner, &body);
        call(&server, method, path, &viewer, &body);
        save(&server, &owner, &fake);
    }
    for fault in [Fault::Status(401), Fault::Status(500), Fault::NotJson] {
        fake.set(|s| s.fault = Some(("".into(), fault)));
        server.post("/api/immich/test", &owner, "{}");
        server.post("/api/immich/list", &owner, "{}");
    }
    let bad = server.post(
        "/api/immich/settings",
        &owner,
        &json!({"address": "http://127.0.0.1:2283", "key": format!("{KEY} x")}).to_string(),
    );
    assert_eq!(bad.code, 409);
    let log = std::fs::read_to_string(&server.log).unwrap();
    assert!(
        log.contains("the Immich settings were changed"),
        "the log was read: {log:.300}"
    );
    for i in 0..=KEY.len() - 8 {
        assert!(
            !log.contains(&KEY[i..i + 8]),
            "the log holds '{}' of the key",
            &KEY[i..i + 8]
        );
    }
}
