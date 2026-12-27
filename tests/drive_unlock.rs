//! Unlocking a locked drive (LUKS, BitLocker): the owner's route, and that the password goes to
//! the helper and nowhere else. The helper is a stand-in; made-up names only (file 13).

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
use std::path::{Path, PathBuf};

const URL: &str = "/api/drives/unlock";
/// A piece of every password typed here (`RIGHT_PASSWORD` has it too).
const MARKER: &str = "Made-up";

struct Bench {
    place: Place,
    helper: FakeDrives,
    server: Server,
    owner: String,
}

fn locked(id: &str, path: &Path) -> Value {
    let mut p = test_part(path, "needs-password", "BitLocker");
    p["id"] = json!(id);
    p["label"] = json!("");
    p["path"] = Value::Null;
    p["can_allow_changes"] = json!(false);
    p["unlock"] = json!(["password", "recovery-key"]);
    p
}

fn bench(ids: &[&str]) -> Bench {
    let place = Place::new();
    place.put("Kids/a.png", &noise(1, 3000));
    let drive = place.dir.path().join("drives/Files");
    put_on(&drive, "Cam/a.jpg", b"aaaa");
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, ids.iter().map(|i| locked(i, &drive)).collect());
    let (server, _) = serve(
        &place,
        "data",
        "",
        &format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            socket.display(),
            place.dir.path().join("drives").display()
        ),
    );
    let owner = server.login();
    Bench {
        place,
        helper,
        server,
        owner,
    }
}

impl Bench {
    fn unlock(&self, cookie: &str, part: &str, secret: &str) -> Reply {
        let body = json!({"part": part, "kind": "password", "secret": secret});
        self.server.post(URL, cookie, &body.to_string())
    }

    fn asked(&self) -> Vec<Value> {
        let all = self.helper.asked.lock().unwrap();
        all.iter()
            .filter(|r| r["op"] == "unlock")
            .cloned()
            .collect()
    }
}

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

#[test]
fn only_the_owner_unlocks() {
    let b = bench(&["sdb1"]);
    let family = b.server.person(&b.owner, "Asha", "family", &["Kids"]);
    let viewer = b.server.person(&b.owner, "Tara", "viewer", &[]);
    for cookie in [&family, &viewer] {
        assert_eq!(b.unlock(cookie, "sdb1", RIGHT_PASSWORD).code, 403);
    }
    assert_eq!(b.unlock("", "sdb1", RIGHT_PASSWORD).code, 401);
    // Not without the header every change needs (a form on another site cannot set it).
    let body = json!({"part": "sdb1", "kind": "password", "secret": RIGHT_PASSWORD}).to_string();
    let bare = b.server.raw(
        "POST",
        URL,
        &[("Cookie", &b.owner), ("Content-Type", "application/json")],
        &body,
    );
    assert!(bare.code >= 400, "{}", bare.code);
    assert_eq!(b.asked(), Vec::<Value>::new());
}

