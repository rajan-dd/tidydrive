//! T15, the Immich "To delete" list (ROUTE-PLAN-IMMICH section 3 and section 7, tests 3 and 8 to
//! 13): TidyDrive only reads Immich, refuses a key that can change things and an Immich that is
//! not version 4, finds the one album by name, walks its pages, and never puts the key or the
//! address in its log. Planning ruling 5: more than 5,000 items are refused in its words.
//! Made-up names only (file 13).

mod common;
#[path = "common/immich.rs"]
mod immich;
#[path = "common/server.rs"]
mod running;

use common::*;
use immich::*;
use running::*;

fn world(n: usize) -> (Place, Server, String, FakeImmich) {
    let place = Place::new();
    for i in 0..n {
        place.put(
            &format!("Photos/Trip 2019/{i}.jpg"),
            &noise(10 + i as u64, 300),
        );
    }
    let (server, owner) = owner_server(&place, "");
    let items = (0..n)
        .map(|i| asset_of(&place.root(), &format!("Photos/Trip 2019/{i}.jpg"), i))
        .collect();
    let fake = fake_immich(Says {
        items,
        ..Says::default()
    });
    save(&server, &owner, &fake);
    (place, server, owner, fake)
}

fn refusal(server: &Server, owner: &str, path: &str) -> String {
    let r = server.post(path, owner, "{}");
    assert_eq!(r.code, 409, "{path}: {}", String::from_utf8_lossy(&r.body));
    error_of(&r)
}

/// The log holds neither the key nor the fake's address (test 3, after every mode).
fn log_clean(server: &Server, fake: &FakeImmich) {
    let log = std::fs::read_to_string(&server.log).unwrap();
    assert!(!log.contains(KEY), "the log holds the key");
    assert!(!log.contains(&KEY[..12]), "the log holds part of the key");
    assert!(
        !log.contains(&format!(":{}", fake.port)),
        "the log holds the address's port"
    );
    assert!(!log.contains(&fake.address()), "the log holds the address");
}

#[test]
fn only_reads_reach_immich() {
    let (_place, server, owner, fake) = world(3);
    let r = server.post("/api/immich/test", &owner, "{}");
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let words = r.json()["words"].as_array().unwrap().clone();
    let text: Vec<&str> = words.iter().map(|w| w.as_str().unwrap()).collect();
    assert!(text.iter().any(|w| w.contains("Immich 4.0.0")), "{text:?}");
    assert!(text.iter().any(|w| w.contains("3 items")), "{text:?}");
    let listed = list(&server, &owner);
    assert_eq!(listed["ready"].as_array().unwrap().len(), 3, "{listed}");
    only_reads(&fake);
    let heads = fake.heads();
    let seen: Vec<(String, String)> = heads
        .iter()
        .map(|h| (h.method.clone(), h.path.clone()))
        .collect();
    for want in [
        ("GET", "/api/server/version"),
        ("GET", "/api/api-keys/me"),
        ("GET", "/api/albums?name=To%20delete"),
        ("POST", "/api/search/metadata"),
    ] {
        assert!(
            seen.iter().any(|(m, p)| m == want.0 && p == want.1),
            "{want:?} not asked: {seen:?}"
        );
    }
    assert!(
        !seen
            .iter()
            .any(|(m, _)| ["PUT", "PATCH", "DELETE"].contains(&m.as_str()))
    );
    assert!(!seen.iter().any(|(_, p)| p.contains("/assets")));
    // The version needs no key, and is sent none.
    assert!(
        heads
            .iter()
            .filter(|h| h.path == "/api/server/version")
            .all(|h| h.key.is_none())
    );
    // The search asks the album by its id, the v4 way, 1,000 at a time with EXIF.
    let search = heads.iter().find(|h| h.method == "POST").unwrap();
    let body: serde_json::Value = serde_json::from_str(&search.body).unwrap();
    assert_eq!(body["filter"]["albumIds"]["any"][0], ALBUM_ID, "{body}");
    assert_eq!(body["size"], 1000, "{body}");
    assert_eq!(body["withExif"], true, "{body}");
    assert!(
        body.get("albumIds").is_none() && body.get("page").is_none(),
        "{body}"
    );
    log_clean(&server, &fake);
}

#[test]
fn key_with_write_permission_refused() {
    let (_place, server, owner, fake) = world(1);
    let words = "This key can change things in Immich. Make a key with only album.read and asset.read, and enter that one.";
    for perms in [
        vec!["all"],
        vec!["album.read", "asset.read", "asset.delete"],
        vec!["album.read", "asset.read", "album.update"],
    ] {
        fake.set(|s| s.perms = perms.iter().map(|p| p.to_string()).collect());
        fake.forget_heads();
        for path in ["/api/immich/test", "/api/immich/list"] {
            assert_eq!(refusal(&server, &owner, path), words, "{perms:?} {path}");
        }
        let heads = fake.heads();
        assert!(
            !heads
                .iter()
                .any(|h| h.path.starts_with("/api/albums") || h.path.starts_with("/api/search")),
            "{perms:?}: {heads:?}"
        );
        only_reads(&fake);
    }
    // A key that names no right at all is not known to only read (security NIT 3).
    fake.set(|s| s.perms = Vec::new());
    for path in ["/api/immich/test", "/api/immich/list"] {
        let words = refusal(&server, &owner, path);
        assert!(words.starts_with("The key may not read"), "{path}: {words}");
    }
    // album.read, asset.read and server.about are reads.
    fake.set(|s| {
        s.perms = vec![
            "album.read".into(),
            "asset.read".into(),
            "server.about".into(),
        ]
    });
    assert_eq!(server.post("/api/immich/test", &owner, "{}").code, 200);
    log_clean(&server, &fake);
}

