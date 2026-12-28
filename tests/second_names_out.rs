//! "Take the second names out again" never takes the last name of a file.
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
use std::time::{Duration, Instant};

struct Bench {
    place: Place,
    drives: Vec<PathBuf>,
    server: Server,
    owner: String,
    path: PathBuf,
    port: u16,
    _helper: FakeDrives,
}

fn up(port: u16) {
    let end = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn mounts(drives: &[PathBuf]) -> (&'static str, String) {
    let all: Vec<String> = drives.iter().map(|d| d.display().to_string()).collect();
    ("TIDYDRIVE_FAKE_MOUNT", all.join("|"))
}

/// The program with `n` drives, all named "Test Drive", each with its own numbers. `fill` puts
/// what the Archive holds (None) and what each drive holds. The Archive is scanned.
fn bench(
    n: usize,
    env: &[(&'static str, &str)],
    fill: impl Fn(&Place, Option<(usize, &Path)>),
) -> Bench {
    let place = Place::new();
    fill(&place, None);
    let top = place.dir.path().join("drives");
    let drives: Vec<PathBuf> = (0..n).map(|i| top.join(format!("Drive {i}"))).collect();
    let mut listed = Vec::new();
    for (i, d) in drives.iter().enumerate() {
        std::fs::create_dir_all(d).unwrap();
        fill(&place, Some((i, d)));
        let mut p = test_part(
            d,
            "mounted-ro",
            if env.iter().any(|(k, _)| *k == "TIDYDRIVE_FAKE_FUSE") {
                "exfat"
            } else {
                "ext4"
            },
        );
        p["id"] = json!(format!("sd{i}-SER{i}/sd{i}1"));
        p["uuid"] = json!(format!("7E57D71{i}"));
        listed.push(
            json!({"id": format!("sd{i}-SER{i}"), "model": "Test Model", "vendor": "Test",
            "size": 64_000_000_000i64, "health": {"state": "good", "text": "Healthy"},
            "can_eject": true, "parts": [p]}),
        );
    }
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, Vec::new());
    *helper.drives.lock().unwrap() = Value::Array(listed);
    let port = free_port();
    let (path, _) = config_file(
        &place,
        "data",
        port,
        "",
        &format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            socket.display(),
            top.display()
        ),
    );
    let mut all = vec![mounts(&drives)];
    all.extend(env.iter().map(|(k, v)| (*k, v.to_string())));
    let server = launch(&path, port, &all);
    up(port);
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        drives,
        server,
        owner,
        path,
        port,
        _helper: helper,
    }
}

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

impl Bench {
    fn part(&self, i: usize) -> Value {
        self.server.get("/api/drives", &self.owner).json()["drives"][i]["parts"][0].clone()
    }
    fn post(&self, path: &str, body: Value) -> Reply {
        self.server.post(path, &self.owner, &body.to_string())
    }
    fn plan(&self, i: usize, more: Value) -> Value {
        let mut body = json!({"part": self.part(i)["key"]});
        for (k, v) in more.as_object().unwrap() {
            body[k] = v.clone();
        }
        let r = self.post("/api/drives/plan", body);
        assert_eq!(r.code, 200, "{}", text(&r));
        r.json()
    }
    fn press(&self, plan: &Value) -> Value {
        let r = self.post("/api/drives/copy", json!({"id": plan["id"]}));
        assert_eq!(r.code, 200, "{}", text(&r));
        r.json()
    }
    fn wait(&self, plan: &Value) -> Value {
        wait_copy(&self.server, &self.owner, plan["id"].as_i64().unwrap())
    }
    fn db(&self) -> rusqlite::Connection {
        let db =
            rusqlite::Connection::open(self.place.dir.path().join("data/tidydrive.db")).unwrap();
        db.busy_timeout(Duration::from_secs(20)).unwrap();
        db
    }
}

