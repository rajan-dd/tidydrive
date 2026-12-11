//! A stand-in for the host's drive helper, and small helpers for the drive tests.
#![allow(dead_code)]

use super::running::Server;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A stand-in for the host's drive helper: one drive, and a record of what it was asked.
pub struct FakeHelper {
    pub asked: Arc<Mutex<Vec<Value>>>,
}

pub fn fake_helper(socket: &Path, part_path: &Path) -> FakeHelper {
    helper_saying(socket, part_path, 100_105_249_280)
}

/// The same, saying the drive holds `used` bytes.
pub fn helper_saying(socket: &Path, part_path: &Path, used: i64) -> FakeHelper {
    let listener = UnixListener::bind(socket).unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::new(Mutex::new("mounted-ro".to_string()));
    let part_path = part_path.display().to_string();
    let log = asked.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { continue };
            let mut line = String::new();
            BufReader::new(&conn).read_line(&mut line).unwrap();
            let req: Value = serde_json::from_str(line.trim()).unwrap();
            log.lock().unwrap().push(req.clone());
            let answer = match req["op"].as_str() {
                Some("list") => {
                    let st = state.lock().unwrap().clone();
                    json!({"ok": true, "drives": [{
                        "id": "usb-Seagate_1", "model": "Momentus", "vendor": "Seagate",
                        "size": 500_107_862_016i64,
                        "health": {"state": "good", "text": "Healthy · 0 damaged sectors"},
                        "can_eject": true,
                        "parts": [{
                            "id": "sdb1", "uuid": "7E57D71E7E57D71E", "label": "Old Drive",
                            "fstype": "ntfs", "size": 500_105_249_280i64, "free": 400_000_000_000i64,
                            "used": used, "state": st, "message": "",
                            "path": part_path, "can_allow_changes": st == "mounted-ro",
                        }],
                    }]})
                }
                Some("allow_changes") => {
                    *state.lock().unwrap() = "mounted-rw".into();
                    json!({"ok": true})
                }
                Some("read_only") => {
                    *state.lock().unwrap() = "mounted-ro".into();
                    json!({"ok": true})
                }
                Some("eject") => json!({"ok": true}),
                _ => json!({"ok": false, "error": "unknown", "message": "No such thing."}),
            };
            let mut text = answer.to_string();
            text.push('\n');
            let _ = conn.write_all(text.as_bytes());
        }
    });
    FakeHelper { asked }
}

pub fn put_on(drive: &Path, rel: &str, content: &[u8]) {
    let p = drive.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// Every file below a folder with its content, to see that nothing changed.
pub fn files_below(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                todo.push(e.path());
            } else {
                out.push((e.path(), std::fs::read(e.path()).unwrap()));
            }
        }
    }
    out.sort();
    out
}

pub fn part_of(list: &Value) -> Value {
    list["drives"][0]["parts"][0].clone()
}

pub fn wait_scan(server: &Server, cookie: &str) -> Value {
    for _ in 0..600 {
        let scan = part_of(&server.get("/api/drives", cookie).json())["scan"].clone();
        if matches!(scan["state"].as_str(), Some("done" | "failed" | "stopped")) {
            return scan;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the drive scan did not end");
}

pub fn wait_copy(server: &Server, cookie: &str, id: i64) -> Value {
    for _ in 0..600 {
        let job = server.get(&format!("/api/drives/copy/{id}"), cookie).json();
        if matches!(job["state"].as_str(), Some("done" | "failed" | "stopped")) {
            return job;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("Copy to Archive did not end");
}
