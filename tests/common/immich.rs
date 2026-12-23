//! A stand-in for Immich v4.0.0 (T15, ROUTE-PLAN-IMMICH section 7): a `std::net::TcpListener`
//! on 127.0.0.1 at a free port, in its own thread, as the fake drive helper is. It answers by
//! method and path with JSON made of v4.0.0's own field names only, in the ways a test sets,
//! and keeps the head of every request it gets. Made-up names only (file 13): the test key, the
//! address 127.0.0.1, Immich's folder `/mnt/archive`, the album "To delete" and asset ids
//! `7e57d71e-0000-4000-8000-00000000000n`.
#![allow(dead_code)]

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The made-up key of file 13, the only one any test uses.
pub const KEY: &str = "TESTKEY-7E57D71E-not-a-real-key";
/// Immich's own folder for the Archive (file 13).
pub const FOLDER: &str = "/mnt/archive";
pub const ALBUM: &str = "To delete";
pub const ALBUM_ID: &str = "7e57d71e-0000-4000-8000-000000999999";

/// A made-up asset id of file 13's form.
pub fn asset_id(n: usize) -> String {
    format!("7e57d71e-0000-4000-8000-{n:012}")
}

/// One request as the fake got it.
#[derive(Debug, Clone)]
pub struct Head {
    pub method: String,
    /// The path with its query, as sent.
    pub path: String,
    /// The value of `x-api-key`, when sent.
    pub key: Option<String>,
    pub body: String,
}

/// One item of the album.
#[derive(Debug, Clone)]
pub struct Asset {
    pub id: String,
    /// `originalPath`; None leaves the field out.
    pub path: Option<String>,
    pub name: String,
    /// `exifInfo.fileSizeInByte`; None sends null.
    pub size: Option<i64>,
    /// `fileModifiedAt`, as Immich writes it (UTC, milliseconds).
    pub modified: String,
    pub trashed: bool,
}

/// A fault the fake shows on the requests whose path starts with `on` (all when "").
#[derive(Debug, Clone)]
pub enum Fault {
    /// Answers after this long.
    Slow(Duration),
    /// Takes the request and never answers.
    Silent,
    Status(u16),
    /// A 302 to this port on 127.0.0.1.
    Redirect(u16),
    NotJson,
    /// A body over 32 MiB (chunked, with no length, when `Says::chunked`).
    Huge,
    /// A 200 of about 31 MiB of a dense list: on the search, items that are zeros; on the key,
    /// permissions that are empty names; on the albums, a list of zeros.
    Dense,
    /// A 200 of about 31 MiB of a huge list of small, well-formed items: search items, one-letter
    /// permissions of the key, or albums (none named "To delete").
    Many,
}

/// What the fake says. The default is a healthy Immich 4.0.0 with an empty album.
#[derive(Debug, Clone)]
pub struct Says {
    pub version: (u32, u32, u32),
    pub perms: Vec<String>,
    /// How many albums named "To delete".
    pub albums: usize,
    /// `assetCount`; the number of items when None.
    pub count: Option<i64>,
    pub items: Vec<Asset>,
    /// Items per search page (Immich's own `size` is 1000; a test may page smaller).
    pub per: usize,
    /// Each page starts again with the last item of the page before.
    pub repeats: bool,
    /// Bodies go chunked (no Content-Length).
    pub chunked: bool,
    /// A field left out of every item (one the v4 spec makes required, for a wrong answer).
    pub drop: Option<String>,
    pub fault: Option<(String, Fault)>,
}

impl Default for Says {
    fn default() -> Self {
        Says {
            version: (4, 0, 0),
            perms: vec!["album.read".into(), "asset.read".into()],
            albums: 1,
            count: None,
            items: Vec::new(),
            per: 1000,
            repeats: false,
            chunked: false,
            drop: None,
            fault: None,
        }
    }
}

pub struct FakeImmich {
    pub port: u16,
    pub asked: Arc<Mutex<Vec<Head>>>,
    pub says: Arc<Mutex<Says>>,
}

