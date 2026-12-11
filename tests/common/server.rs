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
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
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
