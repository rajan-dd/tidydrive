//! Upload (group 3 T5, file 12 BL.2), through the real program, on made-up files only (file 13):
//! the Plan and its names, one request per file, the end by one rule, Stop, the idle end, a
//! body that stands still, a body cut short (also over a restart), roles, the busy check and
//! the overlap rule both ways, and Undo.

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tidydrive::config::Config;

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn file(name: &str, size: usize, folder: Option<&str>) -> Value {
    let mut f = json!({"name": hex_of(name.as_bytes()), "size": size});
    if let Some(r) = folder {
        f["rel"] = json!(hex_of(r.as_bytes()));
    }
    f
}

struct World {
    place: Place,
    server: Server,
    config: Config,
    path: PathBuf,
    port: u16,
    owner: String,
    now_file: PathBuf,
    env: Vec<(&'static str, String)>,
}

fn world(env: &[(&'static str, String)]) -> World {
    world_of(env, "")
}

/// `world`, with more settings of the Archive (`[root]`).
fn world_of(env: &[(&'static str, String)], root: &str) -> World {
    let place = Place::new();
    if !root.is_empty() {
        place.put("Owner/Private/notes.txt", &noise(5, 500));
        place.put("Kids/Asha/Diary/day.txt", &noise(6, 500));
        place.put("Kids/Ravi/r.txt", &noise(7, 500));
        place.put("Shared/s.txt", &noise(8, 500));
    }
    place.put("Photos/old.jpg", &noise(1, 900));
    place.put("Photos/A.JPG", &noise(2, 800));
    place.put("Photos/Trip/kept.jpg", &noise(3, 700));
    place.put("Other/x.txt", &noise(4, 600));
    let now_file = place.dir.path().join("now");
    std::fs::write(&now_file, tidydrive::db::now().to_string()).unwrap();
    let mut env: Vec<(&'static str, String)> = env.to_vec();
    env.push(("TIDYDRIVE_FAKE_NOW_FILE", now_file.display().to_string()));
    let port = free_port();
    let (path, _) = config_file(&place, "data", port, "", &safety_extra(""));
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace("[root]\n", &format!("[root]\n{root}\n")),
    )
    .unwrap();
    let config = Config::load(&path).unwrap();
    let server = launch(&path, port, &env);
    wait_up(&server, port);
    let owner = server.login();
    server.scan(&owner);
    World {
        place,
        server,
        config,
        path,
        port,
        owner,
        now_file,
        env,
    }
}

fn wait_up(server: &Server, port: u16) {
    let end = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(
            Instant::now() < end,
            "{}",
            std::fs::read_to_string(&server.log).unwrap()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl World {
    fn plan(&self, files: Value, to: &str) -> Reply {
        self.plan_as(&self.owner, files, to)
    }

    fn plan_as(&self, cookie: &str, files: Value, to: &str) -> Reply {
        self.server.post(
            "/api/files/plan",
            cookie,
            &json!({"action": "upload", "to": rel(to), "files": files}).to_string(),
        )
    }

    /// A Plan, pressed: the job's id.
    fn start(&self, files: Value, to: &str) -> i64 {
        self.start_as(&self.owner, files, to)
    }

    fn start_as(&self, cookie: &str, files: Value, to: &str) -> i64 {
        let r = self.plan_as(cookie, files, to);
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
        let p = r.json();
        assert_eq!(p["problem"], "", "{p}");
        let run = self.server.post(
            "/api/files/run",
            cookie,
            &json!({"id": p["id"], "confirm": p["button"], "shown": true}).to_string(),
        );
        assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
        assert_eq!(run.json()["receiving"], true, "{}", run.json());
        p["id"].as_i64().unwrap()
    }

    fn job(&self, id: i64) -> Value {
        self.server
            .get(&format!("/api/files/jobs/{id}"), &self.owner)
            .json()
    }

    fn wait_state(&self, id: i64, want: &str) -> Value {
        let end = Instant::now() + Duration::from_secs(15);
        loop {
            let j = self.job(id);
            if j["state"] == want {
                return j;
            }
            assert!(Instant::now() < end, "never {want}: {j}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn history_texts(&self) -> Vec<String> {
        let h = self.server.get("/api/history", &self.owner).json();
        h["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["text"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    fn part_files(&self) -> Vec<String> {
        let mut out = Vec::new();
        for e in walk(&self.place.root()) {
            let name = e.file_name().unwrap().to_string_lossy().to_string();
            if name.starts_with(".tidydrive-part") {
                out.push(e.display().to_string());
            }
        }
        out
    }

    fn restart(&mut self) {
        let _ = self.server.child.kill();
        let _ = self.server.child.wait();
        self.server = launch(&self.path, self.port, &self.env);
        wait_up(&self.server, self.port);
        self.owner = self.server.login();
    }
}

/// A scan once no scan runs (a copy's settling scan may run; t7-adds brings `scan_when_free`).
fn scan_free(w: &World) {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let p = w.server.get("/api/progress", &w.owner).json();
        if p["state"] != "running" {
            let r = w.server.post("/api/scan/start", &w.owner, "{}");
            if r.code == 200 {
                break;
            }
        }
        assert!(Instant::now() < end, "a scan kept running");
        std::thread::sleep(Duration::from_millis(100));
    }
    w.server
        .wait_for(&w.owner, "/api/progress", |p| p["state"] == "done");
}

fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            out.push(p.clone());
            if p.is_dir() && !p.is_symlink() {
                out.extend(walk(&p));
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
/// One request of an upload, the raw body as given; `length` is the Content-Length sent.
fn send_as(
    w: &World,
    cookie: &str,
    job: i64,
    n: usize,
    size: usize,
    length: usize,
    body: &[u8],
    cut: bool,
) -> Option<Reply> {
    let mut s = TcpStream::connect(("127.0.0.1", w.port)).unwrap();
    let host = w.server.host();
    let head = format!(
        "POST /api/files/upload?job={job}&n={n}&size={size}&mtime=1700000000000 HTTP/1.1\r\n\
         Connection: close\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\n\
         Cookie: {cookie}\r\nContent-Type: application/octet-stream\r\nContent-Length: {length}\r\n\r\n"
    );
    s.write_all(head.as_bytes()).unwrap();
    let _ = s.write_all(body);
    if cut {
        // The browser goes away part-way.
        let _ = s.shutdown(std::net::Shutdown::Both);
        return None;
    }
    let mut all = Vec::new();
    let _ = s.read_to_end(&mut all);
    let at = all.windows(4).position(|x| x == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&all[..at]).into_owned();
    let code = head.split(' ').nth(1)?.parse().ok()?;
    Some(Reply {
        code,
        head,
        body: all[at + 4..].to_vec(),
    })
}

fn send(w: &World, job: i64, n: usize, body: &[u8]) -> Reply {
    send_as(w, &w.owner, job, n, body.len(), body.len(), body, false).expect("an answer")
}

/// Backlog 18, deploy 2, Part D: an uploaded file that is a copy of one in the Archive is a
/// finding when the last file has arrived, and no pass was needed for it.
#[test]
fn the_marks_of_an_upload_are_right_when_it_is_over() {
    let w = world(&[]);
    // Two of one content, so that the scan read them: a file that is the only one of its size
    // is read first when a second one comes, by the pass.
    w.place.put("Other/y.txt", &noise(4, 600));
    scan_free(&w);
    let (a, b) = (noise(4, 600), noise(77, 4000));
    let job = w.start(
        json!([
            file("same.txt", a.len(), None),
            file("b.txt", b.len(), None)
        ]),
        "Photos",
    );
    assert_eq!(send(&w, job, 0, &a).code, 200);
    let r = send(&w, job, 1, &b);
    assert_eq!(r.json()["ended"], true, "the last file ends the job");
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    let n = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(
        n(
            "SELECT count(*) FROM group_members m JOIN shown_groups g ON g.id=m.group_id
             JOIN files f ON f.id=m.item_id
            WHERE g.kind='file' AND f.name IN (CAST('same.txt' AS BLOB),CAST('x.txt' AS BLOB))"
        ),
        2
    );
    assert_eq!(n("SELECT count(*) FROM files WHERE status='added'"), 0);
    assert_eq!(n("SELECT count(*) FROM settings WHERE key='pass_ended'"), 0);
    let progress = w.server.get("/api/progress", &w.owner).json();
    assert_eq!(progress["late"], false, "{progress}");
}

/// BL.2 plan test 1 and BL.2 f: every file arrives byte for byte under its name, or "name (2)"
/// where the name is taken in any capitals; a dropped folder whose name is taken arrives as
/// "Trip (2)" and is never mixed into the folder there; nothing is replaced; the last file ends
/// the job, with one History line that offers Undo.
#[test]
fn files_arrive_byte_for_byte_numbered_where_taken_and_the_last_one_ends_the_job() {
    let w = world(&[]);
    let a = noise(10, 3000);
    let b = noise(11, 4000);
    let c = noise(12, 5000);
    let job = w.start(
        json!([
            file("a.jpg", a.len(), None),
            file("new.txt", b.len(), None),
            file("x.jpg", c.len(), Some("Trip/Day 1")),
        ]),
        "Photos",
    );
    // The Plan said the names taken (checked again below by what arrived).
    for (n, data) in [(0usize, &a), (1, &b)] {
        let r = send(&w, job, n, data);
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
        assert_eq!(r.json()["ended"], false);
    }
    let r = send(&w, job, 2, &c);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.json()["ended"], true, "the last file ends the job");
    let root = w.place.root();
    assert_eq!(std::fs::read(root.join("Photos/a (2).jpg")).unwrap(), a);
    assert_eq!(
        std::fs::read(root.join("Photos/A.JPG")).unwrap(),
        noise(2, 800)
    );
    assert_eq!(std::fs::read(root.join("Photos/new.txt")).unwrap(), b);
    assert_eq!(
        std::fs::read(root.join("Photos/Trip (2)/Day 1/x.jpg")).unwrap(),
        c
    );
    assert!(
        !root.join("Photos/Trip/Day 1").exists(),
        "never mixed into the folder there"
    );
    assert_eq!(
        std::fs::read(root.join("Photos/Trip/kept.jpg")).unwrap(),
        noise(3, 700)
    );
    // The modified time came with the file.
    let m = std::fs::metadata(root.join("Photos/new.txt"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert_eq!(m, 1_700_000_000);
    let j = w.job(job);
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(j["doneFiles"], 3, "{j}");
    assert!(w.part_files().is_empty(), "{:?}", w.part_files());
    let texts = w.history_texts();
    let line = texts
        .iter()
        .find(|t| t.contains("uploaded 3 files"))
        .unwrap_or_else(|| panic!("{texts:?}"));
    assert!(line.contains("to Photos"), "{line}");
}

/// BL.2 d: one request per Plan entry. Size and Content-Length must be the Plan's; an entry is
/// taken once; an n not in the Plan is refused; a job that is not receiving, someone else's,
/// or none at all gets the one same answer. Round 1 MUST 5: a size that is not the Plan's for a
/// real entry (the file changed on the computer since the Plan) refuses that entry, in words, as
/// left; it is not sent again, and the job ends by its one rule.
#[test]
fn one_request_per_entry_with_the_plans_size_and_one_answer_for_any_other_job() {
    let w = world(&[]);
    let data = noise(20, 2000);
    let job = w.start(
        json!([
            file("changed.bin", 2000, None),
            file("one.bin", data.len(), None),
            file("two.bin", 10, None)
        ]),
        "Other",
    );
    // A size other than the Plan's: that file changed since the Plan; it is refused as left.
    let r = send_as(&w, &w.owner, job, 0, 1999, 1999, &data[..1999], false).unwrap();
    assert_eq!(r.code, 400, "{}", String::from_utf8_lossy(&r.body));
    assert!(
        String::from_utf8_lossy(&r.body).contains("changed on the computer since the Plan"),
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let r = send(&w, job, 0, &data);
    assert_eq!(r.code, 409, "settled: {}", String::from_utf8_lossy(&r.body));
    // A Content-Length other than the size: the request is wrong, the entry stays open.
    let r = send_as(&w, &w.owner, job, 1, 2000, 1500, &data[..1500], false).unwrap();
    assert_eq!(r.code, 400, "{}", String::from_utf8_lossy(&r.body));
    assert!(
        String::from_utf8_lossy(&r.body).contains("length sent is not the size"),
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    // Too big for any upload.
    let big = 65usize << 30;
    let r = send_as(&w, &w.owner, job, 1, big, big, b"", false).unwrap();
    assert_eq!(r.code, 400, "{}", String::from_utf8_lossy(&r.body));
    // An n not in the Plan.
    let r = send(&w, job, 7, b"0123456789");
    assert_eq!(r.code, 404, "{}", String::from_utf8_lossy(&r.body));
    // The file, then the same file again: taken once.
    let r = send(&w, job, 1, &data);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let r = send(&w, job, 1, &data);
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    assert!(String::from_utf8_lossy(&r.body).contains("sent already"));
    // No such job, a job that is not receiving, and the same answer for each.
    let none = send(&w, 999_999, 0, b"x").body;
    let r = send(&w, job, 2, b"0123456789");
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    // The last file came: every entry is made or refused, so the job ends at once.
    let j = w.wait_state(job, "done");
    assert_eq!(j["doneFiles"], 2, "{j}");
    let texts = w.history_texts();
    let line = texts
        .iter()
        .find(|t| t.contains("uploaded 2 files"))
        .unwrap_or_else(|| panic!("{texts:?}"));
    assert!(line.contains("1 file was not kept"), "{line}");
    let ended = send(&w, job, 2, b"0123456789");
    assert_eq!(ended.code, 404);
    assert_eq!(ended.body, none, "one same answer");
    assert!(String::from_utf8_lossy(&none).contains("no upload like that"));
}

/// Round 1 MUST 5: a job whose only file changed size since the Plan ends at once by its rule,
/// not after 10 minutes of waiting.
#[test]
fn a_file_whose_size_changed_since_the_plan_is_refused_and_the_job_ends_by_its_rule() {
    let w = world(&[]);
    let job = w.start(json!([file("only.bin", 100, None)]), "Other");
    let r = send_as(&w, &w.owner, job, 0, 120, 120, &noise(3, 120), false).unwrap();
    assert_eq!(r.code, 400, "{}", String::from_utf8_lossy(&r.body));
    let j = w.wait_state(job, "done");
    assert_eq!(j["doneFiles"], 0, "{j}");
    assert!(j["message"].as_str().unwrap().contains("not kept"), "{j}");
    assert!(w.part_files().is_empty());
}

/// BL.2 e: every name and folder name is checked at the Plan: empty, ".", "..", a slash inside a
/// name, our own names; nothing is kept.
#[test]
fn names_are_checked_at_the_plan() {
    let w = world(&[]);
    for files in [
        json!([file("", 1, None)]),
        json!([file("..", 1, None)]),
        json!([{"name": hex_of(b"a/b"), "size": 1}]),
        json!([file("ok", 1, Some("Trip/../x"))]),
        json!([file("ok", 1, Some("Trip//x"))]),
        json!([file(".tidydrive-part-x", 1, None)]),
        json!([file("same", 1, Some("T")), file("SAME", 1, Some("t"))]),
        json!([]),
    ] {
        let r = w.plan(files.clone(), "Other");
        assert_eq!(r.code, 409, "{files}: {}", String::from_utf8_lossy(&r.body));
    }
}

/// BL.2 plan test 2: a body cut part-way leaves no part-file (by device and inode), after the
/// handler; the file is left out in words and the job ends by the one rule.
#[test]
fn a_body_cut_part_way_leaves_no_part_file() {
    let w = world(&[]);
    let data = noise(30, 400_000);
    let job = w.start(json!([file("big.bin", data.len(), None)]), "Other");
    send_as(
        &w,
        &w.owner,
        job,
        0,
        data.len(),
        data.len(),
        &data[..100_000],
        true,
    );
    let j = w.wait_state(job, "done");
    assert_eq!(j["doneFiles"], 0, "{j}");
    assert!(w.part_files().is_empty(), "{:?}", w.part_files());
    assert!(!w.place.root().join("Other/big.bin").exists());
    let texts = w.history_texts();
    assert!(
        texts
            .iter()
            .any(|t| t.contains("uploaded no file") && t.contains("not kept")),
        "{texts:?}"
    );
}

/// BL.2 plan test 2, over a restart: the program stops while a body comes; at the start the
/// part-file goes (by name, device and inode) and the receiving job ends as stopped, saying
/// what arrived.
#[test]
fn a_restart_while_a_file_comes_takes_its_part_file_away_and_ends_the_job() {
    let mut w = world(&[]);
    let first = noise(40, 1000);
    let data = noise(41, 300_000);
    let job = w.start(
        json!([
            file("first.bin", first.len(), None),
            file("big.bin", data.len(), None)
        ]),
        "Other",
    );
    assert_eq!(send(&w, job, 0, &first).code, 200);
    // Half a body, the connection kept open, then the program is killed.
    let mut s = TcpStream::connect(("127.0.0.1", w.port)).unwrap();
    let host = w.server.host();
    let head = format!(
        "POST /api/files/upload?job={job}&n=1&size={} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\n\
         X-TidyDrive: 1\r\nCookie: {}\r\nContent-Length: {}\r\n\r\n",
        data.len(),
        w.owner,
        data.len()
    );
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(&data[..150_000]).unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while w.part_files().is_empty() {
        assert!(Instant::now() < end, "the part-file was never made");
        std::thread::sleep(Duration::from_millis(20));
    }
    w.restart();
    drop(s);
    let j = w.wait_state(job, "stopped");
    assert!(w.part_files().is_empty(), "{:?}", w.part_files());
    assert_eq!(j["doneFiles"], 1, "{j}");
    assert_eq!(
        std::fs::read(w.place.root().join("Other/first.bin")).unwrap(),
        first
    );
    let texts = w.history_texts();
    assert!(
        texts
            .iter()
            .any(|t| t.contains("uploaded 1 file") && t.contains("restarted")),
        "{texts:?}"
    );
}

/// BL.2 b: a body that stands still is cut (the test build makes 60 s short) and its part-file
/// goes; a receiving job with no byte for 10 minutes ends as stopped, saying what arrived.
#[test]
fn a_still_body_is_cut_and_an_idle_upload_ends_after_ten_minutes() {
    let w = world(&[("TIDYDRIVE_UPLOAD_STALL_MS", "700".into())]);
    let first = noise(50, 1000);
    let data = noise(51, 50_000);
    let job = w.start(
        json!([
            file("first.bin", first.len(), None),
            file("still.bin", data.len(), None),
            file("never.bin", 10, None)
        ]),
        "Other",
    );
    assert_eq!(send(&w, job, 0, &first).code, 200);
    // Half a body, then nothing: the answer comes after the stall time, the file not kept.
    let mut s = TcpStream::connect(("127.0.0.1", w.port)).unwrap();
    let host = w.server.host();
    let head = format!(
        "POST /api/files/upload?job={job}&n=1&size={} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\n\
         X-TidyDrive: 1\r\nCookie: {}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        data.len(),
        w.owner,
        data.len()
    );
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(&data[..20_000]).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut answer = Vec::new();
    let _ = s.read_to_end(&mut answer);
    let answer = String::from_utf8_lossy(&answer).into_owned();
    assert!(answer.contains("nothing came for 60 seconds"), "{answer}");
    assert!(w.part_files().is_empty(), "{:?}", w.part_files());
    assert_eq!(w.job(job)["state"], "receiving");
    // Ten minutes and a moment later, by the program's clock: the job ends.
    let now: i64 = std::fs::read_to_string(&w.now_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    std::fs::write(&w.now_file, (now + 601).to_string()).unwrap();
    let j = w.wait_state(job, "stopped");
    assert!(
        j["message"]
            .as_str()
            .unwrap_or_default()
            .contains("No file arrived for 10 minutes"),
        "{j}"
    );
    assert!(
        j["message"]
            .as_str()
            .unwrap_or_default()
            .contains("after 1 of 3 files"),
        "{j}"
    );
}

/// BL.2 f and plan test 5: Stop ends a receiving upload early; what arrived stays and can be
/// undone; a file sent after it is refused.
#[test]
fn stop_ends_a_receiving_upload_and_what_arrived_stays() {
    let w = world(&[]);
    let first = noise(60, 1000);
    let job = w.start(
        json!([
            file("first.bin", first.len(), None),
            file("later.bin", 10, None)
        ]),
        "Other",
    );
    assert_eq!(send(&w, job, 0, &first).code, 200);
    let r = w.server.post(
        "/api/files/jobs/stop",
        &w.owner,
        &json!({"id": job}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let j = w.wait_state(job, "stopped");
    assert_eq!(j["doneFiles"], 1, "{j}");
    assert_eq!(send(&w, job, 1, b"0123456789").code, 404);
    assert_eq!(
        std::fs::read(w.place.root().join("Other/first.bin")).unwrap(),
        first
    );
}

/// BL.2 c and plan test 5: a receiving upload does not hold the worker (a copy job runs and
/// ends meanwhile), and the overlap rule holds both ways: a Plan over the receiving upload's
/// folder is refused, and an upload Plan into a folder a waiting job holds is refused.
#[test]
fn a_receiving_upload_leaves_the_worker_free_and_the_overlap_rule_holds_both_ways() {
    let w = world(&[]);
    let job = w.start(json!([file("one.bin", 5, None)]), "Other");
    // A copy job of Photos into a new place runs and ends while the upload receives.
    w.place.put("Copies/.keep", b"");
    scan_free(&w);
    let p = w.server.post(
        "/api/files/plan",
        &w.owner,
        &json!({"action": "copy", "things": [rel("Photos/old.jpg")], "to": rel("Copies")})
            .to_string(),
    );
    assert_eq!(p.code, 200, "{}", String::from_utf8_lossy(&p.body));
    let p = p.json();
    let r = w.server.post(
        "/api/files/run",
        &w.owner,
        &json!({"id": p["id"], "confirm": p["button"], "shown": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let copy = r.json()["job"].as_i64().unwrap();
    w.wait_state(copy, "done");
    assert_eq!(w.job(job)["state"], "receiving");
    // A move into the receiving upload's folder is refused at its Plan.
    let m = w.server.post(
        "/api/files/plan",
        &w.owner,
        &json!({"action": "move", "things": [rel("Photos/old.jpg")], "to": rel("Other")})
            .to_string(),
    );
    let m = m.json();
    assert!(
        m["problem"].as_str().unwrap_or_default().contains("upload"),
        "the Plan is refused while the upload holds the folder: {m}"
    );
    // An upload Plan into the folder the receiving upload holds is refused too.
    let u = w.plan(json!([file("two.bin", 5, None)]), "Other").json();
    assert!(!u["problem"].as_str().unwrap_or_default().is_empty(), "{u}");
    // Once it ends, both are free again.
    assert_eq!(send(&w, job, 0, b"12345").code, 200);
    w.wait_state(job, "done");
    let u = w.plan(json!([file("two.bin", 5, None)]), "Other").json();
    assert_eq!(u["problem"], "", "{u}");
}

/// BL.2 plan test 4: Undo of an upload puts each file in the Safe Bin only while it is the very
/// file the upload made.
#[test]
fn undo_of_an_upload_takes_only_the_very_files_it_made() {
    let w = world(&[]);
    let a = noise(70, 1000);
    let b = noise(71, 1200);
    let job = w.start(
        json!([file("a.bin", a.len(), None), file("b.bin", b.len(), None)]),
        "Other",
    );
    assert_eq!(send(&w, job, 0, &a).code, 200);
    assert_eq!(send(&w, job, 1, &b).code, 200);
    let j = w.wait_state(job, "done");
    let seq = j["seq"].as_i64().expect("its History line");
    // One file changes after the upload: the Undo refuses it in words and moves nothing.
    std::fs::write(w.place.root().join("Other/b.bin"), b"changed since").unwrap();
    let r = w.server.post(
        "/api/files/undo",
        &w.owner,
        &json!({"seq": seq}).to_string(),
    );
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    assert!(w.place.root().join("Other/a.bin").exists());
    // Another upload, untouched: its Undo takes what it made to the Safe Bin.
    let c = noise(72, 1500);
    let job2 = w.start(json!([file("c.bin", c.len(), Some("Kept"))]), "Other");
    assert_eq!(send(&w, job2, 0, &c).code, 200);
    let seq2 = w.wait_state(job2, "done")["seq"].as_i64().unwrap();
    let r = w.server.post(
        "/api/files/undo",
        &w.owner,
        &json!({"seq": seq2}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let texts = w.history_texts();
    assert!(
        texts.iter().any(|t| t.contains("the upload of")),
        "History says what was undone: {texts:?}"
    );
    assert!(!w.place.root().join("Other/Kept").exists());
    let bin = w.server.get("/api/safebin", &w.owner).json();
    assert!(
        bin.to_string().contains(&hex_of(b"Other/Kept")) || bin.to_string().contains("Kept"),
        "{bin}"
    );
}

/// The busy check counts a receiving upload: the scripts' check (file_jobs) and the program's
/// own (`BUSY`).
#[test]
fn a_receiving_upload_is_busy() {
    let w = world(&[]);
    let job = w.start(json!([file("one.bin", 5, None)]), "Other");
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    let busy: i64 = conn
        .query_row(
            &format!(
                "SELECT count(*) FROM file_jobs WHERE state IN {}",
                tidydrive::safe::ops::BUSY
            ),
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(busy, 1);
    assert_eq!(w.job(job)["state"], "receiving");
}

/// BL.2 c, against merges both ways: a merge over a receiving upload's folder is refused at its
/// press, and an upload Plan into a folder a waiting, queued or parked merge holds is refused.
#[test]
fn merges_and_uploads_keep_out_of_each_others_folders() {
    let w = world(&[]);
    w.place.put("Keep/k.txt", &noise(80, 500));
    scan_free(&w);
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    let root = tidydrive::scan::root_id(&conn, &w.config).unwrap();
    let dir = |p: &str| {
        tidydrive::db::dir_at(&conn, root, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    // A receiving upload into Other: a merge of Other into Keep is refused at its press.
    let job = w.start(json!([file("one.bin", 5, None)]), "Other");
    let m = w.server.post(
        "/api/copy/plan",
        &w.owner,
        &json!({"kind": "merge", "dir": dir("Keep"), "other": dir("Other"), "days": 30})
            .to_string(),
    );
    assert_eq!(m.code, 200, "{}", String::from_utf8_lossy(&m.body));
    let m = m.json();
    let press = w.server.post(
        "/api/copy/run",
        &w.owner,
        &json!({"id": m["id"], "confirm": m["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(press.code, 409, "{}", String::from_utf8_lossy(&press.body));
    assert!(
        String::from_utf8_lossy(&press.body).contains("upload"),
        "{}",
        String::from_utf8_lossy(&press.body)
    );
    assert_eq!(send(&w, job, 0, b"12345").code, 200);
    w.wait_state(job, "done");
    // A merge of Photos into Keep that waits, is queued, or is parked: an upload Plan into Keep
    // (or into Photos) is refused while it does.
    let m = w.server.post(
        "/api/copy/plan",
        &w.owner,
        &json!({"kind": "merge", "dir": dir("Keep"), "other": dir("Photos"), "days": 30})
            .to_string(),
    );
    assert_eq!(m.code, 200, "{}", String::from_utf8_lossy(&m.body));
    let mid = m.json()["id"].as_i64().unwrap();
    for state in ["waiting", "queued", "parked"] {
        conn.execute(
            "UPDATE copy_jobs SET state=?2 WHERE id=?1",
            rusqlite::params![mid, state],
        )
        .unwrap();
        for to in ["Keep", "Photos", "Photos/Trip"] {
            let u = w.plan(json!([file("two.bin", 5, None)]), to).json();
            assert!(
                u["problem"].as_str().unwrap_or_default().contains("merge"),
                "{state} merge holds {to}: {u}"
            );
        }
    }
    conn.execute("UPDATE copy_jobs SET state='stopped' WHERE id=?1", [mid])
        .unwrap();
    let u = w.plan(json!([file("two.bin", 5, None)]), "Keep").json();
    assert_eq!(u["problem"], "", "{u}");
}

/// The program's clock, moved on.
fn later(w: &World, secs: i64) {
    let now: i64 = std::fs::read_to_string(&w.now_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    std::fs::write(&w.now_file, (now + secs).to_string()).unwrap();
}

/// A file sent on its own thread: its answer when it comes.
fn send_later(
    w: &World,
    job: i64,
    n: usize,
    body: Vec<u8>,
) -> std::thread::JoinHandle<Option<Reply>> {
    send_later_as(w, &w.owner, job, n, body)
}

fn send_later_as(
    w: &World,
    cookie: &str,
    job: i64,
    n: usize,
    body: Vec<u8>,
) -> std::thread::JoinHandle<Option<Reply>> {
    let (port, host, cookie) = (w.port, w.server.host(), cookie.to_string());
    std::thread::spawn(move || {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let head = format!(
            "POST /api/files/upload?job={job}&n={n}&size={0} HTTP/1.1\r\nConnection: close\r\n\
             Host: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\nCookie: {cookie}\r\n\
             Content-Length: {0}\r\n\r\n",
            body.len()
        );
        s.write_all(head.as_bytes()).unwrap();
        s.write_all(&body).unwrap();
        let mut all = Vec::new();
        let _ = s.read_to_end(&mut all);
        let at = all.windows(4).position(|x| x == b"\r\n\r\n")?;
        let head = String::from_utf8_lossy(&all[..at]).into_owned();
        Some(Reply {
            code: head.split(' ').nth(1)?.parse().ok()?,
            head,
            body: all[at + 4..].to_vec(),
        })
    })
}

fn stop(w: &World, job: i64) -> Reply {
    w.server.post(
        "/api/files/jobs/stop",
        &w.owner,
        &json!({"id": job}).to_string(),
    )
}

/// Round 1 MUST 1: the last look at the job, the naming and the `made` line are one step
/// against the end. A file that is past its read-back when Stop comes is not named after the
/// job ended: it is cut, and History and the Archive agree.
#[test]
fn a_file_checked_when_the_upload_is_stopped_is_not_named_after_the_end() {
    let w = world(&[("TIDYDRIVE_SLOW", "upload_named:2000".into())]);
    let data = noise(70, 3000);
    let job = w.start(
        json!([
            file("late.bin", data.len(), None),
            file("other.bin", 10, None)
        ]),
        "Other",
    );
    let sent = send_later(&w, job, 0, data);
    // The file is read back now, and waits before its name.
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(stop(&w, job).code, 200);
    let j = w.wait_state(job, "stopped");
    let r = sent.join().unwrap().expect("an answer");
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    assert!(String::from_utf8_lossy(&r.body).contains("not kept"));
    // Nothing named after the end: the Archive, the job and History all say no file.
    assert!(!w.place.root().join("Other/late.bin").exists());
    assert!(w.part_files().is_empty(), "{:?}", w.part_files());
    let j2 = w.job(job);
    assert_eq!(
        (j["doneFiles"].clone(), j2["doneFiles"].clone()),
        (json!(0), json!(0)),
        "{j2}"
    );
    let texts = w.history_texts();
    assert!(
        texts.iter().any(|t| t.contains("uploaded no file")),
        "{texts:?}"
    );
}

/// Round 1 MUST 1, the other half: a file being named when Stop comes is waited for, so it is
/// named, written down, and in History and Undo.
#[test]
fn a_file_being_named_when_the_upload_is_stopped_is_waited_for_and_in_history() {
    let w = world(&[("TIDYDRIVE_SLOW", "upload_naming:1500".into())]);
    let data = noise(71, 3000);
    let job = w.start(
        json!([
            file("named.bin", data.len(), None),
            file("other.bin", 10, None)
        ]),
        "Other",
    );
    let sent = send_later(&w, job, 0, data.clone());
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(stop(&w, job).code, 200);
    let j = w.wait_state(job, "stopped");
    let r = sent.join().unwrap().expect("an answer");
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(
        std::fs::read(w.place.root().join("Other/named.bin")).unwrap(),
        data
    );
    assert_eq!(j["doneFiles"], 1, "{j}");
    let texts = w.history_texts();
    assert!(
        texts.iter().any(|t| t.contains("uploaded 1 file")),
        "{texts:?}"
    );
    assert!(j["canUndo"].as_bool().unwrap(), "{j}");
}

/// Round 1 MUST 2: a job with a file in flight is not idle, however long the file's last
/// steps take (a big file's fsync and read-back bring no bytes).
#[test]
fn an_upload_whose_file_is_being_checked_is_not_idle() {
    let w = world(&[("TIDYDRIVE_SLOW", "upload_named:3000".into())]);
    let data = noise(72, 3000);
    let job = w.start(
        json!([
            file("big.bin", data.len(), None),
            file("next.bin", 10, None)
        ]),
        "Other",
    );
    let sent = send_later(&w, job, 0, data.clone());
    std::thread::sleep(Duration::from_millis(700));
    // Eleven minutes by the program's clock while the file is checked: still receiving.
    later(&w, 660);
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(w.job(job)["state"], "receiving");
    let r = sent.join().unwrap().expect("an answer");
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(
        std::fs::read(w.place.root().join("Other/big.bin")).unwrap(),
        data
    );
    // Nothing in flight now, and ten minutes more: idle, it ends.
    later(&w, 601);
    let j = w.wait_state(job, "stopped");
    assert_eq!(j["doneFiles"], 1, "{j}");
}

/// Round 1 MUST 3, through a real client: the browser goes away while the server waits before
/// its writer; no part-file stays and the job ends by its rule. (The server finds the body cut
/// when its writer starts, so this passes on f732257 too; the drop itself is tested by
/// `a_request_dropped_before_its_writer_cleans_up_and_the_job_ends`.)
#[test]
fn a_request_that_ends_before_its_writer_leaves_no_part_file_and_the_job_ends() {
    let w = world(&[("TIDYDRIVE_SLOW", "upload_begun:2500".into())]);
    let job = w.start(json!([file("gone.bin", 4000, None)]), "Other");
    // The head only, then the browser goes away while the server waits before its writer.
    let mut s = TcpStream::connect(("127.0.0.1", w.port)).unwrap();
    let host = w.server.host();
    let head = format!(
        "POST /api/files/upload?job={job}&n=0&size=4000 HTTP/1.1\r\nHost: {host}\r\n\
         Origin: http://{host}\r\nX-TidyDrive: 1\r\nCookie: {}\r\nContent-Length: 4000\r\n\r\n",
        w.owner
    );
    s.write_all(head.as_bytes()).unwrap();
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(
        w.part_files().len(),
        1,
        "the part-file is made at the start"
    );
    drop(s);
    // Without waiting for a restart: the part-file goes, and the job ends by its rule.
    let end = Instant::now() + Duration::from_secs(10);
    while !w.part_files().is_empty() {
        assert!(Instant::now() < end, "{:?}", w.part_files());
        std::thread::sleep(Duration::from_millis(100));
    }
    let j = w.wait_state(job, "done");
    assert_eq!(j["doneFiles"], 0, "{j}");
    assert!(j["message"].as_str().unwrap().contains("not kept"), "{j}");
}

/// Round 1 MUST 4: an entry is taken once. What is made or refused and what is in flight are
/// asked under one lock, so a second request for the same file that starts while the first is
/// finishing is refused; the file never arrives twice as "name (2)".
#[test]
fn a_second_request_for_a_file_that_is_just_finishing_is_refused() {
    let w = world(&[("TIDYDRIVE_SLOW", "upload_take:900".into())]);
    let data = noise(73, 2000);
    let job = w.start(
        json!([
            file("once.bin", data.len(), None),
            file("other.bin", 10, None)
        ]),
        "Other",
    );
    let first = send_later(&w, job, 0, data.clone());
    std::thread::sleep(Duration::from_millis(150));
    let second = send_later(&w, job, 0, data.clone());
    let (a, b) = (
        first.join().unwrap().expect("an answer"),
        second.join().unwrap().expect("an answer"),
    );
    assert_eq!(a.code, 200, "{}", String::from_utf8_lossy(&a.body));
    assert_eq!(b.code, 409, "{}", String::from_utf8_lossy(&b.body));
    assert!(String::from_utf8_lossy(&b.body).contains("sent already"));
    assert!(w.place.root().join("Other/once.bin").exists());
    assert!(!w.place.root().join("Other/once (2).bin").exists());
}

/// Round 1 MUST 4 (found by its measure): the Plan of an upload of many files is taken; the
/// body limit of 256 KiB cut uploads at about 5,000 files. A body past the new limit is said in
/// words.
#[test]
fn the_plan_of_an_upload_of_many_files_is_taken() {
    let w = world(&[]);
    let files: Vec<Value> = (0..8000)
        .map(|i| file(&format!("f{i:05}.txt"), 100, None))
        .collect();
    let body = json!({"action": "upload", "to": rel("Other"), "files": files}).to_string();
    assert!(body.len() > 256 * 1024);
    let r = w.plan(json!(files), "Other");
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.json()["files"], 8000);
    let huge = format!(
        "{{\"action\":\"upload\",\"files\":[{}]}}",
        "1,".repeat(9 << 20)
    );
    let r = w.server.post("/api/files/plan", &w.owner, &huge);
    assert_eq!(r.code, 400);
    assert!(
        r.json()["error"]
            .as_str()
            .unwrap()
            .starts_with("Too much for one Plan"),
        "{}",
        String::from_utf8_lossy(&r.body)
    );
}

/// Round 1 MUST 3: a request that ends between its start and its writer (the browser goes
/// away) drops what was begun; that cleans up at once: the part-file goes, the file is written
/// down as left, and the job ends by its rule. The test build ends the request at that point
/// (`upload_abort`), as a browser going away would.
#[test]
fn a_request_dropped_before_its_writer_cleans_up_and_the_job_ends() {
    let w = world(&[("TIDYDRIVE_SLOW", "upload_abort:1".into())]);
    let job = w.start(json!([file("gone.bin", 4000, None)]), "Other");
    let r = send(&w, job, 0, &noise(80, 4000));
    assert_eq!(r.code, 400, "{}", String::from_utf8_lossy(&r.body));
    assert!(w.part_files().is_empty(), "{:?}", w.part_files());
    let j = w.wait_state(job, "done");
    assert_eq!(j["doneFiles"], 0, "{j}");
    assert!(j["message"].as_str().unwrap().contains("not kept"), "{j}");
}

/// Group 3 panel, safety MUST 1: an upload ended by Stop while a file is still coming leaves
/// that file's part-file to its writer; when the program is killed before the writer takes it
/// away, the next start takes it away (by name, device and inode), writes `dropped`, and the
/// upload's Undo still works (its folder holds nothing it did not make).
#[test]
fn an_upload_stopped_while_a_file_is_still_coming_leaves_no_part_file_after_a_kill() {
    let mut w = world(&[]);
    let first = noise(60, 1000);
    let data = noise(61, 300_000);
    let job = w.start(
        json!([
            file("first.bin", first.len(), Some("New")),
            file("big.bin", data.len(), Some("New"))
        ]),
        "Other",
    );
    assert_eq!(send(&w, job, 0, &first).code, 200);
    // Half a body, the connection kept open (the browser has paused).
    let mut s = TcpStream::connect(("127.0.0.1", w.port)).unwrap();
    let host = w.server.host();
    let head = format!(
        "POST /api/files/upload?job={job}&n=1&size={} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\n\
         X-TidyDrive: 1\r\nCookie: {}\r\nContent-Length: {}\r\n\r\n",
        data.len(),
        w.owner,
        data.len()
    );
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(&data[..150_000]).unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    // All that was sent is in the part-file: a writer that still takes bytes in sees the stop
    // and takes the part-file away itself.
    let sent = |w: &World| {
        let parts = w.part_files();
        parts.len() == 1 && std::fs::metadata(&parts[0]).is_ok_and(|m| m.len() == 150_000)
    };
    while !sent(&w) {
        assert!(Instant::now() < end, "the bytes sent never arrived");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Stop: the job ends; the writer still waits on the body that stands still.
    let r = stop(&w, job);
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    w.wait_state(job, "stopped");
    assert!(
        !w.part_files().is_empty(),
        "the part-file is still there before the kill"
    );
    // The program is killed (SIGKILL) and started again.
    w.restart();
    drop(s);
    assert!(w.part_files().is_empty(), "{:?}", w.part_files());
    let lines = tidydrive::safe::journal::Journal::jobs(&w.config.data_dir).lines(job);
    assert!(
        lines.iter().any(|l| l.get("dropped").is_some()),
        "a dropped line: {lines:?}"
    );
    let j = w.job(job);
    let seq = j["seq"].as_i64().unwrap_or_else(|| panic!("{j}"));
    let r = w.server.post(
        "/api/files/undo",
        &w.owner,
        &json!({"seq": seq}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert!(!w.place.root().join("Other/New/first.bin").exists());
}

/// Group 3 panel, code SHOULD 4: an end that fails part way (here a test step makes the first
/// end fail) leaves the upload receiving and free to end again: no byte for ten minutes and
/// the idle rule ends it, with its one History line.
#[test]
fn an_upload_whose_end_failed_once_still_ends_as_idle() {
    let w = world(&[("TIDYDRIVE_FAILSTEP", "upload_end:1".into())]);
    let first = noise(70, 1000);
    let job = w.start(
        json!([
            file("first.bin", first.len(), None),
            file("second.bin", 2000, None)
        ]),
        "Other",
    );
    assert_eq!(send(&w, job, 0, &first).code, 200);
    // Stop: the end fails this once; the job is still receiving.
    let r = stop(&w, job);
    assert_ne!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(w.job(job)["state"], "receiving");
    // Ten minutes and a moment later, by the program's clock: the idle rule ends it.
    let now: i64 = std::fs::read_to_string(&w.now_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    std::fs::write(&w.now_file, (now + 601).to_string()).unwrap();
    let j = w.wait_state(job, "stopped");
    assert_eq!(j["doneFiles"], 1, "{j}");
    assert_eq!(
        w.history_texts()
            .iter()
            .filter(|t| t.contains("uploaded 1 file"))
            .count(),
        1
    );
}

/// Group 3 safety SHOULD 2 (BR), fixed in T8 where it touches upload's end: the program is
/// stopped dead right after a file got its name in the Archive and before that was written
/// down. At the next start the file is whole, in the upload's History line, and its Undo takes
/// it to the Safe Bin.
#[test]
fn a_file_named_just_before_a_kill_is_in_history_and_undo() {
    let mut w = world(&[("TIDYDRIVE_FAILPOINT", "upload_named_file:1".into())]);
    let a = noise(10, 3000);
    let job = w.start(json!([file("fresh.jpg", a.len(), None)]), "Photos");
    let _ = send_as(&w, &w.owner, job, 0, a.len(), a.len(), &a, false);
    let end = Instant::now() + Duration::from_secs(20);
    while w.server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    w.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    w.restart();
    let j = w.wait_state(job, "stopped");
    assert_eq!(
        std::fs::read(w.place.root().join("Photos/fresh.jpg")).unwrap(),
        a
    );
    let line = w.server.get("/api/history", &w.owner).json()["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["kind"] == "uploaded")
        .cloned()
        .expect("an upload line");
    assert_eq!(line["detail"]["files"], 1, "{line} {j}");
    assert_eq!(line["undo"]["can"], true, "{line}");
    let r = w.server.post(
        "/api/files/undo",
        &w.owner,
        &json!({"seq": line["seq"]}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    assert!(!w.place.root().join("Photos/fresh.jpg").exists());
}

/// The same stop, but somebody wrote into the file before the next start, at the same length:
/// it is their work now. It stays where it is, and the upload does not count it as finished.
#[test]
fn an_upload_changed_after_a_kill_at_its_naming_stays_as_it_is() {
    let mut w = world(&[("TIDYDRIVE_FAILPOINT", "upload_named_file:1".into())]);
    let a = noise(10, 3000);
    let job = w.start(json!([file("fresh.jpg", a.len(), None)]), "Photos");
    let _ = send_as(&w, &w.owner, job, 0, a.len(), a.len(), &a, false);
    let end = Instant::now() + Duration::from_secs(20);
    while w.server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    let at = w.place.root().join("Photos/fresh.jpg");
    let theirs = noise(11, 3000);
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().write(true).open(&at).unwrap();
        f.write_all(&theirs).unwrap();
    }
    w.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    w.restart();
    w.wait_state(job, "stopped");
    assert_eq!(std::fs::read(&at).unwrap(), theirs);
    let line = w.server.get("/api/history", &w.owner).json()["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["kind"] == "uploaded")
        .cloned()
        .expect("an upload line");
    assert_eq!(line["detail"]["files"], 0, "{line}");
    assert_eq!(line["detail"]["unsaved"], 1, "{line}");
}

/// Safety review round 2: "Scan now" pressed while the bytes of an upload come. The scan takes
/// the upload's folder off the list and passes it before the file has its name; whether the
/// upload ends during the scan or after it, the file is in the index and in its finding soon,
/// without another whole scan.
#[test]
fn a_whole_scan_during_an_upload_does_not_lose_the_file() {
    // The walk is about 12 seconds in the first case and 4 in the second, so a busy machine
    // does not turn the order round.
    for (naming, stats, ends_first) in [(2000, 4, true), (15000, 12, false)] {
        let place = Place::new();
        let data = noise(50, 3000);
        place.put("Aim/twin.bin", &data);
        for i in 0..40u64 {
            place.put(&format!("Other/f{i}.bin"), &noise(100 + i, 600));
        }
        let port = free_port();
        let (path, config) = config_file(&place, "data", port, "", &safety_extra(""));
        let env = vec![("TIDYDRIVE_SLOW", format!("upload_naming:{naming}"))];
        let server = launch(&path, port, &env);
        wait_up(&server, port);
        let owner = server.login();
        server.scan(&owner);
        drop(server);
        // The same again with a slow walk.
        let text = std::fs::read_to_string(&path).unwrap();
        let slow = text.replace("stats_per_s=10000000", &format!("stats_per_s={stats}"));
        assert_ne!(slow, text);
        std::fs::write(&path, slow).unwrap();
        let server = launch(&path, port, &env);
        wait_up(&server, port);
        let owner = server.login();
        let w = World {
            now_file: place.dir.path().join("now"),
            place,
            server,
            config,
            path,
            port,
            owner,
            env,
        };
        let job = w.start(json!([file("u.bin", data.len(), None)]), "Aim");
        let sent = send_later(&w, job, 0, data.clone());
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(w.server.post("/api/scan/start", &w.owner, "{}").code, 200);
        let reply = sent.join().unwrap().expect("an answer");
        assert_eq!(reply.code, 200);
        let state = w.server.get("/api/progress", &w.owner).json()["state"].clone();
        assert_eq!(
            state == "running",
            ends_first,
            "the order of this case: {state}"
        );
        let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let there: i64 = conn
                .query_row(
                    "SELECT count(*) FROM group_members m JOIN files f ON f.id=m.item_id
                      WHERE f.name=CAST('u.bin' AS BLOB) AND f.status='ok'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            if there == 1 {
                break;
            }
            assert!(Instant::now() < end, "u.bin was forgotten ({naming} ms)");
            std::thread::sleep(Duration::from_millis(200));
        }
        let runs: i64 = conn
            .query_row("SELECT count(*) FROM runs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(runs, 2, "no scan but the two that were asked for");
    }
}

// ---- P2: family members upload into their own folders ----

const HIDDEN: &str = "hidden_prefixes=['Owner/Private', 'Kids/Asha/Diary', 'Kids/Asha/Box']";

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

fn error(r: &Reply) -> String {
    r.json()["error"].as_str().unwrap_or_default().to_string()
}

fn send_by(w: &World, cookie: &str, job: i64, n: usize, body: &[u8]) -> Reply {
    send_as(w, cookie, job, n, body.len(), body.len(), body, false).expect("an answer")
}

/// The shared folders are the owner's setting.
fn share(w: &World, folder: &str) {
    let r = w.server.post(
        "/api/people/shared",
        &w.owner,
        &json!({"folders": [folder]}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
}

fn id_of(w: &World, name: &str) -> i64 {
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    conn.query_row("SELECT id FROM people WHERE name=?1", [name], |r| r.get(0))
        .unwrap()
}

/// What the owner changes of a person: their role, their folders, or that they are there.
fn change(w: &World, name: &str, how: &str) {
    let id = id_of(w, name);
    let (path, body) = match how {
        "folder" => (
            "/api/people/save",
            json!({"id": id, "name": name, "role": "family", "folders": ["Work"]}),
        ),
        "viewer" => (
            "/api/people/save",
            json!({"id": id, "name": name, "role": "viewer", "folders": ["Kids/Asha"]}),
        ),
        _ => ("/api/people/remove", json!({"id": id})),
    };
    let r = w.server.post(path, &w.owner, &body.to_string());
    assert_eq!(r.code, 200, "{how}: {}", text(&r));
}

/// Family uploads into their own folders, a dropped folder too; never into another person's
/// folder, a shared one, a hidden one, the top, or a drive, and the refusal is one sentence for
/// all of these that tells of none. A viewer uploads nowhere.
#[test]
fn family_uploads_into_own_folders_only_and_a_viewer_nowhere() {
    let w = world_of(&[], HIDDEN);
    share(&w, "Shared");
    assert!(tidydrive::web_safe::family_may_use("/api/files/upload"));
    for everything in [true, false] {
        assert!(!tidydrive::web_safe::viewer_may_use(
            "/api/files/upload",
            false,
            everything
        ));
    }
    let asha = w.server.person(&w.owner, "Asha", "family", &["Kids/Asha"]);
    let tara = w.server.person(&w.owner, "Tara", "viewer", &[]);
    let (a, b) = (noise(200, 3000), noise(201, 2000));
    let files = json!([
        file("a.jpg", a.len(), None),
        file("b.jpg", b.len(), Some("Trip"))
    ]);
    let job = w.start_as(&asha, files, "Kids/Asha");
    let r = send_as(&w, &tara, job, 0, a.len(), a.len(), &a, false).unwrap();
    assert_eq!(r.code, 403, "{}", text(&r));
    let r = send_by(&w, &asha, job, 0, &a);
    assert_eq!(r.code, 200, "{}", text(&r));
    let r = send_by(&w, &asha, job, 1, &b);
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(r.json()["ended"], true);
    let root = w.place.root();
    assert_eq!(std::fs::read(root.join("Kids/Asha/a.jpg")).unwrap(), a);
    assert_eq!(std::fs::read(root.join("Kids/Asha/Trip/b.jpg")).unwrap(), b);
    assert!(
        w.history_texts()
            .iter()
            .any(|t| t.starts_with("Asha uploaded 2 files")),
        "{:?}",
        w.history_texts()
    );
    let one = json!([file("a", 1, None)]);
    let mut said = std::collections::BTreeSet::new();
    for to in [
        "",
        "Kids",
        "Kids/Ravi",
        "Kids/Nobody",
        "Shared",
        "Owner/Private",
        "Kids/Asha/Diary",
        "Kids/Asha/Box",
    ] {
        let r = w.plan_as(&asha, one.clone(), to);
        assert_eq!(r.code, 403, "{to}: {}", text(&r));
        said.insert(error(&r));
    }
    assert_eq!(said.len(), 1, "{said:?}");
    let r = w.server.post(
        "/api/files/plan",
        &asha,
        &json!({"action": "upload", "to": {"place": "drive:none", "rel": ""}, "files": one})
            .to_string(),
    );
    assert_eq!(r.code, 403, "{}", text(&r));
    let r = w.plan_as(&tara, one, "Kids/Asha");
    assert_eq!(r.code, 403, "{}", text(&r));
}

/// A name of the upload that would be a hidden folder of the owner's, or lie in one, is refused
/// at the Plan whether that folder is there or not, in the same words, that do not say why.
#[test]
fn a_dropped_folder_never_lands_in_a_hidden_one_and_the_words_tell_nothing() {
    let w = world_of(&[], HIDDEN);
    let asha = w.server.person(&w.owner, "Asha", "family", &["Kids/Asha"]);
    let mut said = std::collections::BTreeSet::new();
    // Diary is there, Box is not; in any capitals; as a folder and as a file.
    for (name, folder) in [
        ("x.txt", Some("Diary")),
        ("x.txt", Some("BOX")),
        ("x.txt", Some("Box/deep")),
        ("diary", None),
        ("Box", None),
    ] {
        let r = w.plan_as(&asha, json!([file(name, 5, folder)]), "Kids/Asha");
        assert_eq!(r.code, 409, "{name} {folder:?}: {}", text(&r));
        let e = error(&r);
        for word in ["hidden", "owner", "Sam", "taken"] {
            assert!(!e.contains(word), "{e}");
        }
        said.insert(e.split(" cannot").nth(1).unwrap_or(&e).to_string());
    }
    assert_eq!(said.len(), 1, "{said:?}");
    // The owner may.
    let r = w.plan(json!([file("x.txt", 5, Some("Box"))]), "Kids/Asha");
    assert_eq!(r.code, 200, "{}", text(&r));
}

/// A folder that became hidden after the Plan: the next file into it is refused, in the same
/// words; the job goes on for the others.
#[test]
fn a_folder_hidden_after_the_plan_gets_no_file() {
    let w = world_of(&[], HIDDEN);
    let asha = w.server.person(&w.owner, "Asha", "family", &["Kids/Asha"]);
    let files = json!([file("x.txt", 5, Some("New")), file("y.txt", 5, None)]);
    let job = w.start_as(&asha, files, "Kids/Asha");
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    conn.execute(
        "UPDATE roots SET hidden_prefixes=?1",
        [json!(["Owner/Private", "Kids/Asha/New"]).to_string()],
    )
    .unwrap();
    let r = send_by(&w, &asha, job, 0, b"12345");
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(!error(&r).contains("hidden"), "{}", error(&r));
    assert!(!w.place.root().join("Kids/Asha/New").exists());
    assert_eq!(send_by(&w, &asha, job, 1, b"12345").code, 200);
    assert_eq!(w.job(job)["state"], "done");
}

/// Another person's job answers as a missing one: at each request of a file, at Stop, at its
/// view and at the run of a Plan.
#[test]
fn another_persons_upload_answers_as_a_missing_one() {
    let w = world_of(&[], HIDDEN);
    let asha = w.server.person(&w.owner, "Asha", "family", &["Kids/Asha"]);
    let ravi = w.server.person(&w.owner, "Ravi", "family", &["Kids/Ravi"]);
    let one = json!([file("a.txt", 5, None)]);
    let of_asha = w.start_as(&asha, one.clone(), "Kids/Asha");
    let of_sam = w.start(one.clone(), "Owner/Private");
    let same = |a: Reply, b: Reply| {
        assert_ne!(a.code, 200, "{}", text(&a));
        assert_eq!((a.code, text(&a)), (b.code, text(&b)));
    };
    let stop_as = |job: i64| {
        w.server.post(
            "/api/files/jobs/stop",
            &ravi,
            &json!({"id": job}).to_string(),
        )
    };
    for job in [of_asha, of_sam] {
        same(
            send_by(&w, &ravi, job, 0, b"12345"),
            send_by(&w, &ravi, 999_999, 0, b"12345"),
        );
        same(stop_as(job), stop_as(999_999));
        let get = |id: i64| w.server.get(&format!("/api/files/jobs/{id}"), &ravi);
        same(get(job), get(999_999));
        assert_eq!(w.job(job)["state"], "receiving");
    }
    let plan = w.plan(one, "Work");
    let plan = if plan.code == 200 {
        plan.json()
    } else {
        w.plan(json!([file("b.txt", 5, None)]), "Kids/Ravi").json()
    };
    let run = |id: &Value| {
        w.server.post(
            "/api/files/run",
            &ravi,
            &json!({"id": id, "confirm": plan["button"], "shown": true}).to_string(),
        )
    };
    same(run(&plan["id"]), run(&json!(999_999)));
}

/// An owner's job that holds a family member's folder is not told to them: they are told to
/// wait.
#[test]
fn a_plan_that_waits_for_the_owners_job_does_not_name_it() {
    let w = world_of(&[], HIDDEN);
    let asha = w.server.person(&w.owner, "Asha", "family", &["Kids/Asha"]);
    w.start(json!([file("a.txt", 5, Some("Album"))]), "Kids/Asha");
    let r = w.plan_as(&asha, json!([file("b.txt", 5, None)]), "Kids/Asha");
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(r.json()["problem"], "Wait for another job to finish.");
}

/// The rules are asked as the person is at that moment: their folder taken away, made a viewer,
/// or removed, while the second file of three is being checked. That file is refused in words
/// and gets no name, the upload ends in words, and what arrived before stays and is in History.
#[test]
fn a_right_taken_away_in_the_middle_of_an_upload_ends_it_and_what_arrived_stays() {
    for how in ["folder", "viewer", "removed"] {
        let w = world_of(&[("TIDYDRIVE_SLOW", "upload_named:1500".into())], HIDDEN);
        let asha = w.server.person(&w.owner, "Asha", "family", &["Kids/Asha"]);
        let (a, b) = (noise(210, 3000), noise(211, 3000));
        let files = json!([
            file("a.jpg", a.len(), None),
            file("b.jpg", b.len(), None),
            file("c.jpg", 5, None)
        ]);
        let job = w.start_as(&asha, files, "Kids/Asha");
        assert_eq!(send_by(&w, &asha, job, 0, &a).code, 200);
        let sent = send_later_as(&w, &asha, job, 1, b);
        std::thread::sleep(Duration::from_millis(600));
        change(&w, "Asha", how);
        let r = sent.join().unwrap().expect("an answer");
        assert_eq!(r.code, 409, "{how}: {}", text(&r));
        assert!(error(&r).contains("not kept"), "{how}: {}", error(&r));
        let j = w.wait_state(job, "stopped");
        let root = w.place.root();
        assert_eq!(std::fs::read(root.join("Kids/Asha/a.jpg")).unwrap(), a);
        assert!(!root.join("Kids/Asha/b.jpg").exists(), "{how}");
        assert!(w.part_files().is_empty(), "{how}: {:?}", w.part_files());
        assert_eq!(j["doneFiles"], 1, "{how}: {j}");
        // Of someone removed the line says so: the name can be another person's later.
        let by = match how {
            "removed" => "Asha (removed)",
            _ => "Asha",
        };
        let texts = w.history_texts();
        let line = texts
            .iter()
            .find(|t| t.starts_with(&format!("{by} uploaded 1 file")))
            .unwrap_or_else(|| panic!("{how}: {texts:?}"));
        assert!(
            line.contains("may not change that folder any more, after 1 of 3 files"),
            "{how}: {line}"
        );
        assert!(line.contains("what arrived stays"), "{how}: {line}");
        assert!(!line.contains("can be undone"), "{how}: {line}");
        // Nothing more is taken.
        assert_ne!(send_by(&w, &asha, job, 2, b"12345").code, 200);
    }
}

/// The same between two files, with no request of the person any more (a viewer's never gets
/// past the wall): the upload ends by itself, not after ten minutes.
#[test]
fn an_upload_of_a_person_made_a_viewer_ends_without_another_request() {
    let w = world_of(&[], HIDDEN);
    let asha = w.server.person(&w.owner, "Asha", "family", &["Kids/Asha"]);
    let files = json!([file("a.jpg", 5, None), file("b.jpg", 5, None)]);
    let job = w.start_as(&asha, files, "Kids/Asha");
    assert_eq!(send_by(&w, &asha, job, 0, b"12345").code, 200);
    change(&w, "Asha", "viewer");
    let j = w.wait_state(job, "stopped");
    assert_eq!(j["doneFiles"], 1, "{j}");
}

/// A folder taken away between two files: the next request is refused in words.
#[test]
fn a_folder_taken_away_between_two_files_refuses_the_next() {
    let w = world_of(&[], HIDDEN);
    let asha = w.server.person(&w.owner, "Asha", "family", &["Kids/Asha"]);
    let files = json!([file("a.jpg", 5, None), file("b.jpg", 5, None)]);
    let job = w.start_as(&asha, files, "Kids/Asha");
    assert_eq!(send_by(&w, &asha, job, 0, b"12345").code, 200);
    // Behind the pages, which would log Asha out too.
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    conn.execute(
        "UPDATE people SET folders=?1 WHERE name='Asha'",
        [json!(["Work"]).to_string()],
    )
    .unwrap();
    // Refused by the rule, or the upload has ended for it already.
    let r = send_by(&w, &asha, job, 1, b"12345");
    assert!([403, 404].contains(&r.code), "{}", text(&r));
    w.wait_state(job, "stopped");
    assert!(!w.place.root().join("Kids/Asha/b.jpg").exists());
}

// ---- P2: what was carried over ----

fn killed(w: &mut World) {
    let end = Instant::now() + Duration::from_secs(20);
    while w.server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    w.env.clear();
    let now = w.now_file.display().to_string();
    w.env.push(("TIDYDRIVE_FAKE_NOW_FILE", now));
    w.restart();
}

fn upload_line(w: &World) -> Value {
    w.server.get("/api/history", &w.owner).json()["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["kind"] == "uploaded")
        .cloned()
        .expect("an upload line")
}

fn undo(w: &World, line: &Value) {
    let r = w.server.post(
        "/api/files/undo",
        &w.owner,
        &json!({"seq": line["seq"]}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
}

/// A kill right after a file got a numbered name: it is found by device and inode at the name of
/// its `renaming` line, and is in History and Undo.
#[test]
fn a_file_given_a_numbered_name_just_before_a_kill_is_in_history_and_undo() {
    let mut w = world(&[("TIDYDRIVE_FAILPOINT", "upload_named_file:1".into())]);
    let a = noise(10, 3000);
    let job = w.start(json!([file("a.jpg", a.len(), None)]), "Photos");
    let _ = send_as(&w, &w.owner, job, 0, a.len(), a.len(), &a, false);
    killed(&mut w);
    w.wait_state(job, "stopped");
    let at = w.place.root().join("Photos/a (2).jpg");
    assert_eq!(std::fs::read(&at).unwrap(), a);
    let line = upload_line(&w);
    assert_eq!(line["detail"]["files"], 1, "{line}");
    undo(&w, &line);
    assert!(!at.exists());
    assert!(w.place.root().join("Photos/A.JPG").exists());
}

/// The name chosen first was taken in that instant and the file's own name became free, so it
/// got that one; then the kill. The last `renaming` line names it.
#[test]
fn a_file_that_got_its_own_name_back_just_before_a_kill_is_in_history_and_undo() {
    let mut w = world(&[
        ("TIDYDRIVE_FAILPOINT", "upload_named_file:1".into()),
        ("TIDYDRIVE_SLOW", "upload_name_chosen:1200".into()),
    ]);
    let a = noise(10, 3000);
    let job = w.start(json!([file("a.jpg", a.len(), None)]), "Photos");
    let sent = send_later(&w, job, 0, a.clone());
    std::thread::sleep(Duration::from_millis(600));
    let photos = w.place.root().join("Photos");
    std::fs::rename(photos.join("A.JPG"), photos.join("a (2).jpg")).unwrap();
    let _ = sent.join();
    killed(&mut w);
    w.wait_state(job, "stopped");
    assert_eq!(std::fs::read(photos.join("a.jpg")).unwrap(), a);
    let line = upload_line(&w);
    assert_eq!(line["detail"]["files"], 1, "{line}");
    undo(&w, &line);
    assert!(!photos.join("a.jpg").exists());
    assert_eq!(
        std::fs::read(photos.join("a (2).jpg")).unwrap(),
        noise(2, 800)
    );
}

/// A file whose `made` line could not be written: the upload's end finds it by device and
/// inode, so it is in History and Undo without a restart.
#[test]
fn a_file_whose_made_line_could_not_be_written_is_in_history_and_undo() {
    let w = world(&[("TIDYDRIVE_FAILSTEP", "upload_made_line:1".into())]);
    let a = noise(10, 3000);
    let job = w.start(json!([file("a.jpg", a.len(), None)]), "Photos");
    assert_eq!(send(&w, job, 0, &a).code, 200);
    let j = w.wait_state(job, "done");
    assert_eq!(j["doneFiles"], 1, "{j}");
    let line = upload_line(&w);
    assert_eq!(line["detail"]["files"], 1, "{line}");
    undo(&w, &line);
    assert!(!w.place.root().join("Photos/a (2).jpg").exists());
}

/// The program again with a slow walk, and `more` in its environment.
fn slow_walk(w: &mut World, stats: u32, more: &[(&'static str, String)]) {
    let _ = w.server.child.kill();
    let _ = w.server.child.wait();
    let text = std::fs::read_to_string(&w.path).unwrap();
    let slow = text.replace("stats_per_s=10000000", &format!("stats_per_s={stats}"));
    assert_ne!(slow, text);
    std::fs::write(&w.path, slow).unwrap();
    w.env.extend(more.iter().cloned());
    w.restart();
}

fn scanning(w: &World) -> bool {
    w.server.get("/api/progress", &w.owner).json()["state"] == "running"
}

/// A long scan holds the one worker: an upload that gets no file ends after its ten minutes all
/// the same, and one whose only request was dropped ends at once.
#[test]
fn an_idle_upload_ends_while_a_long_scan_runs() {
    let mut w = world(&[]);
    for i in 0..60u64 {
        w.place.put(&format!("Many/f{i}.bin"), &noise(300 + i, 600));
    }
    slow_walk(&mut w, 4, &[("TIDYDRIVE_SLOW", "upload_abort:1".into())]);
    let idle = w.start(json!([file("a.bin", 5, None)]), "Photos");
    let dropped = w.start(json!([file("b.bin", 5, None)]), "Other");
    let r = w.server.post("/api/scan/start", &w.owner, "{}");
    assert_eq!(r.code, 200, "{}", text(&r));
    let r = send(&w, dropped, 0, b"12345");
    assert_eq!(r.code, 400, "{}", text(&r));
    let ends = |job: i64, want: &str| {
        let end = Instant::now() + Duration::from_secs(4);
        while w.job(job)["state"] != want {
            assert!(Instant::now() < end, "{want}: {}", w.job(job));
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(scanning(&w), "the scan was over before {want}");
    };
    ends(dropped, "done");
    assert_eq!(w.job(idle)["state"], "receiving");
    later(&w, 601);
    ends(idle, "stopped");
    // One end each.
    let texts = w.history_texts();
    assert_eq!(texts.iter().filter(|t| t.contains("uploaded")).count(), 2);
    // The program stops at once with the timer (SIGTERM).
    let began = Instant::now();
    let pid = rustix::process::Pid::from_raw(w.server.child.id() as i32).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    assert!(w.server.child.wait().unwrap().success());
    assert!(began.elapsed() < Duration::from_secs(8));
}

/// An upload that ended with nothing open is never read again at a start; one that ended while
/// a file still came is, until its part-file is settled
/// (`an_upload_stopped_while_a_file_is_still_coming_leaves_no_part_file_after_a_kill`).
#[test]
fn a_start_does_not_read_the_journals_of_uploads_that_are_settled() {
    let mut w = world(&[]);
    let job = w.start(json!([file("a.bin", 5, None)]), "Other");
    assert_eq!(send(&w, job, 0, b"12345").code, 200);
    // A line that a start would act on, if it read this journal: `dropped` would follow it.
    let journal = tidydrive::safe::journal::Journal::jobs(&w.config.data_dir);
    let open = json!({"making": {"place": "archive", "dir": hex_of(b"Other"),
        "part": hex_of(b".tidydrive-part-none"), "dev": 1, "ino": 1, "n": 0}});
    journal.add(job, open, 1).unwrap();
    let lines = journal.lines(job).len();
    w.restart();
    assert_eq!(journal.lines(job).len(), lines, "it was read");
    // One of a version before this is read once, and settled then.
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    conn.execute("UPDATE file_jobs SET result='{}' WHERE id=?1", [job])
        .unwrap();
    w.restart();
    let journal = tidydrive::safe::journal::Journal::jobs(&w.config.data_dir);
    assert_eq!(journal.lines(job).len(), lines + 1, "read, and settled");
    let again = json!({"making": {"place": "archive", "dir": hex_of(b"Other"),
        "part": hex_of(b".tidydrive-part-more"), "dev": 1, "ino": 1, "n": 0}});
    journal.add(job, again, 1).unwrap();
    w.restart();
    assert_eq!(journal.lines(job).len(), lines + 2, "not read again");
}

/// What of a file must be on the disk before it gets its name is in one line when the browser
/// sent its modified time; without one, the time is written down when it is known.
#[test]
fn a_file_costs_two_journal_lines_when_its_time_is_known_from_the_start() {
    let w = world(&[]);
    let files = json!([file("a.bin", 5, None), file("b.bin", 5, None)]);
    let job = w.start(files, "Other");
    let journal = tidydrive::safe::journal::Journal::jobs(&w.config.data_dir);
    let before = journal.lines(job).len();
    assert_eq!(send(&w, job, 0, b"12345").code, 200);
    let lines = journal.lines(job);
    let keys = |lines: &[Value]| -> Vec<String> {
        lines
            .iter()
            .flat_map(|l| l.as_object().unwrap().keys().cloned())
            .filter(|k| k != "at")
            .collect()
    };
    assert_eq!(keys(&lines[before..]), ["making", "made"]);
    let sent = send_later(&w, job, 1, b"12345".to_vec());
    assert_eq!(sent.join().unwrap().unwrap().code, 200);
    let more = journal.lines(job);
    assert_eq!(
        keys(&more[lines.len()..lines.len() + 3]),
        ["making", "came", "made"]
    );
}

/// A file still coming when the upload is stopped is not kept, and History says so, once.
#[test]
fn a_file_still_coming_at_the_end_is_counted_as_not_kept() {
    let w = world(&[]);
    let data = noise(61, 300_000);
    let files = json!([file("a.bin", 5, None), file("big.bin", data.len(), None)]);
    let job = w.start(files, "Other");
    assert_eq!(send(&w, job, 0, b"12345").code, 200);
    let mut s = TcpStream::connect(("127.0.0.1", w.port)).unwrap();
    let host = w.server.host();
    let head = format!(
        "POST /api/files/upload?job={job}&n=1&size={} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\n\
         X-TidyDrive: 1\r\nCookie: {}\r\nContent-Length: {}\r\n\r\n",
        data.len(),
        w.owner,
        data.len()
    );
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(&data[..150_000]).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(w.part_files().len(), 1);
    assert_eq!(stop(&w, job).code, 200);
    // The browser goes away: its writer takes the part-file away and finds it counted.
    drop(s);
    let end = Instant::now() + Duration::from_secs(10);
    while !w.part_files().is_empty() {
        assert!(Instant::now() < end, "{:?}", w.part_files());
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(200));
    let line = upload_line(&w);
    let said = line["text"].as_str().unwrap();
    assert!(said.contains("1 file was not kept."), "{said}");
    assert_eq!(line["detail"]["left"], 1, "{line}");
    assert_eq!(w.job(job)["skipped"], 1, "{}", w.job(job));
    let lines = tidydrive::safe::journal::Journal::jobs(&w.config.data_dir).lines(job);
    let left = lines.iter().filter(|l| l.get("left").is_some()).count();
    assert_eq!(left, 1, "{lines:?}");
}

/// The same when the program is killed while the file comes: the start takes the part-file away
/// and says the file was not kept.
#[test]
fn a_file_still_coming_at_a_kill_is_counted_as_not_kept() {
    let mut w = world(&[("TIDYDRIVE_SLOW", "upload_named:9000".into())]);
    let job = w.start(json!([file("a.bin", 3000, None)]), "Other");
    let _sent = send_later(&w, job, 0, noise(62, 3000));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(w.part_files().len(), 1);
    w.restart();
    assert!(w.part_files().is_empty());
    let line = upload_line(&w);
    let said = line["text"].as_str().unwrap();
    assert!(said.contains("1 file was not kept."), "{said}");
}

/// A scan of only some folders (a merge's) runs while an upload into another folder ends: the
/// rows of what arrived, in folders it made too, are in the index soon after that scan, without
/// a whole one.
#[test]
fn a_scan_of_some_folders_during_an_upload_does_not_lose_the_file() {
    // While that scan lists its folder, and while it reads files after that.
    for walk in [true, false] {
        an_upload_during_a_scan_of_some_folders(walk);
    }
}

fn an_upload_during_a_scan_of_some_folders(walk: bool) {
    let mut w = world(&[]);
    for i in 0..4 {
        w.place
            .put(&format!("Many/big{i}.bin"), &noise(400, 2_000_000));
    }
    for i in 0..30u64 {
        w.place.put(&format!("Many/f{i}.bin"), &noise(300 + i, 600));
    }
    scan_free(&w);
    let _ = w.server.child.kill();
    let _ = w.server.child.wait();
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    // As after a clean stop, so that no whole scan is owed.
    conn.execute("DELETE FROM settings WHERE key='program_running'", [])
        .unwrap();
    let run = tidydrive::scan::begin_scoped(&conn, &w.config, &[b"Many".to_vec()])
        .unwrap()
        .expect("a scan of one folder");
    if walk {
        slow_walk(&mut w, 5, &[]);
    } else {
        // New files to read, at 1 MB each second.
        for i in 0..4 {
            w.place
                .put(&format!("Many/new{i}.bin"), &noise(401, 2_000_000));
        }
        let text = std::fs::read_to_string(&w.path).unwrap();
        std::fs::write(&w.path, text.replace("mb_per_s=1000000", "mb_per_s=1")).unwrap();
        slow_walk(&mut w, 1000, &[]);
    }
    let end = Instant::now() + Duration::from_secs(10);
    // Its rows are carried over; it lists its folder now, or reads its files.
    let at = if walk {
        "SELECT phase='walk' AND cursor=1 FROM runs WHERE id=?1"
    } else {
        "SELECT phase IN ('partial','full') FROM runs WHERE id=?1"
    };
    while !conn.query_row(at, [run], |r| r.get::<_, bool>(0)).unwrap() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(20));
    }
    let data = noise(4, 600);
    let files = json!([
        file("top.bin", data.len(), None),
        file("in.bin", data.len(), Some("New/Deep"))
    ]);
    let job = w.start(files, "Other");
    assert_eq!(send(&w, job, 0, &data).code, 200);
    let r = send(&w, job, 1, &data);
    assert_eq!(r.json()["ended"], true, "{}", text(&r));
    assert!(scanning(&w), "the upload ended after the scan");
    w.server
        .wait_for(&w.owner, "/api/progress", |p| p["state"] == "done");
    let over = Instant::now();
    loop {
        let there: i64 = conn
            .query_row(
                "SELECT count(*) FROM files f JOIN dirs d ON d.id=f.dir_id
                   JOIN group_members m ON m.item_id=f.id
                  WHERE f.name IN (CAST('top.bin' AS BLOB),CAST('in.bin' AS BLOB))
                    AND f.status='ok' AND f.generation=?1 AND d.generation=?1",
                [run],
                |r| r.get(0),
            )
            .unwrap();
        if there == 2 {
            break;
        }
        assert!(
            over.elapsed() < Duration::from_secs(30),
            "{there} of 2 files are in the index"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    println!("in the index {:?} after the scan", over.elapsed());
    let runs: i64 = conn
        .query_row("SELECT count(*) FROM runs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(runs, run, "no other scan");
}

/// The right goes after the job's last look and before the name: the look just before the name
/// refuses the file.
#[test]
fn a_right_taken_away_just_before_the_name_refuses_the_file() {
    let w = world_of(&[("TIDYDRIVE_SLOW", "upload_naming:1500".into())], HIDDEN);
    let asha = w.server.person(&w.owner, "Asha", "family", &["Kids/Asha"]);
    let job = w.start_as(&asha, json!([file("a.jpg", 3000, None)]), "Kids/Asha");
    let sent = send_later_as(&w, &asha, job, 0, noise(1, 3000));
    std::thread::sleep(Duration::from_millis(600));
    change(&w, "Asha", "folder");
    let r = sent.join().unwrap().expect("an answer");
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(!w.place.root().join("Kids/Asha/a.jpg").exists());
    assert!(w.part_files().is_empty());
}

/// The target is moved into a hidden folder by hand (a network share) while a file comes: the
/// file does not land there, whether the target is gone or another folder has its name.
#[test]
fn a_target_moved_by_hand_gets_no_file_in_its_new_place() {
    for again in [false, true] {
        let w = world_of(&[("TIDYDRIVE_SLOW", "upload_named:1500".into())], HIDDEN);
        w.place.put("Kids/Asha/Album/k.jpg", &noise(9, 100));
        scan_free(&w);
        w.server
            .wait_for(&w.owner, "/api/progress", |p| p["state"] == "done");
        let asha = w.server.person(&w.owner, "Asha", "family", &["Kids/Asha"]);
        let job = w.start_as(&asha, json!([file("a.jpg", 3000, None)]), "Kids/Asha/Album");
        let sent = send_later_as(&w, &asha, job, 0, noise(1, 3000));
        std::thread::sleep(Duration::from_millis(600));
        let root = w.place.root();
        let (album, there) = (
            root.join("Kids/Asha/Album"),
            root.join("Owner/Private/Album"),
        );
        std::fs::rename(&album, &there).unwrap();
        if again {
            std::fs::create_dir(&album).unwrap();
        }
        let r = sent.join().unwrap().expect("an answer");
        assert_eq!(r.code, 409, "{}", text(&r));
        assert_eq!(
            error(&r),
            "The file was not kept: the folder was moved.",
            "{again}"
        );
        assert!(!there.join("a.jpg").exists());
        assert!(!album.join("a.jpg").exists());
        assert!(w.part_files().is_empty(), "{:?}", w.part_files());
    }
}

/// A file cut by Stop: the answer says that the upload ended, not that the browser stopped.
#[test]
fn a_file_cut_by_stop_is_not_put_on_the_browser() {
    let w = world(&[]);
    let job = w.start(json!([file("big.bin", 300_000, None)]), "Other");
    let mut s = TcpStream::connect(("127.0.0.1", w.port)).unwrap();
    let host = w.server.host();
    let head = format!(
        "POST /api/files/upload?job={job}&n=0&size=300000 HTTP/1.1\r\nHost: {host}\r\n\
         Origin: http://{host}\r\nX-TidyDrive: 1\r\nCookie: {}\r\nContent-Length: 300000\r\n\r\n",
        w.owner
    );
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(&noise(1, 100_000)).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(stop(&w, job).code, 200);
    s.write_all(&noise(1, 100_000)).unwrap();
    let mut came = Vec::new();
    let mut buf = [0u8; 4096];
    while !String::from_utf8_lossy(&came).contains("not kept") {
        let n = s.read(&mut buf).unwrap();
        assert!(n > 0, "{}", String::from_utf8_lossy(&came));
        came.extend_from_slice(&buf[..n]);
    }
    let words = String::from_utf8_lossy(&came).into_owned();
    assert!(
        words.contains("The file was not kept: the upload ended while it came."),
        "{words}"
    );
}

/// A numbered name that is hidden is passed by, there or not: the Plan says the same, a folder
/// and a file arrive under the next name, and nothing is made at the hidden ones.
#[test]
fn numbered_names_pass_by_a_hidden_one() {
    let hidden = "hidden_prefixes=['Kids/Asha/Trip 2019 (2)', 'Kids/Asha/a (2).jpg']";
    let w = world_of(&[], hidden);
    w.place.put("Kids/Asha/Trip 2019/a.jpg", &noise(9, 100));
    w.place.put("Kids/Asha/a.jpg", &noise(9, 100));
    let asha = w.server.person(&w.owner, "Asha", "family", &["Kids/Asha"]);
    let files = json!([file("x.txt", 5, Some("Trip 2019")), file("a.jpg", 5, None)]);
    let lines = || {
        let r = w.plan_as(&asha, files.clone(), "Kids/Asha");
        assert_eq!(r.code, 200, "{}", text(&r));
        r.json()["lines"].to_string()
    };
    let absent = lines();
    assert!(absent.contains("Trip 2019 (3)"), "{absent}");
    assert!(absent.contains("a (3).jpg"), "{absent}");
    let job = w.start_as(&asha, files.clone(), "Kids/Asha");
    for n in 0..2 {
        let r = send_by(&w, &asha, job, n, b"12345");
        assert_eq!(r.code, 200, "{}", text(&r));
    }
    let at = w.place.root().join("Kids/Asha");
    assert_eq!(
        std::fs::read(at.join("Trip 2019 (3)/x.txt")).unwrap(),
        b"12345"
    );
    assert_eq!(std::fs::read(at.join("a (3).jpg")).unwrap(), b"12345");
    for name in ["Trip 2019 (2)", "a (2).jpg"] {
        assert!(!at.join(name).exists(), "{name}");
    }
    // The same words when the hidden ones are there.
    for name in ["Trip 2019 (3)", "Trip 2019 (2)"] {
        let _ = std::fs::remove_dir_all(at.join(name));
    }
    std::fs::remove_file(at.join("a (3).jpg")).unwrap();
    w.place.put("Kids/Asha/Trip 2019 (2)/s.jpg", &noise(9, 100));
    w.place.put("Kids/Asha/a (2).jpg", &noise(9, 100));
    assert_eq!(lines(), absent);
}

/// Stop while the folder of a file is being made: the end waits for it, so the folder is in the
/// upload's History line and its Undo takes it away.
#[test]
fn a_folder_being_made_when_the_upload_is_stopped_is_in_history_and_undo() {
    let w = world(&[("TIDYDRIVE_SLOW", "upload_folders:1500".into())]);
    let job = w.start(json!([file("x.txt", 5, Some("Album"))]), "Other");
    let sent = send_later(&w, job, 0, b"12345".to_vec());
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(stop(&w, job).code, 200);
    let r = sent.join().unwrap().expect("an answer");
    assert_ne!(r.code, 200, "{}", text(&r));
    let album = w.place.root().join("Other/Album");
    assert!(album.is_dir());
    assert!(w.part_files().is_empty(), "{:?}", w.part_files());
    let line = upload_line(&w);
    assert_eq!(
        line["detail"]["items"].as_array().unwrap().len(),
        1,
        "{line}"
    );
    undo(&w, &line);
    assert!(!album.exists());
}

/// An upload that ended done, and the program stopped dead between its line and its row: its
/// row says done too, as the line does, and there is one line.
#[test]
fn an_upload_cut_between_its_line_and_its_end_ends_as_its_line_says() {
    let mut w = world(&[("TIDYDRIVE_FAILPOINT", "upload_end_between:1".into())]);
    let x = noise(90, 3000);
    let job = w.start(json!([file("x.bin", x.len(), None)]), "Other");
    let _ = send_as(&w, &w.owner, job, 0, x.len(), x.len(), &x, false);
    let end = Instant::now() + Duration::from_secs(30);
    while w.server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the failpoint was not reached");
        std::thread::sleep(Duration::from_millis(20));
    }
    w.env.retain(|(k, _)| *k != "TIDYDRIVE_FAILPOINT");
    w.restart();
    let j = w.wait_state(job, "done");
    let conn = tidydrive::db::open(&w.config.db_path()).unwrap();
    let lines: Vec<String> = conn
        .prepare("SELECT text FROM history WHERE kind='uploaded'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(j["message"], json!(lines[0]), "{j}");
}