impl Bench {
    /// Waits until the failpoint stopped the program dead.
    fn wait_cut(&mut self) {
        let end = Instant::now() + Duration::from_secs(30);
        while self.server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the failpoint was not reached");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn start_again(&mut self, env: &[(&'static str, &str)]) {
        self.server = {
            let mut all = vec![mounts(&self.drives)];
            all.extend(env.iter().map(|(k, v)| (*k, v.to_string())));
            launch(&self.path, self.port, &all)
        };
        up(self.port);
        self.owner = self.server.login();
    }
}

const FUSE: (&str, &str) = ("TIDYDRIVE_FAKE_FUSE", "1");
const CUT: (&str, &str) = ("TIDYDRIVE_FAILPOINT", "drive_copy_rename:2");
type Env = Vec<(&'static str, &'static str)>;

fn photos(b: &Bench) -> Value {
    let id: i64 = b
        .db()
        .query_row(
            "SELECT id FROM dirs WHERE name=CAST('Photos' AS BLOB)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    json!({"names": true, "into": {"dir": id, "new": []}})
}

/// Two equal files where `equal`, then a third that the copy is cut at.
fn world(env: &Env, equal: bool) -> Bench {
    bench(1, env, |place, drive| match drive {
        None => {
            place.put("Photos/old.jpg", &noise(2, 5000));
        }
        Some((_, d)) => {
            put_on(d, "a.bin", &noise(11, 1001));
            if equal {
                put_on(d, "b.bin", &noise(11, 1001));
            }
            put_on(d, "y.bin", &noise(13, 1003));
            put_on(d, "z.bin", &noise(14, 1004));
        }
    })
}

fn links(b: &Bench) -> Vec<(String, String, String)> {
    let s = |v: Option<Vec<u8>>| String::from_utf8(v.unwrap_or_default()).unwrap();
    b.db()
        .prepare("SELECT path,named,state FROM drive_copy_links ORDER BY n")
        .unwrap()
        .query_map([], |r| Ok((s(r.get(0)?), s(r.get(1)?), r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// Takes the second names out again, and says whether `content` is still in the Archive outside
/// the Safe Bin.
fn out_keeps(b: &Bench, plan: &Value, content: &[u8], job: &Value) {
    let r = b.post(
        &format!("/api/drives/copy/{}/names/out", plan["id"]),
        json!({}),
    );
    let p = r.json();
    if r.code == 200 {
        let run = json!({"plan": p["id"], "confirm": p["button"], "typed": "MOVE"});
        let r = b.post("/api/cleanup/run", run);
        assert_eq!(r.code, 200, "{}", text(&r));
        std::thread::sleep(Duration::from_secs(2));
    }
    let left: Vec<String> = files_below(b.place.root().as_ref())
        .into_iter()
        .filter(|(p, c)| c == content && !p.to_string_lossy().contains(".tidydrive"))
        .map(|(p, _)| p.display().to_string())
        .collect();
    assert!(
        !left.is_empty(),
        "the last name of it went to the Safe Bin as a second name: {:?}; {job}; {p}",
        links(b)
    );
}

fn restart_case(env: Env, picked: bool, equal: bool, between: impl Fn(&Bench, &Path)) {
    let mut first = env.clone();
    first.push(CUT);
    // Long enough that what was done is saved before the cut.
    first.push(("TIDYDRIVE_SLOW", "proof_claim:1500"));
    let mut b = world(&first, equal);
    let more = if picked {
        photos(&b)
    } else {
        json!({"names": true})
    };
    let plan = b.plan(0, more);
    let into = if picked {
        b.place.root().join("Photos")
    } else {
        b.place.root().join(plan["target"].as_str().unwrap())
    };
    b.press(&plan);
    b.wait_cut();
    between(&b, &into);
    b.start_again(&env);
    let job = b.wait(&plan);
    assert_eq!(job["state"], "done", "{job}");
    out_keeps(&b, &plan, &noise(11, 1001), &job);
}

/// The original's time is another, its content the same.
fn touch(b: &Bench, _: &Path) {
    let f = std::fs::File::options()
        .write(true)
        .open(b.drives[0].join("a.bin"))
        .unwrap();
    f.set_modified(std::time::SystemTime::now() - Duration::from_secs(5000))
        .unwrap();
}

#[test]
fn equal_files_fuse_own() {
    restart_case(vec![FUSE], false, true, |_, _| {});
}
#[test]
fn equal_files_fuse_picked() {
    restart_case(vec![FUSE], true, true, |_, _| {});
}
#[test]
fn touched_fuse_own() {
    restart_case(vec![FUSE], false, false, touch);
}
#[test]
fn touched_ext4_own() {
    restart_case(vec![], false, false, touch);
}
#[test]
fn touched_ext4_picked() {
    restart_case(vec![], true, false, touch);
}
/// Only its rights changed.
#[test]
fn rights_changed_ext4_own() {
    use std::os::unix::fs::PermissionsExt;
    restart_case(vec![], false, false, |b, _| {
        std::fs::set_permissions(
            b.drives[0].join("a.bin"),
            std::fs::Permissions::from_mode(0o640),
        )
        .unwrap();
    });
}
/// The first of two equal files is taken out of the copy's folder during the stop.
#[test]
fn equal_first_removed_in_archive_ext4_own() {
    restart_case(vec![], false, true, |_, into| {
        std::fs::remove_file(into.join("a.bin")).unwrap()
    });
}
#[test]
fn equal_first_removed_in_archive_fuse_own() {
    restart_case(vec![FUSE], false, true, |_, into| {
        std::fs::remove_file(into.join("a.bin")).unwrap()
    });
}
#[test]
fn control_equal_ext4_own() {
    restart_case(vec![], false, true, |_, _| {});
}

/// No restart at all: the person's own file with that name and content stands in the picked folder.
#[test]
fn own_file_in_a_picked_folder_no_restart() {
    let b = bench(1, &[], |place, drive| match drive {
        None => {
            place.put("Photos/old.jpg", &noise(11, 1001));
        }
        Some((_, d)) => {
            put_on(d, "old.jpg", &noise(11, 1001));
            put_on(d, "y.bin", &noise(13, 1003));
        }
    });
    let plan = b.plan(0, photos(&b));
    b.press(&plan);
    let job = b.wait(&plan);
    out_keeps(&b, &plan, &noise(11, 1001), &job);
}

/// Cut right after the naming (nothing written down of it), twice.
fn cut_after_name(env: Env, picked: bool) {
    let mut first = env.clone();
    first.push(("TIDYDRIVE_FAILPOINT", "drive_copy_rename_done:1"));
    let mut b = world(&first, false);
    let more = if picked {
        photos(&b)
    } else {
        json!({"names": true})
    };
    let plan = b.plan(0, more);
    b.press(&plan);
    b.wait_cut();
    // It is cut again before it may even answer.
    let mut all = vec![mounts(&b.drives)];
    all.extend(first.iter().map(|(k, v)| (*k, v.to_string())));
    b.server = launch(&b.path, b.port, &all);
    b.wait_cut();
    b.start_again(&env);
    let job = b.wait(&plan);
    out_keeps(&b, &plan, &noise(11, 1001), &job);
}
#[test]
fn cut_after_name_twice_fuse_picked() {
    cut_after_name(vec![FUSE], true);
}
#[test]
fn cut_after_name_twice_ext4_picked() {
    cut_after_name(vec![], true);
}
#[test]
fn cut_after_name_twice_fuse_own() {
    cut_after_name(vec![FUSE], false);
}

/// A picked folder is in the index, so the second name just made is in it too, at once.
#[test]
fn equal_first_removed_in_archive_fuse_picked() {
    restart_case(vec![FUSE], true, true, |_, into| {
        std::fs::remove_file(into.join("a.bin")).unwrap()
    });
}
#[test]
fn equal_first_removed_in_archive_ext4_picked() {
    restart_case(vec![], true, true, |_, into| {
        std::fs::remove_file(into.join("a.bin")).unwrap()
    });
}

/// As `restart_case`, with a scan of another drive waiting behind the copy when the program is
/// cut: at the next start that scan goes first and lists what the copy brought (`list_now`), so the
/// copy that goes on finds its own files in the index.
fn behind_a_scan(
    env: Env,
    picked: bool,
    equal: bool,
    cut: (&'static str, &'static str),
    between: impl Fn(&Bench, &Path),
) {
    let mut first = env.clone();
    first.push(cut);
    first.push(("TIDYDRIVE_SLOW", "proof_claim:1500,drive_copy_begins:1500"));
    let mut b = bench(2, &first, |place, drive| match drive {
        None => {
            place.put("Photos/old.jpg", &noise(2, 5000));
        }
        Some((0, d)) => {
            put_on(d, "a.bin", &noise(11, 1001));
            if equal {
                put_on(d, "b.bin", &noise(11, 1001));
            }
            put_on(d, "y.bin", &noise(13, 1003));
            put_on(d, "z.bin", &noise(14, 1004));
        }
        Some((_, d)) => {
            put_on(d, "q.bin", &noise(33, 1033));
        }
    });
    let more = if picked {
        photos(&b)
    } else {
        json!({"names": true})
    };
    let plan = b.plan(0, more);
    let into = if picked {
        b.place.root().join("Photos")
    } else {
        b.place.root().join(plan["target"].as_str().unwrap())
    };
    let other = b.part(1)["key"].clone();
    b.press(&plan);
    let r = b.post("/api/drives/scan", json!({"part": other}));
    assert_eq!(r.code, 200, "{}", text(&r));
    b.wait_cut();
    between(&b, &into);
    b.start_again(&env);
    let job = b.wait(&plan);
    assert_eq!(job["state"], "done", "{job}");
    out_keeps(&b, &plan, &noise(11, 1001), &job);
}
const NAMED: (&str, &str) = ("TIDYDRIVE_FAILPOINT", "drive_copy_rename_done:1");

#[test]
fn scan_first_cut_after_name_ext4_own() {
    behind_a_scan(vec![], false, false, NAMED, |_, _| {});
}
#[test]
fn scan_first_cut_after_name_ext4_picked() {
    behind_a_scan(vec![], true, false, NAMED, |_, _| {});
}
#[test]
fn scan_first_equal_fuse_own() {
    behind_a_scan(vec![FUSE], false, true, CUT, |_, _| {});
}
#[test]
fn scan_first_equal_fuse_picked() {
    behind_a_scan(vec![FUSE], true, true, CUT, |_, _| {});
}
#[test]
fn scan_first_equal_ext4_own() {
    behind_a_scan(vec![], false, true, CUT, |_, _| {});
}
#[test]
fn scan_first_equal_first_removed_ext4_own() {
    behind_a_scan(vec![], false, true, CUT, |_, into| {
        std::fs::remove_file(into.join("a.bin")).unwrap()
    });
}
#[test]
fn scan_first_equal_first_removed_fuse_own() {
    behind_a_scan(vec![FUSE], false, true, CUT, |_, into| {
        std::fs::remove_file(into.join("a.bin")).unwrap()
    });
}

/// No restart: the file a second name was made of is taken away by the person, on the computer.
#[test]
fn the_named_file_is_gone_then_out() {
    let b = bench(1, &[], |place, drive| match drive {
        None => {
            place.put("Photos/old.jpg", &noise(11, 1001));
        }
        Some((_, d)) => {
            put_on(d, "a.bin", &noise(11, 1001));
            put_on(d, "y.bin", &noise(13, 1003));
        }
    });
    let plan = b.plan(0, json!({"names": true}));
    b.press(&plan);
    let job = b.wait(&plan);
    std::fs::remove_file(b.place.root().join("Photos/old.jpg")).unwrap();
    out_keeps(&b, &plan, &noise(11, 1001), &job);
}
