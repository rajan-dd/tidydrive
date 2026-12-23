//! T15, the Immich "To delete" list (ROUTE-PLAN-IMMICH section 6 and section 7, tests 14 to 20):
//! time limits, faults and sizes. Each answer is in fixed words; Immich's own message never goes
//! to the browser or the log; a wait holds none of the server's two threads; one ask at a time.
//! Made-up names only (file 13).

mod common;
#[path = "common/immich.rs"]
mod immich;
#[path = "common/server.rs"]
mod running;

use common::*;
use immich::*;
use running::*;
use std::time::{Duration, Instant};

fn world() -> (Place, Server, String, FakeImmich) {
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", &noise(1, 900));
    let (server, owner) = owner_server(&place, "");
    let fake = fake_immich(Says {
        items: vec![asset_of(&place.root(), "Photos/Trip 2019/a.jpg", 1)],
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

fn log_clean(server: &Server, fake: &FakeImmich) {
    let log = std::fs::read_to_string(&server.log).unwrap();
    assert!(
        !log.contains(KEY) && !log.contains(&KEY[..12]),
        "the log holds the key"
    );
    assert!(
        !log.contains(&format!(":{}", fake.port)),
        "the log holds the address's port"
    );
    assert!(!log.contains("Made-up"), "the log holds Immich's own words");
}

/// Starts an ask in its own thread; gives what it answered.
fn ask_in_thread(
    server: &Server,
    owner: &str,
    path: &'static str,
) -> std::thread::JoinHandle<(u16, String)> {
    let (port, owner) = (server.port, owner.to_string());
    std::thread::spawn(move || post_at(port, path, &owner, "{}"))
}

#[test]
fn slow_immich_times_out() {
    let (_place, server, owner, fake) = world();
    fake.set(|s| s.fault = Some(("/api/search".into(), Fault::Slow(Duration::from_secs(25)))));
    let start = Instant::now();
    assert_eq!(
        refusal(&server, &owner, "/api/immich/list"),
        "Immich took too long to answer. Try again later."
    );
    let took = start.elapsed();
    assert!(
        took >= Duration::from_secs(19) && took < Duration::from_secs(24),
        "{took:?}"
    );
    log_clean(&server, &fake);
}

#[test]
fn silent_immich_does_not_hold_the_server() {
    let (_place, server, owner, fake) = world();
    fake.set(|s| s.fault = Some(("".into(), Fault::Silent)));
    // Two asks would wait together if the waits held threads; one is enough to show it, the
    // other press is answered at once (one ask at a time).
    let waiting = ask_in_thread(&server, &owner, "/api/immich/list");
    std::thread::sleep(Duration::from_millis(500));
    for path in [
        "/health",
        "/api/progress",
        "/api/tree/0",
        "/api/me",
        "/api/immich/settings",
    ] {
        for _ in 0..3 {
            let start = Instant::now();
            let r = server.get(path, &owner);
            assert_eq!(r.code, 200, "{path}");
            assert!(
                start.elapsed() < Duration::from_secs(1),
                "{path} took {:?}",
                start.elapsed()
            );
        }
    }
    let (code, words) = waiting.join().unwrap();
    assert_eq!(code, 409);
    assert_eq!(words, "Immich took too long to answer. Try again later.");
    log_clean(&server, &fake);
}

#[test]
fn closed_port_words() {
    let (_place, server, owner, fake) = world();
    // A port nothing listens on.
    let closed = free_port();
    let r = server.post(
        "/api/immich/settings",
        &owner,
        &serde_json::json!({"address": format!("http://127.0.0.1:{closed}")}).to_string(),
    );
    assert_eq!(r.code, 200);
    for path in ["/api/immich/test", "/api/immich/list"] {
        assert_eq!(
            refusal(&server, &owner, path),
            "Immich did not answer at that address. Is it running?"
        );
    }
    let log = std::fs::read_to_string(&server.log).unwrap();
    assert!(
        !log.contains(&format!(":{closed}")),
        "the log holds the address's port"
    );
    log_clean(&server, &fake);
}

#[test]
fn status_words_401_403_500() {
    let (_place, server, owner, fake) = world();
    fake.set(|s| s.fault = Some(("/api/api-keys".into(), Fault::Status(401))));
    assert_eq!(
        refusal(&server, &owner, "/api/immich/test"),
        "Immich did not accept the key. Make a new one in Immich and enter it here."
    );
    fake.set(|s| s.fault = Some(("/api/albums".into(), Fault::Status(403))));
    assert_eq!(
        refusal(&server, &owner, "/api/immich/list"),
        "The key may not read albums or photos. Give it album.read and asset.read."
    );
    // Planning ruling 6: an album the key's owner may not read is refused in words.
    fake.set(|s| s.fault = Some(("/api/search".into(), Fault::Status(403))));
    assert_eq!(
        refusal(&server, &owner, "/api/immich/list"),
        "The key may not read the 'To delete' album. In Immich, use the album of the key's own user, or share the album with that user."
    );
    fake.set(|s| s.fault = Some(("/api/albums".into(), Fault::Status(500))));
    let r = server.post("/api/immich/list", &owner, "{}");
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(
        error_of(&r),
        "Immich answered in a way this TidyDrive does not know (it was made for Immich 4.0). Nothing was changed."
    );
    let body = String::from_utf8_lossy(&r.body);
    assert!(
        !body.contains("Made-up"),
        "Immich's own words reached the browser: {body}"
    );
    log_clean(&server, &fake);
}

#[test]
fn redirect_not_followed() {
    let (_place, server, owner, fake) = world();
    let other = fake_immich(Says::default());
    fake.set(|s| s.fault = Some(("/api/albums".into(), Fault::Redirect(other.port))));
    assert_eq!(
        refusal(&server, &owner, "/api/immich/list"),
        "Immich answered in a way this TidyDrive does not know (it was made for Immich 4.0). Nothing was changed."
    );
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        other.heads().is_empty(),
        "the redirect was followed: {:?}",
        other.heads()
    );
    log_clean(&server, &fake);
}

#[test]
fn huge_and_not_json_refused() {
    let (_place, server, owner, fake) = world();
    let words = "Immich answered in a way this TidyDrive does not know (it was made for Immich 4.0). Nothing was changed.";
    fake.set(|s| s.fault = Some(("/api/search".into(), Fault::NotJson)));
    assert_eq!(refusal(&server, &owner, "/api/immich/list"), words);
    fake.set(|s| s.fault = Some(("/api/search".into(), Fault::Huge)));
    let status = |field: &str| -> i64 {
        let text = std::fs::read_to_string(format!("/proc/{}/status", server.child.id())).unwrap();
        text.lines()
            .find(|l| l.starts_with(field))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|n| n.parse().ok())
            .unwrap()
    };
    assert_eq!(refusal(&server, &owner, "/api/immich/list"), words);
    // The answer stops at 32 MiB: the server never held much more than that at once.
    let peak_kib = status("VmHWM:");
    assert!(
        peak_kib < 160 * 1024,
        "the server's memory peaked at {peak_kib} KiB"
    );
    // An answer missing a field the v4 spec makes required.
    for field in ["id", "isTrashed", "fileModifiedAt"] {
        fake.set(|s| {
            s.fault = None;
            s.drop = Some(field.into());
        });
        assert_eq!(
            refusal(&server, &owner, "/api/immich/list"),
            words,
            "{field}"
        );
    }
    fake.set(|s| s.drop = None);
    assert_eq!(server.post("/api/immich/list", &owner, "{}").code, 200);
    // More items than the album holds, past the 100 allowed: a wrong answer.
    fake.set(|s| {
        s.items = (0..150)
            .map(|i| asset_at(&format!("{FOLDER}/Spare/{i}.jpg"), i))
            .collect();
        s.count = Some(20);
    });
    assert_eq!(refusal(&server, &owner, "/api/immich/list"), words);
    log_clean(&server, &fake);
}

#[test]
fn one_ask_at_a_time() {
    let (_place, server, owner, fake) = world();
    fake.set(|s| s.fault = Some(("/api/albums".into(), Fault::Slow(Duration::from_secs(3)))));
    let first = ask_in_thread(&server, &owner, "/api/immich/list");
    std::thread::sleep(Duration::from_millis(700));
    for path in ["/api/immich/list", "/api/immich/test"] {
        assert_eq!(
            refusal(&server, &owner, path),
            "TidyDrive is already asking Immich. Wait for that answer."
        );
    }
    let (code, words) = first.join().unwrap();
    assert_eq!(code, 200, "{words}");
    // Free again once it answered.
    assert_eq!(server.post("/api/immich/test", &owner, "{}").code, 200);
    log_clean(&server, &fake);
}

/// Security S1 of the T15 panel: a wrong answer under 32 MiB (a dense array, a huge list of
/// small items) is refused while the server's memory stays low; and a chunked body with no
/// length is cut at 32 MiB (the `Limited` path).
#[test]
fn dense_and_many_answers_refused_with_memory_low() {
    let (_place, server, owner, fake) = world();
    let words = "Immich answered in a way this TidyDrive does not know (it was made for Immich 4.0). Nothing was changed.";
    let peak = || -> i64 {
        let text = std::fs::read_to_string(format!("/proc/{}/status", server.child.id())).unwrap();
        text.lines()
            .find(|l| l.starts_with("VmHWM:"))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|n| n.parse().ok())
            .unwrap()
    };
    for (name, fault, chunked) in [
        ("a chunked body over 32 MiB", Fault::Huge, true),
        ("a huge list of small items", Fault::Many, false),
        ("a dense array of zeros", Fault::Dense, false),
    ] {
        fake.set(|s| {
            s.fault = Some(("/api/search".into(), fault));
            s.chunked = chunked;
        });
        assert_eq!(
            refusal(&server, &owner, "/api/immich/list"),
            words,
            "{name}"
        );
        let kib = peak();
        assert!(
            kib < 160 * 1024,
            "{name}: the server's memory peaked at {kib} KiB"
        );
    }
    log_clean(&server, &fake);
}