impl FakeImmich {
    /// The address as the owner enters it.
    pub fn address(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    pub fn heads(&self) -> Vec<Head> {
        self.asked.lock().unwrap().clone()
    }
    pub fn forget_heads(&self) {
        self.asked.lock().unwrap().clear();
    }
    pub fn set(&self, change: impl FnOnce(&mut Says)) {
        change(&mut self.says.lock().unwrap());
    }
}

/// Binds a free port of its own; a port that is taken is never used (planning BW.2).
pub fn fake_immich(says: Says) -> FakeImmich {
    let listener = (0..200)
        .find_map(|_| TcpListener::bind(("127.0.0.1", super::running::free_port())).ok())
        .expect("a free port for the fake Immich");
    let port = listener.local_addr().unwrap().port();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let says = Arc::new(Mutex::new(says));
    let (log, state) = (asked.clone(), says.clone());
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(conn) = conn else { continue };
            let (log, state) = (log.clone(), state.clone());
            std::thread::spawn(move || {
                let _ = answer(conn, &log, &state);
            });
        }
    });
    FakeImmich { port, asked, says }
}

fn answer(conn: TcpStream, log: &Mutex<Vec<Head>>, state: &Mutex<Says>) -> std::io::Result<()> {
    conn.set_read_timeout(Some(Duration::from_secs(60)))?;
    let mut reader = BufReader::new(conn.try_clone()?);
    let mut first = String::new();
    reader.read_line(&mut first)?;
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    let (mut key, mut length) = (None, 0usize);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let value = value.trim();
            match name.to_ascii_lowercase().as_str() {
                "x-api-key" => key = Some(value.to_string()),
                "content-length" => length = value.parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    let mut body = vec![0u8; length.min(1 << 20)];
    reader.read_exact(&mut body)?;
    let body = String::from_utf8_lossy(&body).into_owned();
    log.lock().unwrap().push(Head {
        method: method.clone(),
        path: path.clone(),
        key: key.clone(),
        body: body.clone(),
    });
    let says = state.lock().unwrap().clone();
    let mut conn = conn;
    if let Some((on, fault)) = &says.fault
        && path.starts_with(on.as_str())
    {
        match fault {
            Fault::Slow(d) => std::thread::sleep(*d),
            Fault::Silent => {
                std::thread::sleep(Duration::from_secs(600));
                return Ok(());
            }
            Fault::Status(code) => {
                return send(
                    &mut conn,
                    *code,
                    "application/json",
                    b"{\"message\":\"Made-up fault\"}",
                    false,
                );
            }
            Fault::Redirect(to) => {
                let head = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{to}{path}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                return conn.write_all(head.as_bytes());
            }
            Fault::NotJson => {
                return send(
                    &mut conn,
                    200,
                    "text/html",
                    b"<html>Made-up page</html>",
                    false,
                );
            }
            Fault::Huge if says.chunked => {
                let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                conn.write_all(head.as_bytes())?;
                let block = vec![b' '; 1 << 20];
                for _ in 0..33 {
                    conn.write_all(format!("{:x}\r\n", block.len()).as_bytes())?;
                    conn.write_all(&block)?;
                    conn.write_all(b"\r\n")?;
                }
                return conn.write_all(b"0\r\n\r\n");
            }
            Fault::Dense | Fault::Many => {
                let dense = matches!(fault, Fault::Dense);
                let (open, unit, close): (&[u8], Vec<u8>, &[u8]) = if path
                    .starts_with("/api/api-keys/me")
                {
                    (
                        b"{\"permissions\":[",
                        if dense {
                            b"\"\",".to_vec()
                        } else {
                            b"\"a\",".to_vec()
                        },
                        b"\"a\"]}",
                    )
                } else if path.starts_with("/api/albums") {
                    if dense {
                        (b"[", b"0,".to_vec(), b"0]")
                    } else {
                        (
                            b"[",
                            b"{\"id\":\"a\",\"albumName\":\"b\",\"assetCount\":0},".to_vec(),
                            b"{\"id\":\"a\",\"albumName\":\"b\",\"assetCount\":0}]",
                        )
                    }
                } else if dense {
                    (
                        b"{\"assets\":{\"items\":[",
                        b"0,".to_vec(),
                        b"0],\"nextCursor\":null}}",
                    )
                } else {
                    let one = format!(
                        "{{\"id\":\"{}\",\"originalFileName\":\"a.jpg\",\"isTrashed\":false,\"isOffline\":false,\"fileModifiedAt\":\"2017-07-14T02:40:00.000Z\",\"type\":\"IMAGE\",\"visibility\":\"timeline\"}},",
                        asset_id(1)
                    );
                    (
                        b"{\"assets\":{\"items\":[",
                        one.into_bytes(),
                        b"0],\"nextCursor\":null}}",
                    )
                };
                let n = (31usize << 20) / unit.len();
                let size = open.len() + n * unit.len() + close.len();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n"
                );
                conn.write_all(head.as_bytes())?;
                conn.write_all(open)?;
                let block: Vec<u8> = unit
                    .iter()
                    .copied()
                    .cycle()
                    .take(unit.len() * (65536 / unit.len()).max(1))
                    .collect();
                let per = block.len() / unit.len();
                let mut left = n;
                while left >= per {
                    conn.write_all(&block)?;
                    left -= per;
                }
                for _ in 0..left {
                    conn.write_all(&unit)?;
                }
                return conn.write_all(close);
            }
            Fault::Huge => {
                let size: usize = 33 << 20;
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n"
                );
                conn.write_all(head.as_bytes())?;
                conn.write_all(b"[")?;
                let block = vec![b' '; 1 << 20];
                for _ in 0..33 {
                    conn.write_all(&block)?;
                }
                return Ok(());
            }
        }
    }
    let ours = key.as_deref() == Some(KEY);
    let value: Value = match (method.as_str(), path.as_str()) {
        ("GET", "/api/server/version") => {
            let (major, minor, patch) = says.version;
            json!({"major": major, "minor": minor, "patch": patch, "prerelease": null, "featureLevel": 1})
        }
        _ if !ours => {
            return send(
                &mut conn,
                401,
                "application/json",
                b"{\"message\":\"Invalid API key\"}",
                false,
            );
        }
        ("GET", "/api/api-keys/me") => json!({
            "id": asset_id(900), "name": "Made-up key", "permissions": says.perms,
            "createdAt": "2026-12-01T00:00:00.000Z", "updatedAt": "2026-12-01T00:00:00.000Z",
        }),
        ("GET", p) if p.starts_with("/api/albums?") => {
            let count = says.count.unwrap_or(says.items.len() as i64);
            let one = |n: usize| {
                json!({"id": if n == 0 { ALBUM_ID.to_string() } else { asset_id(990 + n) },
                       "albumName": ALBUM, "assetCount": count, "shared": false})
            };
            Value::Array((0..says.albums).map(one).collect())
        }
        ("POST", "/api/search/metadata") => {
            let ask: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let start: usize = ask["cursor"]
                .as_str()
                .and_then(|c| c.strip_prefix('c'))
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let per = says.per.max(1);
            let from = if says.repeats && start > 0 {
                start - 1
            } else {
                start
            };
            let end = (start + per).min(says.items.len());
            let mut page: Vec<Value> = says.items[from.min(end)..end]
                .iter()
                .map(asset_json)
                .collect();
            if let Some(field) = &says.drop {
                for item in &mut page {
                    item.as_object_mut().unwrap().remove(field);
                }
            }
            let next = (end < says.items.len()).then(|| format!("c{end}"));
            json!({"assets": {"items": page, "count": end - from.min(end), "total": says.items.len(),
                              "nextCursor": next, "nextPage": null, "facets": []}})
        }
        _ => {
            return send(
                &mut conn,
                404,
                "application/json",
                b"{\"message\":\"Not found\"}",
                false,
            );
        }
    };
    let text = value.to_string();
    send(
        &mut conn,
        200,
        "application/json; charset=utf-8",
        text.as_bytes(),
        says.chunked,
    )
}