#[test]
fn version_not_4_refused() {
    let (_place, server, owner, fake) = world(1);
    for (v, shown) in [((3, 4, 3), "3.4"), ((5, 0, 1), "5.0")] {
        fake.set(|s| s.version = v);
        fake.forget_heads();
        let words = format!(
            "This TidyDrive reads Immich 4. Immich says it is version {shown}, so the list is not read."
        );
        assert_eq!(refusal(&server, &owner, "/api/immich/list"), words);
        assert_eq!(refusal(&server, &owner, "/api/immich/test"), words);
        assert!(
            fake.heads().iter().all(|h| h.path == "/api/server/version"),
            "{:?}",
            fake.heads()
        );
    }
    log_clean(&server, &fake);
}

#[test]
fn album_missing_two_albums_and_over_the_cap() {
    let (_place, server, owner, fake) = world(2);
    fake.set(|s| s.albums = 0);
    assert_eq!(
        refusal(&server, &owner, "/api/immich/list"),
        "Immich has no album named 'To delete'."
    );
    fake.set(|s| s.albums = 2);
    assert_eq!(
        refusal(&server, &owner, "/api/immich/list"),
        "Immich has 2 albums named 'To delete'. Rename the others in Immich."
    );
    fake.set(|s| {
        s.albums = 1;
        s.count = Some(5001);
    });
    fake.forget_heads();
    // Planning ruling 5: refused in its words, before any search.
    for path in ["/api/immich/list", "/api/immich/test"] {
        assert_eq!(
            refusal(&server, &owner, path),
            "The album has more than 5,000 items. Split it into smaller albums."
        );
    }
    assert!(
        !fake.heads().iter().any(|h| h.method == "POST"),
        "{:?}",
        fake.heads()
    );
    // 5,000 is not over the cap.
    fake.set(|s| s.count = Some(5000));
    assert_eq!(server.post("/api/immich/test", &owner, "{}").code, 200);
    log_clean(&server, &fake);
}

#[test]
fn paged_walk() {
    let place = Place::new();
    place.put("Photos/one.jpg", &noise(1, 100));
    let (server, owner) = owner_server(&place, "");
    // 2,500 items Immich knows, none in the index: each is listed once, refused in words.
    let items: Vec<Asset> = (0..2500)
        .map(|i| asset_at(&format!("{FOLDER}/Spare/{i}.jpg"), i))
        .collect();
    let fake = fake_immich(Says {
        items,
        ..Says::default()
    });
    save(&server, &owner, &fake);
    let listed = list(&server, &owner);
    let refused = listed["refused"].as_array().unwrap();
    assert_eq!(refused.len(), 2500);
    let mut shown: Vec<&str> = refused
        .iter()
        .map(|r| r["shown"].as_str().unwrap())
        .collect();
    shown.sort();
    shown.dedup();
    assert_eq!(shown.len(), 2500, "each item once");
    assert_eq!(listed["album"]["items"], 2500, "{}", listed["album"]);
    assert_eq!(listed["album"]["given"], 2500, "{}", listed["album"]);
    let searches: Vec<Head> = fake
        .heads()
        .into_iter()
        .filter(|h| h.method == "POST")
        .collect();
    assert_eq!(searches.len(), 3, "three pages of 1,000");
    let cursors: Vec<serde_json::Value> = searches
        .iter()
        .map(|h| serde_json::from_str::<serde_json::Value>(&h.body).unwrap()["cursor"].clone())
        .collect();
    assert_eq!(
        cursors,
        vec![serde_json::Value::Null, "c1000".into(), "c2000".into()]
    );
    // Each page starts again with the item before: still each once, and chunked bodies read.
    fake.set(|s| {
        s.repeats = true;
        s.per = 700;
        s.chunked = true;
    });
    let listed = list(&server, &owner);
    assert_eq!(listed["refused"].as_array().unwrap().len(), 2500);
    assert_eq!(listed["album"]["given"], 2500);
    only_reads(&fake);
    log_clean(&server, &fake);
}

#[test]
fn locked_items_counted() {
    let (_place, server, owner, fake) = world(8);
    fake.set(|s| s.count = Some(10));
    let listed = list(&server, &owner);
    assert_eq!(listed["album"]["items"], 10);
    assert_eq!(listed["album"]["given"], 8);
    assert_eq!(listed["notGiven"], 2);
    let words: Vec<String> = listed["words"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap().to_string())
        .collect();
    assert!(
        words.contains(
            &"2 items of the album were not given to TidyDrive (locked in Immich).".to_string()
        ),
        "{words:?}"
    );
    log_clean(&server, &fake);
}
