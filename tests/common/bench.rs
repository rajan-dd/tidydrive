//! A server with a small Archive and one stand-in drive on made-up folders, for the tests of
//! Undo of moves and copies with a drive.
#![allow(dead_code)]

use super::drive_kit::*;
use super::running::*;
use super::safe_kit::*;
use super::{Place, noise};
use serde_json::{Value, json};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const KEY: &str = "7e57d71e_fde44e5888ba";

pub struct Bench {
    pub place: Place,
    pub drive: PathBuf,
    pub helper: FakeDrives,
    pub server: Server,
    pub owner: String,
    pub path: PathBuf,
    pub port: u16,
    pub env: Vec<(&'static str, String)>,
}

pub fn up(port: u16) {
    let end = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn bench_as(fstype: &str, first: &[(&'static str, String)], fill: impl Fn(&Path)) -> Bench {
    bench_root(fstype, "", first, fill)
}

/// A bench whose config has more lines in its `[root]` table (hidden folders, for one).
pub fn bench_root(
    fstype: &str,
    root_lines: &str,
    first: &[(&'static str, String)],
    fill: impl Fn(&Path),
) -> Bench {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 1000));
    for i in 0..8 {
        place.put(&format!("Trip/{i}.jpg"), &noise(10 + i, 3000));
    }
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    std::fs::create_dir_all(drive.join("Cam")).unwrap();
    fill(&drive);
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-rw", fstype)]);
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
    if !root_lines.is_empty() {
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("[root]\n", &format!("[root]\n{root_lines}\n"));
        std::fs::write(&path, text).unwrap();
    }
    let mut env = vec![("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())];
    env.extend(first.iter().cloned());
    let server = launch(&path, port, &env);
    up(port);
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        drive,
        helper,
        server,
        owner,
        path,
        port,
        env,
    }
}

pub fn bench(first: &[(&'static str, String)], fill: impl Fn(&Path)) -> Bench {
    bench_as("exfat", first, fill)
}

pub fn on_drive(rel: &str) -> Value {
    json!({"place": format!("drive:{KEY}"), "rel": hex_of(rel.as_bytes())})
}

pub fn in_archive(rel: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(rel.as_bytes())})
}

pub fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

impl Bench {
    pub fn plan(&self, req: Value) -> Reply {
        self.server
            .post("/api/files/plan", &self.owner, &req.to_string())
    }

    /// Plan and press; the job's id.
    pub fn start(&self, req: Value) -> i64 {
        let plan = self.plan(req);
        assert_eq!(plan.code, 200, "{}", text(&plan));
        let plan = plan.json();
        assert!(plan["problem"].as_str().unwrap_or("").is_empty(), "{plan}");
        let r = self.server.post(
            "/api/files/run",
            &self.owner,
            &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", text(&r));
        r.json()["job"].as_i64().expect("a copy is a job")
    }

    pub fn job(&self, id: i64) -> Value {
        self.server
            .get(&format!("/api/files/jobs/{id}"), &self.owner)
            .json()
    }

    pub fn wait_job(&self, id: i64, done: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..800 {
            let j = self.job(id);
            if done(&j) {
                return j;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the job did not get there: {}", self.job(id));
    }

    pub fn wait_end(&self, id: i64) -> Value {
        self.wait_job(id, |j| {
            matches!(j["state"].as_str(), Some("done" | "failed" | "stopped"))
        })
    }

    pub fn history(&self) -> Vec<Value> {
        self.server.get("/api/history", &self.owner).json()["lines"]
            .as_array()
            .unwrap()
            .clone()
    }

    /// The program has stopped at its failpoint. A test that takes the drive away at the restart
    /// waits for this first: on a slow machine the job would else find its drive gone and wait.
    pub fn crashed(&mut self) {
        let end = Instant::now() + Duration::from_secs(60);
        while self.server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the failpoint was not reached");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn restart_after_crash(&mut self) {
        self.crashed();
        let _ = self.server.child.wait();
        self.server = launch(&self.path, self.port, &self.env);
        up(self.port);
        self.owner = self.server.login();
    }
}

/// Undo of a History line, by its number.
pub fn undo(b: &Bench, seq: i64) -> Reply {
    b.server.post(
        "/api/files/undo",
        &b.owner,
        &json!({"seq": seq}).to_string(),
    )
}

/// The number of the newest History line of this kind.
pub fn line(b: &Bench, kind: &str) -> i64 {
    let lines = b.history();
    let l = lines.iter().find(|l| l["kind"] == kind);
    l.unwrap_or_else(|| panic!("no {kind} line in History"))["seq"]
        .as_i64()
        .unwrap()
}
