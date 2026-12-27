//! Preview and download (06 tests 27 to 30): a file shows in the page only when its name and its
//! first bytes agree; anything can be downloaded as an attachment; one Range at a time; the
//! headers keep a file from running anything; the strict headers of every other answer stay
//! (the guard change, both ways); streams are limited and cut before an Eject.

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
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};
use tidydrive::config::Config;

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

struct Setup {
    place: Place,
    server: Server,
    config: Config,
    owner: String,
    drive: std::path::PathBuf,
    helper: FakeDrives,
}

fn setup(put: impl FnOnce(&Place, &std::path::Path)) -> Setup {
    let place = Place::new();
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(&drive).unwrap();
    put(&place, &drive);
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-ro", "exfat")]);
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
    Setup {
        place,
        server,
        config,
        owner,
        drive,
        helper,
    }
}

fn file_id(config: &Config, name: &[u8]) -> i64 {
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    conn.query_row("SELECT id FROM files WHERE name=?1", [name], |r| r.get(0))
        .unwrap()
}

fn drive_url(rel: &[u8]) -> String {
    format!(
        "/api/view?place=drive:7e57d71e_fde44e5888ba&rel={}",
        hex_of(rel)
    )
}

#[test]
fn files_show_only_when_name_and_bytes_agree_and_download_takes_anything() {
    let png = [PNG, &noise(1, 5000)].concat();
    let s = setup(|_, drive| {
        put_on(drive, "a.png", &png);
        put_on(drive, "fake.jpg", b"<html><script>alert(1)</script></html>");
        put_on(drive, "x.html", b"<html><script>alert(1)</script></html>");
        put_on(
            drive,
            "x.svg",
            b"<svg xmlns='http://www.w3.org/2000/svg' onload='alert(1)'/>",
        );
        put_on(drive, "x.js", b"alert(1)");
        put_on(drive, "notes.txt", b"plain words\n");
        put_on(drive, "zero.txt", b"a\0b");
        put_on(drive, "big.txt", &vec![b'a'; 600 * 1024]);
        put_on(drive, "doc.pdf", b"%PDF-1.4\n%%EOF\n");
        put_on(drive, "clip.mp4", b"\0\0\0\x18ftypisom\0\0\0\0");
        put_on(drive, "old.avi", b"RIFF\0\0\0\0AVI LIST");
    });
    let (server, owner) = (&s.server, &s.owner);

    let got = server.get(&drive_url(b"a.png"), owner);
    assert_eq!(got.code, 200);
    assert_eq!(got.header("content-type"), Some("image/png"));
    assert_eq!(got.body, png);

    // A page in a picture's clothes, and the kinds that could run something, never show.
    for name in [
        &b"fake.jpg"[..],
        b"x.html",
        b"x.svg",
        b"x.js",
        b"zero.txt",
        b"old.avi",
    ] {
        let got = server.get(&drive_url(name), owner);
        assert_eq!(got.code, 415, "{}", String::from_utf8_lossy(name));
        assert!(got.json()["error"].as_str().unwrap().contains("no preview"));
        // ... but each one downloads as an attachment.
        let got = server.get(&format!("{}&download=1", drive_url(name)), owner);
        assert_eq!(got.code, 200);
        assert_eq!(got.header("content-type"), Some("application/octet-stream"));
        assert!(
            got.header("content-disposition")
                .unwrap()
                .starts_with("attachment;")
        );
    }
    let what = server
        .get(&format!("{}&what=1", drive_url(b"fake.jpg")), owner)
        .json();
    assert_eq!(what["kind"], serde_json::Value::Null);
    for (name, kind) in [
        (&b"a.png"[..], "image"),
        (b"notes.txt", "text"),
        (b"doc.pdf", "pdf"),
        (b"clip.mp4", "video"),
    ] {
        let what = server
            .get(&format!("{}&what=1", drive_url(name)), owner)
            .json();
        assert_eq!(what["kind"], kind, "{what}");
    }

    // Text is plain text, and at most 512 KiB of it.
    let got = server.get(&drive_url(b"notes.txt"), owner);
    assert_eq!(
        got.header("content-type"),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(got.body, b"plain words\n");
    let got = server.get(&drive_url(b"big.txt"), owner);
    assert_eq!(got.body.len(), 512 * 1024);
    assert_eq!(got.header("accept-ranges"), None);

    // A folder is not a file.
    assert_eq!(server.get(&drive_url(b""), owner).code, 409);
}

#[test]
fn ranges_one_at_a_time() {
    let content = noise(2, 1000);
    let png = [PNG, &content[8..]].concat();
    let s = setup(|_, drive| put_on(drive, "a.png", &png));
    let (server, owner) = (&s.server, &s.owner);
    let url = drive_url(b"a.png");
    let ask = |range: &str| server.get_with(&url, owner, &[("Range", range)]);

    let got = ask("bytes=0-99");
    assert_eq!(got.code, 206);
    assert_eq!(got.header("content-range"), Some("bytes 0-99/1000"));
    assert_eq!(got.header("content-length"), Some("100"));
    assert_eq!(got.body, png[..100]);
    let got = ask("bytes=900-");
    assert_eq!(got.code, 206);
    assert_eq!(got.header("content-range"), Some("bytes 900-999/1000"));
    assert_eq!(got.body, png[900..]);
    let got = ask("bytes=-10");
    assert_eq!(got.header("content-range"), Some("bytes 990-999/1000"));
    assert_eq!(got.body, png[990..]);
    let got = ask("bytes=990-5000");
    assert_eq!(got.body, png[990..]);
    for beyond in ["bytes=1000-", "bytes=5000-6000", "bytes=-0"] {
        let got = ask(beyond);
        assert_eq!(got.code, 416, "{beyond}");
        assert_eq!(got.header("content-range"), Some("bytes */1000"));
    }
    for whole in [
        "bytes=0-1,5-9",
        "bytes=x-y",
        "pages=1-2",
        "bytes=9-1",
        "bytes=99999999999999999999-",
    ] {
        let got = ask(whole);
        assert_eq!(got.code, 200, "{whole}");
        assert_eq!(got.body, png, "{whole}");
        assert_eq!(got.header("accept-ranges"), Some("bytes"));
    }
    // A download takes a range too.
    let got = server.get_with(
        &format!("{url}&download=1"),
        owner,
        &[("Range", "bytes=1-2")],
    );
    assert_eq!(got.code, 206);
    assert_eq!(got.body, png[1..3]);
}

#[test]
fn headers_are_strict_on_every_answer_and_the_view_route_keeps_its_own() {
    let png = [PNG, &noise(3, 100)].concat();
    let s = setup(|place, drive| {
        place.put("Photos/a.png", &png);
        put_on(drive, "Trip \"2019\"\nX-Bad: 1; é.png", &png);
        put_on(drive, "doc.pdf", b"%PDF-1.4\n%%EOF\n");
    });
    let (server, owner) = (&s.server, &s.owner);
    let id = file_id(&s.config, b"a.png");
    for range in [None, Some("bytes=0-9")] {
        let more: Vec<(&str, &str)> = range.into_iter().map(|r| ("Range", r)).collect();
        let got = server.get_with(&format!("/api/view?place=archive&id=f{id}"), owner, &more);
        assert_eq!(got.code, if range.is_some() { 206 } else { 200 });
        assert_eq!(got.header("content-type"), Some("image/png"));
        assert_eq!(got.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(
            got.header("content-security-policy"),
            Some("default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'self'; sandbox")
        );
        assert_eq!(got.header("x-frame-options"), Some("SAMEORIGIN"));
        assert_eq!(
            got.header("cross-origin-resource-policy"),
            Some("same-origin")
        );
        assert_eq!(got.header("cache-control"), Some("private, no-store"));
        assert_eq!(
            got.header("content-disposition"),
            Some("inline; filename*=UTF-8''a.png")
        );
        assert_eq!(got.header("accept-ranges"), Some("bytes"));
        // Each header once: the guard added none of its own beside them.
        assert_eq!(
            got.head.matches("ontent-Security-Policy").count()
                + got.head.matches("ontent-security-policy").count(),
            1,
            "{}",
            got.head
        );
    }
    let pdf = server.get(&drive_url(b"doc.pdf"), owner);
    assert_eq!(pdf.header("content-type"), Some("application/pdf"));
    // A PDF is sandboxed too: Chromium's viewer draws it all the same (stage 2a notes).
    assert_eq!(
        pdf.header("content-security-policy"),
        Some("default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'self'; sandbox")
    );
    // A name with quotes, a line break and non-ASCII letters cannot break a header.
    let odd = server.get(
        &format!(
            "{}&download=1",
            drive_url("Trip \"2019\"\nX-Bad: 1; é.png".as_bytes())
        ),
        owner,
    );
    assert_eq!(odd.code, 200);
    assert_eq!(
        odd.header("content-disposition"),
        Some("attachment; filename*=UTF-8''Trip%20%222019%22%0AX-Bad%3A%201%3B%20%C3%A9.png")
    );
    assert_eq!(odd.header("x-bad"), None);

    // The guard, the other way: every other answer still gets the strict page headers, now
    // with media and frames from this server only.
    for path in ["/api/me", "/", "/api/places"] {
        let got = server.get(path, owner);
        assert_eq!(
            got.header("content-security-policy"),
            Some(tidydrive::web::PAGE_POLICY),
            "{path}"
        );
        assert!(tidydrive::web::PAGE_POLICY.contains("media-src 'self'; frame-src 'self'"));
        assert!(!tidydrive::web::PAGE_POLICY.contains("object-src"));
        assert_eq!(got.header("x-frame-options"), Some("DENY"), "{path}");
        assert_eq!(got.header("x-content-type-options"), Some("nosniff"));
    }
    // Every answer of the view route carries the file headers, refusals, the `what=1` answer,
    // a range that cannot be given and HEAD included (planning thread on 2a).
    let file_headers = |got: &Reply, what: &str| {
        assert_eq!(
            got.header("x-content-type-options"),
            Some("nosniff"),
            "{what}"
        );
        assert_eq!(
            got.header("content-security-policy"),
            Some("default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'self'; sandbox"),
            "{what}"
        );
        assert_eq!(got.header("x-frame-options"), Some("SAMEORIGIN"), "{what}");
        assert_eq!(
            got.header("cross-origin-resource-policy"),
            Some("same-origin"),
            "{what}"
        );
        assert_eq!(
            got.header("cache-control"),
            Some("private, no-store"),
            "{what}"
        );
    };
    let refused = server.get(&drive_url(b"none.png"), owner);
    assert_eq!(refused.code, 409);
    file_headers(&refused, "a refusal");
    let what = server.get(&format!("/api/view?place=archive&id=f{id}&what=1"), owner);
    assert_eq!(what.code, 200);
    file_headers(&what, "what=1");
    let past = server.get_with(
        &format!("/api/view?place=archive&id=f{id}"),
        owner,
        &[("Range", "bytes=999999-")],
    );
    assert_eq!(past.code, 416);
    file_headers(&past, "416");
    // HEAD is refused by the whole app (only GET and POST are served), before any route runs:
    // nothing is opened and no bytes or names are sent.
    let host = server.host();
    let head = server.raw(
        "HEAD",
        &format!("/api/view?place=archive&id=f{id}"),
        &[("Host", host.as_str()), ("Cookie", owner)],
        "",
    );
    assert_eq!(head.code, 405);
    assert_eq!(head.header("content-disposition"), None);
}

#[test]
fn a_changed_archive_file_waits_for_the_next_scan_and_people_see_only_their_own() {
    let png = [PNG, &noise(4, 100)].concat();
    let s = setup(|place, drive| {
        place.put("Kids/Asha/a.png", &png);
        place.put("Owner/b.png", &png);
        put_on(drive, "c.png", &png);
    });
    let (server, owner) = (&s.server, &s.owner);
    let a = file_id(&s.config, b"a.png");
    let family = server.person(owner, "Asha", "family", &["Kids/Asha"]);
    let viewer = server.person(owner, "Neha", "viewer", &["Kids"]);
    assert_eq!(
        server
            .get(&format!("/api/view?place=archive&id=f{a}"), &family)
            .code,
        200
    );
    assert_eq!(
        server
            .get(&format!("/api/view?place=archive&id=f{a}"), &viewer)
            .code,
        200
    );
    let b = file_id(&s.config, b"b.png");
    assert_eq!(
        server
            .get(&format!("/api/view?place=archive&id=f{b}"), &family)
            .code,
        409,
        "the number of a file that is not theirs answers as one that is not there"
    );
    assert_eq!(server.get(&drive_url(b"c.png"), &viewer).code, 403);
    assert_eq!(server.get(&drive_url(b"c.png"), &family).code, 200);

    // Changed after the scan: its index row no longer says what it is.
    s.place
        .put("Kids/Asha/a.png", &[PNG, &noise(5, 200)].concat());
    let got = server.get(&format!("/api/view?place=archive&id=f{a}"), owner);
    assert_eq!(got.code, 409);
    assert_eq!(
        got.json()["error"],
        "This file has changed. It shows again after the next scan."
    );
    server.scan(owner);
    assert_eq!(
        server
            .get(&format!("/api/view?place=archive&id=f{a}"), owner)
            .code,
        200
    );
}

/// Asks for a file and reads only the head of the answer, leaving the body unread so the
/// stream stays open.
fn open_stream(server: &Server, path: &str, cookie: &str) -> (TcpStream, u16) {
    let mut s = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: {}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n",
        server.host()
    )
    .unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap();
        head.push(b[0]);
    }
    let code = String::from_utf8_lossy(&head)
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (s, code)
}

