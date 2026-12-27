//! T8 (brief 18 section 1): one role table for every route T8 adds or opens, for the owner,
//! family, a viewer of everything and a viewer of some folders. Made-up names only (file 13).
#![allow(dead_code)]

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
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const KEY: &str = "7e57d71e_fde44e5888ba";
const PLACE: &str = "bin:7e57d71e_fde44e5888ba";

struct Bench {
    place: Place,
    drive: PathBuf,
    _helper: FakeDrives,
    server: Server,
    owner: String,
    path: PathBuf,
    port: u16,
    env: Vec<(&'static str, String)>,
}

fn up(port: u16) {
    let end = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn bench(first: &[(&'static str, String)], fill: impl Fn(&Path)) -> Bench {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 1000));
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(&drive).unwrap();
    fill(&drive);
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-rw", "exfat")]);
    let port = free_port();
    let (path, _config) = config_file(
        &place,
        "data",
        port,
        "",
        &format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            socket.display(),
            drives.display()
        ),
    );
    let env = vec![("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())];
    let mut with = env.clone();
    with.extend(first.iter().cloned());
    let server = launch(&path, port, &with);
    up(port);
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        drive,
        _helper: helper,
        server,
        owner,
        path,
        port,
        env,
    }
}

fn on_drive(rel: &str) -> Value {
    json!({"place": format!("drive:{KEY}"), "rel": hex_of(rel.as_bytes())})
}

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

impl Bench {
    fn restart_after_crash(&mut self) {
        let end = Instant::now() + Duration::from_secs(20);
        while self.server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the failpoint was not reached");
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.server.child.wait();
        self.server = launch(&self.path, self.port, &self.env);
        up(self.port);
        self.owner = self.server.login();
    }

    fn delete_plan(&self, cookie: &str, things: Vec<Value>) -> Reply {
        self.server.post(
            "/api/cleanup/plan",
            cookie,
            &json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string(),
        )
    }

    /// Plan and press a delete on the drive, and wait for its job.
    fn delete(&self, paths: &[&str]) -> Value {
        let plan = self.delete_plan(&self.owner, paths.iter().map(|p| on_drive(p)).collect());
        assert_eq!(plan.code, 200, "{}", text(&plan));
        let plan = plan.json();
        let mut run = json!({"plan": plan["id"], "confirm": plan["button"]});
        if plan["typed"] == true {
            run["typed"] = json!("MOVE");
        }
        let r = self
            .server
            .post("/api/cleanup/run", &self.owner, &run.to_string());
        assert_eq!(r.code, 200, "{}", text(&r));
        let id = r.json()["job"]
            .as_i64()
            .expect("a delete on a drive is a job");
        self.wait_job(id)
    }

    fn wait_job(&self, id: i64) -> Value {
        for _ in 0..600 {
            let j = self
                .server
                .get(&format!("/api/files/jobs/{id}"), &self.owner)
                .json();
            if matches!(j["state"].as_str(), Some("done" | "failed" | "stopped")) {
                return j;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the job did not end");
    }

    fn section(&self, cookie: &str) -> Option<Value> {
        self.server.get("/api/safebin", cookie).json()["drives"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["place"] == PLACE)
            .cloned()
    }

    fn bin(&self) -> PathBuf {
        self.drive.join(".tidydrive-safebin")
    }
}

#[test]
fn every_new_or_opened_drive_route_by_role() {
    let b = bench(&[], |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/b.jpg", b"bbbb");
    });
    b.delete(&["Cam/a.jpg"]);
    let section = b.section(&b.owner).unwrap();
    let row = section["rows"][0].clone();
    let (batch, n) = (
        row["batch"].as_str().unwrap().to_string(),
        row["n"].as_i64().unwrap(),
    );
    let family = b.server.person(&b.owner, "Asha", "family", &["Photos"]);
    let all = b.server.person(&b.owner, "Tara", "viewer", &[]);
    let some = b.server.person(&b.owner, "Neha", "viewer", &["Photos"]);
    let nf =
        json!({"action": "new_folder", "to": on_drive(""), "name": hex_of(b"Trip")}).to_string();
    let del = json!({"ask": {"kind": "things", "things": [on_drive("Cam/b.jpg")]}, "days": 30})
        .to_string();
    let back = json!({"batch": batch, "n": n, "place": PLACE}).to_string();
    let now =
        json!({"batch": batch, "n": n, "place": PLACE, "typed": "no", "mark": section["mark"]})
            .to_string();
    let empty =
        json!({"place": PLACE, "typed": "no", "shown": section["shown"], "mark": section["mark"]})
            .to_string();
    let part = json!({"part": KEY}).to_string();
    let words = format!("/api/safebin/delete-words/{batch}/{n}?place={PLACE}");
    // (route, body or GET, owner, family, viewer of everything, viewer of some folders)
    let table: Vec<(&str, Option<&str>, [u16; 4])> = vec![
        ("/api/files/plan", Some(&nf), [200, 403, 403, 403]),
        ("/api/cleanup/plan", Some(&del), [200, 403, 403, 403]),
        (&words, None, [200, 403, 403, 403]),
        ("/api/safebin/delete-now", Some(&now), [409, 403, 403, 403]),
        ("/api/safebin/empty", Some(&empty), [409, 403, 403, 403]),
        (
            "/api/safebin/delete-shown",
            Some(&now),
            [409, 403, 403, 403],
        ),
        (
            "/api/safebin/empty-shown",
            Some(&empty),
            [409, 403, 403, 403],
        ),
        ("/api/drives/read-only", Some(&part), [200, 403, 403, 403]),
        (
            "/api/drives/allow-changes",
            Some(&part),
            [200, 403, 403, 403],
        ),
        ("/api/safebin/put-back", Some(&back), [200, 403, 403, 403]),
    ];
    for (route, body, want) in table {
        // The owner last, so a change the owner makes never hides another role's answer.
        for (i, who) in [(1, &family), (2, &all), (3, &some), (0, &b.owner)] {
            let got = match body {
                Some(body) => b.server.post(route, who, body),
                None => b.server.get(route, who),
            };
            assert_eq!(got.code, want[i], "{route} as role {i}: {}", text(&got));
        }
        if route == "/api/drives/read-only" {
            // Allow changes comes next in the table; the stand-in says the drive is writable.
            b._helper.set("state", json!("mounted-rw"));
        }
    }
    assert!(b.drive.join("Cam/a.jpg").exists(), "the owner put it back");
    // The Safe Bin page: drive sections for the owner and family, none for viewers.
    b.delete(&["Cam/a.jpg"]);
    assert!(b.section(&b.owner).is_some() && b.section(&family).is_some());
    for v in [&all, &some] {
        let page = b.server.get("/api/safebin", v).json();
        assert!(
            page["drives"].as_array().is_none_or(|d| d.is_empty()),
            "{page}"
        );
    }
    // Eject: the owner and family (as before T8), never a viewer.
    for v in [&all, &some] {
        let r = b.server.post(
            "/api/drives/eject",
            v,
            &json!({"disk": "usb-Test_Model_TESTSERIAL01"}).to_string(),
        );
        assert_eq!(r.code, 403, "{}", text(&r));
    }
}

impl Bench {
    /// One file of an upload, sent with `cookie`; its answer's code.
    fn upload_as(&self, cookie: &str, job: i64, body: &[u8]) -> u16 {
        use std::io::{Read, Write};
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let host = self.server.host();
        let head = format!(
            "POST /api/files/upload?job={job}&n=0&size={}&mtime=1700000000000 HTTP/1.1\r\n\
             Connection: close\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\n\
             Cookie: {cookie}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
            body.len(),
            body.len()
        );
        s.write_all(head.as_bytes()).unwrap();
        let _ = s.write_all(body);
        let mut all = Vec::new();
        let _ = s.read_to_end(&mut all);
        let head = String::from_utf8_lossy(&all);
        head.split(' ')
            .nth(1)
            .and_then(|c| c.parse().ok())
            .unwrap_or(0)
    }

    fn row_state(&self, id: i64) -> String {
        let conn = rusqlite::Connection::open(self.place.dir.path().join("data/tidydrive.db"))
            .expect("the index");
        conn.query_row("SELECT state FROM file_jobs WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .unwrap()
    }
}

/// Security review round 1 MUST 2: the routes T8 opens for drive jobs, in the one role table:
/// pressing a drive delete Plan, pressing a copy or upload Plan to a drive, Undo of a drive's
/// History line, an upload into a drive folder, Stop of a job that waits for its drive, Eject
/// anyway, and the Drives list, for the owner, family and both kinds of viewer. Nothing a
/// refused press names changes.
#[test]
fn every_drive_job_route_by_role() {
    // The delete at the end pauses in its Safe Bin step, so its drive can go away under it.
    let b = bench(&[("TIDYDRIVE_SLOW", "drive_bin_move:3000".into())], |d| {
        put_on(d, "Cam/a.jpg", b"aaaa");
        put_on(d, "Cam/b.jpg", b"bbbb");
    });
    let family = b.server.person(&b.owner, "Asha", "family", &["Photos"]);
    let all = b.server.person(&b.owner, "Tara", "viewer", &[]);
    let some = b.server.person(&b.owner, "Neha", "viewer", &["Photos"]);
    let others = [(1, &family), (2, &all), (3, &some)];
    // To family (role 1) another person's Plan or job is one that is not there (T10); a viewer
    // is refused before that.
    let missing = |role: i32, code: u16| if role == 1 { code } else { 403 };

    // A drive delete Plan (a planned file_jobs row "drive-<id>"), pressed by each role.
    let plan = b.delete_plan(&b.owner, vec![on_drive("Cam/b.jpg")]).json();
    let id: i64 = plan["id"]
        .as_str()
        .and_then(|s| s.strip_prefix("drive-"))
        .and_then(|n| n.parse().ok())
        .expect("a drive Plan");
    let press = json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string();
    for (i, who) in others {
        let r = b.server.post("/api/cleanup/run", who, &press);
        assert_eq!(
            r.code,
            missing(i, 409),
            "cleanup/run as role {i}: {}",
            text(&r)
        );
        // One that is not there, in the same words.
        let none = json!({"plan": "drive-999999", "confirm": "", "typed": ""}).to_string();
        let none = b.server.post("/api/cleanup/run", who, &none);
        assert_eq!((none.code, text(&none)), (r.code, text(&r)), "role {i}");
        assert_eq!(b.row_state(id), "planned", "role {i}");
    }
    assert!(b.drive.join("Cam/b.jpg").exists());

    // A copy Plan from the Archive to the drive, pressed by each role.
    let copy = b
        .server
        .post(
            "/api/files/plan",
            &b.owner,
            &json!({"action": "copy", "things": [{"place": "archive", "rel": hex_of(b"Photos/a.jpg")}],
                    "to": on_drive("Cam")})
            .to_string(),
        )
        .json();
    let run = json!({"id": copy["id"], "confirm": copy["button"]}).to_string();
    for (i, who) in others {
        let r = b.server.post("/api/files/run", who, &run);
        assert_eq!(
            r.code,
            missing(i, 409),
            "files/run as role {i}: {}",
            text(&r)
        );
    }
    // An upload Plan to the drive: made by the owner only; its file sent by another is refused.
    let up = json!({"action": "upload", "to": on_drive("Cam"),
                    "files": [{"name": hex_of(b"u.jpg"), "size": 4}]})
    .to_string();
    for (i, who) in others {
        let r = b.server.post("/api/files/plan", who, &up);
        assert_eq!(r.code, 403, "upload plan as role {i}: {}", text(&r));
    }
    let p = b.server.post("/api/files/plan", &b.owner, &up).json();
    let r = b.server.post(
        "/api/files/run",
        &b.owner,
        &json!({"id": p["id"], "confirm": p["button"], "shown": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let job = p["id"].as_i64().unwrap();
    for (i, who) in others {
        let code = b.upload_as(who, job, b"uuuu");
        assert_eq!(code, missing(i, 404), "upload as role {i}");
    }
    assert!(!b.drive.join("Cam/u.jpg").exists());
    assert_eq!(b.upload_as(&b.owner, job, b"uuuu"), 200);
    b.wait_job(job);
    // Undo of the drive's History line, by each role.
    let line = b.server.get("/api/history", &b.owner).json()["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["kind"] == "uploaded")
        .cloned()
        .expect("the upload's line");
    let undo = json!({"seq": line["seq"]}).to_string();
    for (i, who) in others {
        let r = b.server.post("/api/files/undo", who, &undo);
        assert_eq!(
            r.code,
            missing(i, 409),
            "files/undo as role {i}: {}",
            text(&r)
        );
    }
    assert!(b.drive.join("Cam/u.jpg").exists());

    // The Drives list: the owner and family, and both viewers (as before T8), with no drive
    // change offered to a viewer.
    for (i, who) in [(0, &b.owner), (1, &family), (2, &all), (3, &some)] {
        let r = b.server.get("/api/drives", who);
        assert_eq!(r.code, 200, "drives as role {i}: {}", text(&r));
    }

    // A job that waits for its drive: Stop by each role, then Eject anyway.
    let owner = b.owner.clone();
    let plan = b
        .delete_plan(&owner, vec![on_drive("Cam/a.jpg"), on_drive("Cam/b.jpg")])
        .json();
    let r = b.server.post(
        "/api/cleanup/run",
        &owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let away = r.json()["job"].as_i64().unwrap();
    std::thread::sleep(Duration::from_millis(700));
    b._helper.set("state", json!("mounted-ro"));
    let end = Instant::now() + Duration::from_secs(20);
    while b.row_state(away) != "planned" {
        assert!(Instant::now() < end, "the job did not wait for its drive");
        std::thread::sleep(Duration::from_millis(100));
    }
    let stop = json!({"id": away}).to_string();
    for (i, who) in [(1, &family), (2, &all), (3, &some)] {
        let r = b.server.post("/api/files/jobs/stop", who, &stop);
        assert_eq!(
            r.code,
            missing(i, 409),
            "jobs/stop as role {i}: {}",
            text(&r)
        );
        assert_eq!(b.row_state(away), "planned", "role {i}");
    }
    let disk = json!({"disk": "usb-Test_Model_TESTSERIAL01", "anyway": true}).to_string();
    for (i, who) in [(2, &all), (3, &some)] {
        let r = b.server.post("/api/drives/eject", who, &disk);
        assert_eq!(r.code, 403, "eject anyway as role {i}: {}", text(&r));
    }
    // Family may eject (as before T8): asked, then anyway; the job keeps waiting.
    let r = b.server.post("/api/drives/eject", &family, &disk);
    assert_eq!(r.code, 200, "eject anyway as family: {}", text(&r));
    assert_eq!(b.row_state(away), "planned");
    let r = b.server.post("/api/files/jobs/stop", &owner, &stop);
    assert_eq!(r.code, 200, "{}", text(&r));
}
