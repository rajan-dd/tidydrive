//! BIN-5: a copy back from a restore point that is cut leaves no half file under the file's real
//! name, and the next start takes away the part that was written, and only that.

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod running;

use common::*;
use fix::*;
use running::*;
use serde_json::json;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const POINT: &str = "tidydrive-20260601-101010";
const SIZE: usize = 300_000_000;

struct Bench {
    place: Place,
    config: tidydrive::config::Config,
    path: PathBuf,
    port: u16,
}

/// A restore point holds Photos/n.jpg; the Archive does not have it any more.
fn bench(size: usize) -> Bench {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    let snap = place.root().join(".zfs/snapshot").join(POINT);
    std::fs::create_dir_all(snap.join("Photos")).unwrap();
    std::fs::write(snap.join("Photos/n.jpg"), vec![7u8; size]).unwrap();
    let port = free_port();
    let (path, config) = config_file(&place, "data", port, "", &safety_extra(""));
    Bench {
        place,
        config,
        path,
        port,
    }
}

impl Bench {
    fn start(&self, env: &[(&str, String)]) -> (Server, String) {
        let server = launch(&self.path, self.port, env);
        let end = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", self.port)).is_err() {
            assert!(Instant::now() < end, "it did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        let owner = server.login();
        (server, owner)
    }

    /// Presses "Copy back" and lets `cut` end the program meanwhile.
    fn copy_back(&self, server: &mut Server, owner: &str, cut: impl FnOnce(u32)) {
        let pid = server.child.id();
        let body = json!({"p": hex_of(b"Photos/n.jpg")}).to_string();
        std::thread::scope(|s| {
            s.spawn(|| ask(self.port, owner, &body));
            cut(pid);
        });
        let end = Instant::now() + Duration::from_secs(20);
        while server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the program did not end");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The names in Photos, TidyDrive's own too, with their sizes.
    fn photos(&self) -> Vec<(String, u64)> {
        let mut out: Vec<_> = std::fs::read_dir(self.place.root().join("Photos"))
            .unwrap()
            .flatten()
            .map(|e| {
                let name = e.file_name().into_string().unwrap();
                (name, e.metadata().map_or(0, |m| m.len()))
            })
            .collect();
        out.sort();
        out
    }
}

/// The request alone: no answer comes when the program is ended.
fn ask(port: u16, cookie: &str, body: &str) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(s, "POST /api/restore-points/{POINT}/copy-back HTTP/1.1\r\nConnection: close\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nX-TidyDrive: 1\r\nCookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    let _ = s.read_to_end(&mut Vec::new());
}

#[test]
fn a_copy_back_that_was_cut_leaves_no_half_file() {
    let b = bench(SIZE);
    let (mut server, owner) = b.start(&[]);
    b.copy_back(&mut server, &owner, |pid| {
        let end = Instant::now() + Duration::from_secs(30);
        while !b.photos().iter().any(|(n, len)| n != "a.jpg" && *len > 0) {
            assert!(
                Instant::now() < end,
                "NOT RUN: it was not seen being written"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let pid = pid.to_string();
        let kill = std::process::Command::new("kill")
            .args(["-9", &pid])
            .status();
        assert!(kill.unwrap().success());
    });
    assert!(
        !b.photos().iter().any(|(n, _)| n == "n.jpg"),
        "a half file has the real name: {:?}",
        b.photos()
    );
    let (_server, _) = b.start(&[]);
    assert_eq!(b.photos(), [("a.jpg".to_string(), 3000)]);
    let told = history_texts(&b.config);
    assert!(
        told.iter()
            .any(|t| t.starts_with("Photos/n.jpg was being copied back from restore point")),
        "{told:?}"
    );
}

/// Somebody put another file at the part-file's name: that is not taken away.
#[test]
fn another_file_at_the_part_files_name_stays() {
    let b = bench(5000);
    let (mut server, owner) = b.start(&[("TIDYDRIVE_FAILPOINT", "copy_half_made:1".into())]);
    b.copy_back(&mut server, &owner, |_| {});
    let part = b.photos()[0].0.clone();
    assert!(part.starts_with(".tidydrive-part-"), "{part}");
    let part = b.place.root().join("Photos").join(part);
    std::fs::rename(&part, b.place.root().join("Photos/notes.txt")).unwrap();
    std::fs::write(&part, b"another").unwrap();
    let (_server, _) = b.start(&[]);
    assert_eq!(std::fs::read(&part).unwrap(), b"another");
}

/// The program ends when the copy has its name and before History has its line: the next start
/// writes the line, once.
#[test]
fn a_copy_back_cut_after_its_naming_gets_its_history_line() {
    let b = bench(5000);
    let (mut server, owner) = b.start(&[("TIDYDRIVE_FAILPOINT", "copy_back_done:1".into())]);
    b.copy_back(&mut server, &owner, |_| {});
    for _ in 0..2 {
        let (mut server, _) = b.start(&[]);
        server.child.kill().unwrap();
        server.child.wait().unwrap();
        let want = ("n.jpg".to_string(), 5000);
        assert_eq!(b.photos(), [("a.jpg".to_string(), 3000), want]);
        let told = history_texts(&b.config);
        let lines = told
            .iter()
            .filter(|t| t.starts_with("Copied Photos/n.jpg back from restore point"));
        assert_eq!(lines.count(), 1, "{told:?}");
    }
}

/// An attribute of the file that could not go along is said, by the answer and, after a stop, by
/// the start that writes the line.
#[test]
fn a_copy_back_without_an_attribute_says_so() {
    for stop in ["", "copy_back_done:1"] {
        let b = bench(5000);
        let point = b.place.root().join(".zfs/snapshot").join(POINT);
        set_xattr(&point.join("Photos/n.jpg"), "user.DOSATTRIB", b"0x2");
        let (mut server, owner) = b.start(&[
            ("TIDYDRIVE_FAILPOINT", stop.into()),
            ("TIDYDRIVE_FAILSTEP", "copy_detail:1".into()),
        ]);
        if stop.is_empty() {
            let body = json!({"p": hex_of(b"Photos/n.jpg")}).to_string();
            let path = format!("/api/restore-points/{POINT}/copy-back");
            let r = server.post(&path, &owner, &body);
            let said = String::from_utf8_lossy(&r.body).into_owned();
            assert!(r.code == 200 && said.contains("attributes"), "{said}");
        } else {
            b.copy_back(&mut server, &owner, |_| {});
            let _ = b.start(&[]);
        }
        assert_eq!(b.photos()[1], ("n.jpg".to_string(), 5000));
        let told = history_texts(&b.config);
        let said = (told.iter())
            .find(|t| t.starts_with("Copied Photos/n.jpg back"))
            .unwrap();
        assert!(said.contains("could not go along"), "{told:?}");
    }
}