#[test]
fn four_streams_at_most_one_kept_for_the_owner_and_eject_cuts_them() {
    let s = setup(|_, drive| {
        std::fs::create_dir_all(drive).unwrap();
        let f = std::fs::File::create(drive.join("big.bin")).unwrap();
        f.set_len(256 << 20).unwrap();
    });
    let (server, owner) = (&s.server, &s.owner);
    let url = format!("{}&download=1", drive_url(b"big.bin"));
    let second = server.login();
    let family = server.person(owner, "Asha", "family", &["Kids/Asha"]);

    let (a1, c) = open_stream(server, &url, owner);
    assert_eq!(c, 200);
    let (a2, c) = open_stream(server, &url, owner);
    assert_eq!(c, 200);
    let got = server.get(&url, owner);
    assert_eq!(got.code, 429, "two per login");
    assert!(got.json()["error"].as_str().unwrap().contains("Too many"));
    let (b1, c) = open_stream(server, &url, &second);
    assert_eq!(c, 200);
    assert_eq!(
        server.get(&url, &family).code,
        429,
        "the fourth is kept for the owner"
    );
    let (b2, c) = open_stream(server, &url, &second);
    assert_eq!(c, 200);
    let third = server.login();
    assert_eq!(server.get(&url, &third).code, 429, "four in all");
    // The slot is taken before anything is opened: with no slot free, even a file that is
    // not there is refused for want of a slot, never looked for.
    assert_eq!(
        server.get(&drive_url(b"none.png"), &third).code,
        429,
        "no file is opened without a slot"
    );

    // Eject cuts every stream of the drive first, then asks the helper.
    let eject = server.post(
        "/api/drives/eject",
        owner,
        r#"{"disk":"usb-Test_Model_TESTSERIAL01"}"#,
    );
    assert_eq!(eject.code, 200, "{}", String::from_utf8_lossy(&eject.body));
    assert!(
        s.helper
            .asked
            .lock()
            .unwrap()
            .iter()
            .any(|a| a["op"] == "eject")
    );
    for mut stream in [a1, a2, b1, b2] {
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let start = Instant::now();
        let mut sink = vec![0u8; 1 << 20];
        let mut got = 0usize;
        loop {
            match stream.read(&mut sink) {
                Ok(0) | Err(_) => break,
                Ok(n) => got += n,
            }
        }
        assert!(got < 256 << 20, "the stream was cut before its end");
        assert!(start.elapsed() < Duration::from_secs(20));
    }
    // Slots come back once the streams are gone.
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let got = server.get_with(&url, &third, &[("Range", "bytes=0-9")]);
        if got.code == 206 {
            break;
        }
        assert!(Instant::now() < end, "{}", got.code);
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = &s.drive;
}
