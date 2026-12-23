//! A stand-in for the host's helper with Windows shares (group 4 T9): its `list` carries
//! `shares` as the helper gives them (display name, state word, device number), and it answers
//! the owner-only `share_details`, `add_share`, `connect`, `disconnect` and `forget`. Each share
//! is a plain folder below a temporary shares folder (TIDYDRIVE_SHARES_ROOT), counted as a mount
//! of its own by TIDYDRIVE_FAKE_MOUNT.
#![allow(dead_code)]

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The device number of a folder as the helper says it, "major:minor".
pub fn dev_of(path: &Path) -> String {
    let dev = std::fs::metadata(path).unwrap().dev();
    format!("{}:{}", rustix::fs::major(dev), rustix::fs::minor(dev))
}

/// The place key of a share, as the program makes it.
pub fn key_of(name: &str) -> String {
    hex::encode(&blake3::hash(name.as_bytes()).as_bytes()[..8])
}

pub struct FakeShares {
    pub root: PathBuf,
    pub shares: Arc<Mutex<Vec<Value>>>,
    pub asked: Arc<Mutex<Vec<Value>>>,
    /// When true, `list` gives each share as an older helper did: with its computer, share
    /// name, user and message (what an older program passed on to everyone).
    pub old_shape: Arc<Mutex<bool>>,
}

/// One share as the fake lists it: connected, at its folder below `root`.
pub fn connected(root: &Path, name: &str) -> Value {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    json!({"name": name, "state": "connected", "dev": dev_of(&dir)})
}

/// A helper with these shares and no drive; `drives` may give drives too.
pub fn fake_shares(socket: &Path, root: &Path, shares: Vec<Value>, drives: Value) -> FakeShares {
    let listener = UnixListener::bind(socket).unwrap();
    let list = Arc::new(Mutex::new(shares));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let old_shape = Arc::new(Mutex::new(false));
    let (l, log, old, top) = (
        list.clone(),
        asked.clone(),
        old_shape.clone(),
        root.to_path_buf(),
    );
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
            let name = req["name"].as_str().unwrap_or("").to_string();
            let mut shares = l.lock().unwrap();
            let answer = match req["op"].as_str() {
                Some("list") => {
                    let shown: Vec<Value> = shares
                        .iter()
                        .map(|s| {
                            if *old.lock().unwrap() {
                                let mut s = s.clone();
                                s["host"] = json!("localhost");
                                s["share"] = json!("Backup 2019");
                                s["user"] = json!("asha");
                                s["message"] = json!("server words from localhost");
                                s["path"] =
                                    json!(format!("/srv/shares/{}", s["name"].as_str().unwrap()));
                                s
                            } else {
                                s.clone()
                            }
                        })
                        .collect();
                    json!({"ok": true, "drives": drives, "shares": shown})
                }
                Some("share_details") => json!({"ok": true, "shares": shares.iter().map(|s| {
                    let mut d = s.clone();
                    d["host"] = json!("localhost");
                    d["share"] = json!("Backup 2019");
                    d["user"] = json!("asha");
                    d["message"] = json!("");
                    d
                }).collect::<Vec<_>>()}),
                Some("add_share") => {
                    if req["password"] == "wrong" {
                        json!({"ok": false, "error": "wrong-password",
                               "message": "Wrong user name or password for this share."})
                    } else {
                        let dir = top.join(&name);
                        std::fs::create_dir_all(&dir).unwrap();
                        shares
                            .push(json!({"name": name, "state": "connected", "dev": dev_of(&dir)}));
                        json!({"ok": true, "shares": []})
                    }
                }
                Some("connect") => {
                    for s in shares.iter_mut().filter(|s| s["name"] == name.as_str()) {
                        s["state"] = json!("connected");
                        s["dev"] = json!(dev_of(&top.join(&name)));
                    }
                    json!({"ok": true, "shares": []})
                }
                Some("disconnect") => {
                    for s in shares.iter_mut().filter(|s| s["name"] == name.as_str()) {
                        s["state"] = json!("disconnected");
                        s["dev"] = Value::Null;
                    }
                    json!({"ok": true, "shares": []})
                }
                Some("forget") => {
                    shares.retain(|s| s["name"] != name.as_str());
                    json!({"ok": true, "shares": []})
                }
                Some("allow_changes" | "read_only" | "eject") => json!({"ok": true}),
                _ => json!({"ok": false, "error": "unknown", "message": "No such thing."}),
            };
            drop(shares);
            let mut text = answer.to_string();
            text.push('\n');
            let _ = conn.write_all(text.as_bytes());
        }
    });
    FakeShares {
        root: root.to_path_buf(),
        shares: list,
        asked,
        old_shape,
    }
}

impl FakeShares {
    /// Changes one field of the share `name`, and waits until the program's copy of the list
    /// (at most a second old) has gone stale.
    pub fn set(&self, name: &str, field: &str, value: Value) {
        for s in self.shares.lock().unwrap().iter_mut() {
            if s["name"] == name {
                s[field] = value.clone();
            }
        }
        std::thread::sleep(Duration::from_millis(1100));
    }

    /// The ops the helper was asked, in order.
    pub fn ops(&self) -> Vec<String> {
        self.asked
            .lock()
            .unwrap()
            .iter()
            .map(|r| r["op"].as_str().unwrap_or("").to_string())
            .collect()
    }
}
