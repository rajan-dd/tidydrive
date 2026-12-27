//! A stand-in for the host's drive helper, and small helpers for the drive tests.
#![allow(dead_code)]

use super::running::Server;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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
    helper_saying_of(socket, part_path, used, "ntfs")
}

/// `helper_saying`, of a drive of this format.
pub fn helper_saying_of(
    socket: &Path,
    part_path: &Path,
    used: i64,
    fstype: &'static str,
) -> FakeHelper {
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
                            "fstype": fstype, "incomplete": false, "size": 500_105_249_280i64, "free": 400_000_000_000i64,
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

/// A Plan's ask with the files the Archive has already left out: for the tests of that way. (Asked
/// without the choice, a Plan comes with second names.)
pub fn left_out(ask: &str) -> String {
    let mut ask: Value = serde_json::from_str(ask).unwrap();
    ask["names"] = json!(false);
    ask.to_string()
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

/// One part of a drive as the helper lists it, with the made-up names of the tests.
pub fn test_part(path: &Path, state: &str, fstype: &str) -> Value {
    json!({
        "id": "sdb1", "uuid": "7E57D71E", "label": "Test Drive", "fstype": fstype,
        "size": 64_000_000_000i64, "free": 60_000_000_000i64, "used": 4_000_000_000i64,
        "state": state, "message": "", "path": path.display().to_string(), "incomplete": false,
        "can_allow_changes": state == "mounted-ro",
    })
}

/// A stand-in for the helper that lists whatever `drives` holds now, so a test can change a
/// part's state; Allow changes, Read-only and Eject only say yes and are recorded. With `opens`
/// set, Allow changes mounts the first part for changes when it is asked to, as the host's
/// helper does.
pub struct FakeDrives {
    pub opens: Arc<AtomicBool>,
    pub drives: Arc<Mutex<Value>>,
    /// The drives that were ejected and are still in their port; `reconnect` takes one off.
    pub ejected: Arc<Mutex<Vec<Value>>>,
    pub asked: Arc<Mutex<Vec<Value>>>,
}

pub fn fake_drives(socket: &Path, parts: Vec<Value>) -> FakeDrives {
    let listener = UnixListener::bind(socket).unwrap();
    let drives = Arc::new(Mutex::new(json!([{
        "id": "usb-Test_Model_TESTSERIAL01", "model": "Test Model", "vendor": "Test",
        "size": 64_000_000_000i64, "health": {"state": "good", "text": "Healthy"},
        "can_eject": true, "parts": parts,
    }])));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (list, log) = (drives.clone(), asked.clone());
    let ejected = Arc::new(Mutex::new(Vec::<Value>::new()));
    let out = ejected.clone();
    let opens = Arc::new(AtomicBool::new(false));
    let opens_now = opens.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { continue };
            let mut line = String::new();
            if BufReader::new(&conn).read_line(&mut line).is_err() {
                continue;
            }
            let Ok(req) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            log.lock().unwrap().push(req.clone());
            let answer = match req["op"].as_str() {
                Some("list") => {
                    let mut all = json!({"ok": true, "drives": list.lock().unwrap().clone()});
                    let out = out.lock().unwrap().clone();
                    // None: as a helper from before "Connect again" answers.
                    if !out.is_empty() {
                        all["ejected"] = json!(out);
                    }
                    all
                }
                Some("reconnect") => {
                    let mut out = out.lock().unwrap();
                    match out.iter().position(|e| e["id"] == req["disk"]) {
                        Some(at) if out[at]["silent"] == true => {
                            json!({"ok": false, "error": "no-answer", "message": "The drive does not answer: it switched itself off. Unplug it and plug it in again."})
                        }
                        Some(at) => {
                            out.remove(at);
                            json!({"ok": true})
                        }
                        None => json!({"ok": false, "error": "gone", "message": "Gone."}),
                    }
                }
                Some(op @ ("allow_changes" | "read_only" | "eject")) => {
                    if op == "allow_changes" && opens_now.load(Ordering::SeqCst) {
                        list.lock().unwrap()[0]["parts"][0]["state"] = json!("mounted-rw");
                    }
                    json!({"ok": true})
                }
                Some("unlock") => {
                    let mut drives = list.lock().unwrap();
                    unlocked(&mut drives[0]["parts"], &req)
                }
                // As the helper on the host answers a request it does not know (a share
                // request, before the shares step there).
                _ => json!({"ok": false, "error": "bad-op", "message": "Unknown request."}),
            };
            let mut text = answer.to_string();
            text.push('\n');
            let _ = conn.write_all(text.as_bytes());
        }
    });
    FakeDrives {
        opens,
        drives,
        ejected,
        asked,
    }
}

/// What opens the locked parts of `fake_drives`.
pub const RIGHT_PASSWORD: &str = "Made-up, \"pw\" = 'é' \\ 1";

/// The helper's answer to `unlock`: the part it names holds a volume from now on.
fn unlocked(parts: &mut Value, req: &Value) -> Value {
    let all = parts.as_array_mut().unwrap();
    let Some(at) = all.iter().position(|p| p["id"] == req["part"]) else {
        return json!({"ok": false, "error": "unknown", "message": "That drive isn't connected."});
    };
    if req["secret"] == "ask me later" {
        return json!({"ok": false, "error": "too-many-tries", "message": "Too many wrong tries. Wait 40 seconds, then try again."});
    }
    if req["secret"] == "break" {
        return json!({"ok": false, "error": "unsupported", "message": "This drive is locked in a way TidyDrive can't open."});
    }
    if req["secret"] != RIGHT_PASSWORD {
        return json!({"ok": false, "error": "wrong-password", "message": "That is not the right password. Nothing was changed."});
    }
    let mut inside = all[at].clone();
    all[at]["state"] = json!("volumes");
    all[at]["unlock"] = json!([]);
    inside["id"] = json!(format!("{}/unlocked", req["part"].as_str().unwrap()));
    inside["inside"] = req["part"].clone();
    inside["uuid"] = json!("7E57D7");
    inside["state"] = json!("mounted-ro");
    inside["fstype"] = json!("ntfs");
    inside["unlock"] = json!([]);
    inside["can_allow_changes"] = json!(false);
    all.insert(at + 1, inside);
    json!({"ok": true, "drives": []})
}

impl FakeDrives {
    /// Changes one field of the first part, and waits until the program's copy of the list
    /// (at most a second old, `drives::fresh_list`) has gone stale.
    pub fn set(&self, field: &str, value: Value) {
        {
            let mut drives = self.drives.lock().unwrap();
            let part = &mut drives[0]["parts"][0];
            part[field] = value;
            // As the helper says it: only what is open read-only, and in a Windows format.
            if field == "state" {
                let fits = matches!(
                    part["fstype"].as_str(),
                    Some("exfat" | "vfat" | "ntfs" | "ntfs3")
                );
                part["can_allow_changes"] = json!(fits && part["state"] == "mounted-ro");
            }
        }
        std::thread::sleep(Duration::from_millis(1100));
    }
}