#[test]
fn a_right_password_opens_it_and_is_kept_nowhere() {
    let b = bench(&["sdb1"]);
    // A wrong one first: an answer, so the dialog can ask again; it does not repeat what was typed.
    let r = b.unlock(&b.owner, "sdb1", "Made-up wrong");
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(
        r.json(),
        json!({"ok": false, "error": "wrong-password", "text": "That is not the right password. Nothing was changed."})
    );
    let r = b.unlock(&b.owner, "sdb1", RIGHT_PASSWORD);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(
        r.json(),
        json!({"ok": true, "text": "USB drive was unlocked, read-only."})
    );
    let sent = b.asked();
    assert_eq!(sent.len(), 2);
    assert_eq!(
        sent[1],
        json!({"op": "unlock", "part": "sdb1", "kind": "password", "secret": RIGHT_PASSWORD})
    );
    // The list is asked again at once and shows what is inside.
    let list = b.server.get("/api/drives", &b.owner).json();
    let parts = list["drives"][0]["parts"].as_array().unwrap();
    assert_eq!(parts[0]["state"], "volumes");
    assert_eq!(parts[1]["inside"], "sdb1");
    // A second press: said plainly, and the helper is not asked.
    let r = b.unlock(&b.owner, "sdb1", RIGHT_PASSWORD);
    assert_eq!(r.code, 409, "{}", text(&r));
    assert_eq!(b.asked().len(), 2);
    // Bodies that cannot be read: fixed words.
    for body in [
        format!("{{\"part\":\"sdb1\",\"kind\":\"password\",\"secret\":\"{MARKER}\""),
        format!("{{\"part\":\"sdb1\",\"kind\":\"{MARKER}\",\"secret\":\"{MARKER}\"}}"),
        format!("{{\"part\":\"sdb1\",\"kind\":\"password\",\"secret\":\"x\",\"{MARKER}\":1}}"),
        format!("{{\"part\":\"sdb1\",\"kind\":\"password\",\"secret\":[\"{MARKER}\"]}}"),
        "{\"part\":\"sdb1\",\"kind\":\"password\",\"secret\":\"\"}".into(),
    ] {
        let r = b.server.post(URL, &b.owner, &body);
        assert_eq!(r.code, 400, "{body}");
        assert!(!text(&r).contains(MARKER), "{}", text(&r));
    }
    let long = json!({"part": "sdb1", "kind": "password", "secret": MARKER.repeat(2000)});
    let r = b.server.post(URL, &b.owner, &long.to_string());
    assert_eq!(r.code, 413);
    assert!(!text(&r).contains(MARKER));
    // Nowhere on disk (database, its journal, History, logs), nor in the process list.
    let has = |bytes: &[u8]| bytes.windows(MARKER.len()).any(|w| w == MARKER.as_bytes());
    let files = all_files(b.place.dir.path());
    assert!(files.len() > 3);
    for f in files {
        assert!(
            !has(&std::fs::read(&f).unwrap_or_default()),
            "the password is in {}",
            f.display()
        );
    }
    for what in ["cmdline", "environ"] {
        let p = format!("/proc/{}/{what}", b.server.child.id());
        assert!(!has(&std::fs::read(p).unwrap()), "{what}");
    }
    let history = b.server.get("/api/history", &b.owner).json().to_string();
    assert_eq!(history.matches("was unlocked, read-only").count(), 1);
    assert!(!history.contains(MARKER) && !history.contains("not the right password"));
}

#[test]
fn other_answers_of_the_helper() {
    let b = bench(&["sdb1"]);
    let r = b.unlock(&b.owner, "sdb1", "ask me later");
    assert_eq!(
        (r.code, r.json()["error"].as_str()),
        (200, Some("too-many-tries"))
    );
    let r = b.unlock(&b.owner, "sdb1", "break");
    assert_eq!(r.code, 409);
    assert!(text(&r).contains("can't open"));
    assert_eq!(b.unlock(&b.owner, "sdx1", "x").code, 409);
    assert_eq!(b.unlock(&b.owner, "share:abc", "x").code, 409);
}

/// Two copies of one drive: its key fits both, the helper's own id names one.
#[test]
fn a_copy_of_a_drive_is_unlocked_by_its_id() {
    let b = bench(&["sdb-S1/sdb1", "sdc-S1/sdc1"]);
    let list = b.server.get("/api/drives", &b.owner).json();
    let key = list["drives"][0]["parts"][0]["key"].as_str().unwrap();
    assert_eq!(b.unlock(&b.owner, key, RIGHT_PASSWORD).code, 409);
    let r = b.unlock(&b.owner, "sdc-S1/sdc1", RIGHT_PASSWORD);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(b.asked().len(), 1);
    assert_eq!(b.asked()[0]["part"], "sdc-S1/sdc1");
}

fn all_files(top: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut todo = vec![top.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => todo.push(e.path()),
                Ok(t) if t.is_file() => out.push(e.path()),
                _ => {}
            }
        }
    }
    out
}
