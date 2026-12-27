//! The real program, started for a test, and a small HTTP client.
#![allow(dead_code)]

use crate::common::*;
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tidydrive::config::Config;
use tidydrive::{auth, db};

pub const PASSWORD: &str = "correct horse battery";

pub struct Server {
    pub child: Child,
    pub port: u16,
    pub log: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn free_port() -> u16 {
    // Each call in this test program gets a port no other call got, below the range the system
    // hands out for port 0 (32768 and up on Linux, which another test's client may be using):
    // the highest is 20000 + 49 * 200 + 2899 = 32699. A port is only given out
    // when it can be bound at that moment. Two tests running at once can no longer get the same
    // port between the look and the server's own bind.
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    // Test programs that run side by side can still meet (a process id differs by 50): whoever
    // runs them so gives each running one a slot of its own, 0 to 11. No two slots share a port:
    // two that did asked each other's servers, which let them in with the same password.
    let (base, ports) = match std::env::var("TIDYDRIVE_TEST_SLOT") {
        Ok(slot) => {
            let slot: u16 = slot.parse().unwrap();
            assert!(slot < 12, "TIDYDRIVE_TEST_SLOT is 0 to 11, not {slot}");
            (20_000 + slot * 1_000, 1_000)
        }
        Err(_) => (20_000 + (std::process::id() % 50) as u16 * 200, 2_900),
    };
    loop {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let port = base + n % ports;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// A config file on disk, with its own data folder.
pub fn config_file(
    place: &Place,
    data: &str,
    port: u16,
    top: &str,
    extra: &str,
) -> (PathBuf, Config) {
    let text = place
        .config_text(extra)
        .replace("/data'", &format!("/{data}'"));
    let text = format!("bind=['127.0.0.1:{port}']\n{top}\n{text}");
    let path = place.dir.path().join(format!("{data}.toml"));
    std::fs::write(&path, &text).unwrap();
    let config = Config::load(&path).unwrap();
    config.prepare_data_dir().unwrap();
    let conn = db::create(&config.db_path()).unwrap();
    if !auth::has_password(&conn).unwrap() {
        auth::set_password(&conn, PASSWORD).unwrap();
    }
    (path, config)
}

pub fn launch(config: &PathBuf, port: u16, env: &[(&str, String)]) -> Server {
    let log = config.with_extension("log");
    let file = std::fs::File::options()
        .create(true)
        .append(true)
        .open(&log)
        .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_tidydrive"));
    command
        .args(["serve", "--config"])
        .arg(config)
        .stdout(Stdio::null())
        .stderr(file);
    for (k, v) in env {
        command.env(k, v);
    }
    Server {
        child: command.spawn().unwrap(),
        port,
        log,
    }
}

pub fn serve(place: &Place, data: &str, top: &str, extra: &str) -> (Server, Config) {
    serve_env(place, data, top, extra, &[])
}

/// The same, with `env` given to the server.
pub fn serve_env(
    place: &Place,
    data: &str,
    top: &str,
    extra: &str,
    env: &[(&str, String)],
) -> (Server, Config) {
    let port = free_port();
    let (path, config) = config_file(place, data, port, top, extra);
    let server = launch(&path, port, env);
    let end = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(
            Instant::now() < end,
            "{}",
            std::fs::read_to_string(&server.log).unwrap()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    (server, config)
}

pub struct Reply {
    pub code: u16,
    pub head: String,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|l| {
            let (n, v) = l.split_once(": ")?;
            n.eq_ignore_ascii_case(name).then_some(v)
        })
    }
}

impl Server {
    pub fn raw(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Reply {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let mut text = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
        for (k, v) in headers {
            text.push_str(&format!("{k}: {v}\r\n"));
        }
        if method == "POST" {
            text.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            ));
        }
        text.push_str("\r\n");
        text.push_str(body);
        s.write_all(text.as_bytes()).unwrap();
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        let cut = all
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("an HTTP answer");
        let head = String::from_utf8_lossy(&all[..cut]).into_owned();
        let code = head.split(' ').nth(1).unwrap().parse().unwrap();
        Reply {
            code,
            head,
            body: all[cut + 4..].to_vec(),
        }
    }
    pub fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }
    pub fn get(&self, path: &str, cookie: &str) -> Reply {
        self.raw(
            "GET",
            path,
            &[("Host", &self.host()), ("Cookie", cookie)],
            "",
        )
    }
    pub fn post(&self, path: &str, cookie: &str, body: &str) -> Reply {
        let host = self.host();
        let origin = format!("http://{host}");
        self.raw(
            "POST",
            path,
            &[
                ("Host", &host),
                ("Origin", &origin),
                ("X-TidyDrive", "1"),
                ("Cookie", cookie),
            ],
            body,
        )
    }
    pub fn login(&self) -> String {
        let reply = self.post(
            "/api/login",
            "",
            &format!("{{\"password\":\"{PASSWORD}\"}}"),
        );
        assert_eq!(reply.code, 200, "{}", String::from_utf8_lossy(&reply.body));
        let set = reply.header("set-cookie").unwrap();
        assert!(
            set.contains("HttpOnly") && set.contains("SameSite=Strict"),
            "{set}"
        );
        set.split(';').next().unwrap().to_string()
    }
    pub fn wait_for(&self, cookie: &str, path: &str, done: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let value = self.get(path, cookie).json();
            if done(&value) {
                return value;
            }
            assert!(Instant::now() < end, "waited too long: {value}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    pub fn scan(&self, cookie: &str) {
        assert_eq!(self.post("/api/scan/start", cookie, "{}").code, 200);
        self.wait_for(cookie, "/api/progress", |p| p["state"] == "done");
    }
    /// A scan started right after a copy or a job (planning BL.1 point 3): the settling scan the
    /// copy asked for may still run, or begin a moment later (`/api/scan/start` answers 409
    /// "A scan is already running."). Waits, at most 30 s, while a scan runs; then starts one
    /// and asserts 200 as `scan` does. When the wait runs out it fails in words.
    pub fn scan_when_free(&self, cookie: &str) {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let p = self.get("/api/progress", cookie).json();
            if p["state"] != "running" {
                let r = self.post("/api/scan/start", cookie, "{}");
                if r.code != 409 || Instant::now() >= end {
                    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
                    break;
                }
            }
            assert!(
                Instant::now() < end,
                "a scan was still running after 30 s, so no scan could be started: {p}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        self.wait_for(cookie, "/api/progress", |p| p["state"] == "done");
    }
}

impl Server {
    /// Makes an export and gives its JSON.
    pub fn export(&self, cookie: &str) -> Value {
        assert_eq!(self.post("/api/exports/new", cookie, "{}").code, 200);
        let jobs = self.wait_for(cookie, "/api/exports", |j| {
            j[0]["state"] == "done" || j[0]["state"] == "failed"
        });
        assert_eq!(jobs[0]["state"], "done", "{jobs}");
        self.get(&format!("/api/exports/{}/json", jobs[0]["id"]), cookie)
            .json()
    }
}

impl Server {
    /// Adds a person with a role and folders, and logs them in; gives their cookie.
    pub fn person(&self, owner: &str, name: &str, role: &str, folders: &[&str]) -> String {
        let added = self.post(
            "/api/people/save",
            owner,
            &serde_json::json!({"name": name, "role": role, "folders": folders,
                "everything": role == "viewer" && folders.is_empty()})
            .to_string(),
        );
        assert_eq!(added.code, 200, "{}", String::from_utf8_lossy(&added.body));
        let id = added.json()["id"].as_i64().unwrap();
        let link = self
            .post(
                "/api/people/invite",
                owner,
                &serde_json::json!({"id": id}).to_string(),
            )
            .json();
        let token = link["link"]
            .as_str()
            .unwrap()
            .split("invite=")
            .nth(1)
            .unwrap()
            .to_string();
        let used = self.post(
            "/api/invite/use",
            "",
            &serde_json::json!({"token": token, "password": format!("{name}'s long password")})
                .to_string(),
        );
        assert_eq!(used.code, 200);
        used.header("set-cookie")
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string()
    }

    /// A GET with more headers (a Range, for one).
    pub fn get_with(&self, path: &str, cookie: &str, more: &[(&str, &str)]) -> Reply {
        let host = self.host();
        let mut headers = vec![("Host", host.as_str()), ("Cookie", cookie)];
        headers.extend_from_slice(more);
        self.raw("GET", path, &headers, "")
    }
}

/// Hex of a path's raw bytes, as the pages send it.
pub fn hex_of(path: &[u8]) -> String {
    path.iter().map(|b| format!("{b:02x}")).collect()
}

/// A server whose config has more lines in its `[root]` table (hidden prefixes, for one).
pub fn serve_root(
    place: &Place,
    root_lines: &str,
    extra: &str,
    env: &[(&str, String)],
) -> (Server, Config) {
    let port = free_port();
    let text = place
        .config_text(extra)
        .replace("[root]\n", &format!("[root]\n{root_lines}\n"));
    let text = format!("bind=['127.0.0.1:{port}']\n{text}");
    let path = place.dir.path().join("data.toml");
    std::fs::write(&path, &text).unwrap();
    let config = Config::load(&path).unwrap();
    config.prepare_data_dir().unwrap();
    let conn = db::create(&config.db_path()).unwrap();
    if !auth::has_password(&conn).unwrap() {
        auth::set_password(&conn, PASSWORD).unwrap();
    }
    let server = launch(&path, port, env);
    let end = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(
            Instant::now() < end,
            "{}",
            std::fs::read_to_string(&server.log).unwrap()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    (server, config)
}