/// Security S1, round 2 of the T15 panel: the key's permissions (`/api/api-keys/me`) and the
/// albums list (`/api/albums`) are capped while they are read, like the search items. A list of
/// about 31 MiB is refused in the same words and the server's memory stays under the same
/// bound. Each case has a server of its own, so each peak is its own; every case is measured
/// before the test fails, so the failure names them all.
#[test]
fn huge_key_and_album_lists_refused_with_memory_low() {
    let words = "Immich answered in a way this TidyDrive does not know (it was made for Immich 4.0). Nothing was changed.";
    let mut wrong = Vec::new();
    for (name, on, fault) in [
        (
            "a huge list of one-letter permissions",
            "/api/api-keys/me",
            Fault::Many,
        ),
        (
            "a huge list of empty permissions",
            "/api/api-keys/me",
            Fault::Dense,
        ),
        ("a huge list of small albums", "/api/albums", Fault::Many),
        ("a dense albums list of zeros", "/api/albums", Fault::Dense),
    ] {
        let (_place, server, owner, fake) = world();
        fake.set(|s| s.fault = Some((on.into(), fault)));
        for path in ["/api/immich/test", "/api/immich/list"] {
            let r = server.post(path, &owner, "{}");
            let got = error_of(&r);
            let text =
                std::fs::read_to_string(format!("/proc/{}/status", server.child.id())).unwrap();
            let kib: i64 = text
                .lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|n| n.parse().ok())
                .unwrap();
            println!(
                "{name} on {on}, {path}: {} \"{got}\", memory peak {kib} KiB",
                r.code
            );
            if r.code != 409 || got != words {
                wrong.push(format!("{name}, {path}: answered {} \"{got}\"", r.code));
            }
            if kib >= 160 * 1024 {
                wrong.push(format!(
                    "{name}, {path}: the server's memory peaked at {kib} KiB"
                ));
            }
        }
        log_clean(&server, &fake);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