fn send(
    conn: &mut TcpStream,
    code: u16,
    kind: &str,
    body: &[u8],
    chunked: bool,
) -> std::io::Result<()> {
    let head = if chunked {
        format!(
            "HTTP/1.1 {code} X\r\nContent-Type: {kind}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        )
    } else {
        format!(
            "HTTP/1.1 {code} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
    };
    conn.write_all(head.as_bytes())?;
    if chunked {
        for part in body.chunks(700) {
            conn.write_all(format!("{:x}\r\n", part.len()).as_bytes())?;
            conn.write_all(part)?;
            conn.write_all(b"\r\n")?;
        }
        conn.write_all(b"0\r\n\r\n")?;
    } else {
        conn.write_all(body)?;
    }
    conn.flush()
}

fn asset_json(a: &Asset) -> Value {
    let mut v = json!({
        "id": a.id, "originalFileName": a.name, "isTrashed": a.trashed, "isOffline": false,
        "fileModifiedAt": a.modified, "fileCreatedAt": a.modified, "localDateTime": a.modified,
        "type": "IMAGE", "visibility": "timeline", "ownerId": asset_id(900),
        "checksum": "bWFkZS11cA==", "isFavorite": false, "isArchived": false,
        "duration": "0:00:00.00000", "hasMetadata": true, "updatedAt": a.modified,
        "exifInfo": {"fileSizeInByte": a.size},
    });
    if let Some(p) = &a.path {
        v["originalPath"] = json!(p);
    }
    v
}

/// An item for a file of the test's Archive, with its real size and time, as Immich would
/// show it; `n` makes its id.
pub fn asset_of(root: &Path, rel: &str, n: usize) -> Asset {
    let meta = std::fs::symlink_metadata(root.join(rel)).unwrap();
    Asset {
        id: asset_id(n),
        path: Some(format!("{FOLDER}/{rel}")),
        name: rel.rsplit('/').next().unwrap().to_string(),
        size: Some(meta.size() as i64),
        modified: utc_ms(meta.mtime(), meta.mtime_nsec()),
        trashed: false,
    }
}

/// An item whose path is given as is (it need not be a file of the Archive).
pub fn asset_at(path: &str, n: usize) -> Asset {
    Asset {
        id: asset_id(n),
        path: Some(path.to_string()),
        name: path.rsplit('/').next().unwrap_or("").to_string(),
        size: None,
        modified: "2017-07-14T02:40:00.000Z".into(),
        trashed: false,
    }
}

/// UTC time as Immich writes it: 2017-07-14T02:40:00.000Z.
pub fn utc_ms(secs: i64, nanos: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60,
        nanos / 1_000_000
    )
}

/// What every test checks after a request: the fake saw only reads, each with the key but
/// the version, which needs none.
pub fn only_reads(fake: &FakeImmich) {
    for h in fake.heads() {
        let read = (h.method == "GET"
            && (h.path == "/api/server/version"
                || h.path == "/api/api-keys/me"
                || h.path == "/api/albums?name=To%20delete"))
            || (h.method == "POST" && h.path == "/api/search/metadata");
        assert!(read, "the fake Immich was asked {} {}", h.method, h.path);
        if h.path != "/api/server/version" {
            assert_eq!(h.key.as_deref(), Some(KEY), "{} {}", h.method, h.path);
        }
    }
}

/// The test's server, with the owner logged in and a first scan done. `root_lines` go into the
/// config's `[root]` table (hidden prefixes, for one).
pub fn owner_server(
    place: &crate::common::Place,
    root_lines: &str,
) -> (super::running::Server, String) {
    let (server, _config) = super::running::serve_root(
        place,
        root_lines,
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    (server, owner)
}

/// Saves the fake's address, Immich's folder and the test key, as the owner does on the page.
pub fn save(server: &super::running::Server, owner: &str, fake: &FakeImmich) {
    let r = server.post(
        "/api/immich/settings",
        owner,
        &json!({"address": fake.address(), "archiveFolder": FOLDER, "key": KEY}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
}

/// The words of a refusal.
pub fn error_of(r: &super::running::Reply) -> String {
    serde_json::from_slice::<Value>(&r.body)
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_string))
        .unwrap_or_else(|| {
            format!(
                "(no words; {} {})",
                r.code,
                String::from_utf8_lossy(&r.body)
            )
        })
}

/// The list as the owner reads it; asserts a 200.
pub fn list(server: &super::running::Server, owner: &str) -> Value {
    let r = server.post("/api/immich/list", owner, "{}");
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()
}

/// The refusal words of the list, by the path Immich gave.
pub fn refused_why(list: &Value, path: &str) -> Option<String> {
    list["refused"].as_array()?.iter().find_map(|r| {
        (r["shown"].as_str()? == path).then(|| r["why"].as_str().unwrap_or("").to_string())
    })
}

/// The Archive paths of the ready items, in order.
pub fn ready_paths(list: &Value) -> Vec<String> {
    list["ready"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|r| r["path"].as_str().unwrap_or("").to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// A POST to the server at `port` from another thread: its status and words.
pub fn post_at(port: u16, path: &str, cookie: &str, body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let host = format!("127.0.0.1:{port}");
    let text = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\nCookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(text.as_bytes()).unwrap();
    let mut all = Vec::new();
    s.read_to_end(&mut all).unwrap();
    let cut = all
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("an HTTP answer");
    let head = String::from_utf8_lossy(&all[..cut]).into_owned();
    let code = head.split(' ').nth(1).unwrap().parse().unwrap();
    let words = serde_json::from_slice::<Value>(&all[cut + 4..])
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_string))
        .unwrap_or_default();
    (code, words)
}
