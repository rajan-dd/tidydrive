//! Copy to Archive cut off part-way: what its lists say, and what it reads again.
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
        let mut p = test_part(d, "mounted-ro", "exfat");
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

fn started(b: &Bench, path: &Path) {
    let end = Instant::now() + Duration::from_secs(20);
    while !path.exists() {
        assert!(Instant::now() < end, "the first file did not arrive");
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = b;
}

/// A drive pulled part-way: the copy says "the list of files not copied is on the Drives and
/// shares page". The files it never came to must be in that list.
fn pulled(with_a_failed_one: bool) {
    let seq = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(seq.path(), "7\n").unwrap();
    let b = bench(
        1,
        &[
            ("TIDYDRIVE_SLOW", "proof_claim:4000"),
            ("TIDYDRIVE_FAKE_DISKSEQ", seq.path().to_str().unwrap()),
        ],
        |place, drive| match drive {
            None => {
                place.put("Photos/b.jpg", &noise(1, 5000));
            }
            Some((_, d)) => {
                if with_a_failed_one {
                    use std::os::unix::fs::PermissionsExt;
                    put_on(d, "0 locked.jpg", &noise(9, 5300));
                    std::fs::set_permissions(
                        d.join("0 locked.jpg"),
                        std::fs::Permissions::from_mode(0o000),
                    )
                    .unwrap();
                }
                put_on(d, "a.jpg", &noise(3, 5100));
                put_on(d, "b.jpg", &noise(1, 5000));
                put_on(d, "c.jpg", &noise(4, 5200));
                put_on(d, "d.jpg", &noise(5, 5400));
            }
        },
    );
    let plan = b.plan(0, json!({"names": false}));
    let into = b.place.root().join(plan["target"].as_str().unwrap());
    b.press(&plan);
    started(&b, &into.join("a.jpg"));
    // The drive is pulled while b.jpg is compared.
    std::fs::write(seq.path(), "8\n").unwrap();
    let job = b.wait(&plan);
    assert_eq!(job["state"], "stopped", "{job}");
    assert!(!into.join("d.jpg").exists(), "NOT RUN: too quick {job}");
    let said = job["message"].as_str().unwrap();
    assert!(
        said.contains("the list of files not copied is on"),
        "{said}"
    );
    let list = b.server.get(
        &format!("/api/drives/copy/{}/list/not-copied", plan["id"]),
        &b.owner,
    );
    // In the copy's own folder, or kept by TidyDrive.
    let words = match std::fs::read_to_string(into.join("not-copied.csv")) {
        Ok(words) => words,
        Err(_) if list.code == 200 => text(&list),
        Err(_) => panic!(
            "it says there is a list, and there is none. {:?}: {said}",
            b.states(&plan)
        ),
    };
    for n in ["c.jpg", "d.jpg"] {
        assert!(
            words.contains(n),
            "{n} was never copied and is not in the list:\n{words}"
        );
    }
}

#[test]
fn a_copy_cut_by_a_pulled_drive_has_the_list_it_speaks_of() {
    pulled(false);
}

#[test]
fn the_list_of_files_not_copied_of_a_cut_copy_names_the_files_it_never_came_to() {
    pulled(true);
}

/// exFAT, through FUSE: a.bin was copied, TidyDrive stopped, and the drive came back with other
/// content in a.bin, its size and time as before (VeraCrypt does this). Outside a restart nothing
/// on such a drive is trusted by size and time.
#[test]
fn a_file_changed_on_an_exfat_drive_during_a_stop_is_copied() {
    let (mut b, plan) = cut_copy(&[("TIDYDRIVE_FAKE_FUSE", "1")]);
    let a = b.drives[0].join("a.bin");
    let when = std::fs::metadata(&a).unwrap().modified().unwrap();
    std::fs::write(&a, noise(21, 1001)).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&a)
        .unwrap()
        .set_modified(when)
        .unwrap();
    b.start_again(&[("TIDYDRIVE_FAKE_FUSE", "1")]);
    let job = b.wait(&plan);
    assert_eq!(job["state"], "done", "{job}");
    let there = files_below(b.place.root().as_ref());
    assert!(
        there.iter().any(|(_, c)| *c == noise(21, 1001)),
        "the content of a.bin on the drive is nowhere in the Archive, and the copy says: {}",
        job["message"]
    );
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
    /// The states of the job's own list, by name.
    fn states(&self, plan: &Value) -> Vec<(String, String)> {
        self.db()
            .prepare(
                "SELECT rel,state FROM drive_files
                  WHERE scan=(SELECT own_scan FROM drive_copies WHERE id=?1) ORDER BY rel",
            )
            .unwrap()
            .query_map([plan["id"].as_i64().unwrap()], |r| {
                let rel: Vec<u8> = r.get(0)?;
                Ok((String::from_utf8(rel).unwrap(), r.get(1)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}
fn cut_copy(more: &[(&'static str, &str)]) -> (Bench, Value) {
    let mut b = bench(
        1,
        &[
            more,
            &[
                ("TIDYDRIVE_FAILPOINT", "drive_copy_rename:2"),
                ("TIDYDRIVE_SLOW", "proof_claim:1500"),
            ][..],
        ]
        .concat(),
        |place, drive| match drive {
            None => {
                place.put("Photos/b.jpg", &noise(2, 5000));
            }
            Some((_, d)) => {
                put_on(d, "a.bin", &noise(11, 1001));
                put_on(d, "b.bin", &noise(2, 5000));
                put_on(d, "c.bin", &noise(13, 1003));
            }
        },
    );
    // The files the Archive has are left out: these tests are of that way.
    let plan = b.plan(0, json!({"names": false}));
    b.press(&plan);
    b.wait_cut();
    let was = |n: &str, s: &str| (n.to_string(), s.to_string());
    assert_eq!(
        b.states(&plan),
        [
            was("a.bin", "copied"),
            was("b.bin", "have"),
            was("c.bin", "listed")
        ],
        "NOT RUN: the cut did not come where it should"
    );
    (b, plan)
}

/// exFAT, copy with second names into a folder the person picked, stopped after a.bin was copied
/// and gone on with. The person then takes "the second names of this copy" out again: a.bin, whose
/// only place in the Archive is that very file, must not be among them.
#[test]
fn the_only_copy_is_no_second_name_after_a_restart() {
    let env = [("TIDYDRIVE_FAKE_FUSE", "1")];
    let mut b = bench(
        1,
        &[
            env[0],
            ("TIDYDRIVE_FAILPOINT", "drive_copy_rename:2"),
            ("TIDYDRIVE_SLOW", "proof_claim:1500"),
        ],
        |place, drive| match drive {
            None => {
                place.put("Photos/b.jpg", &noise(2, 5000));
            }
            Some((_, d)) => {
                put_on(d, "a.bin", &noise(11, 1001));
                put_on(d, "b.bin", &noise(2, 5000));
                put_on(d, "c.bin", &noise(13, 1003));
                put_on(d, "d.bin", &noise(14, 1004));
            }
        },
    );
    let mut more = json!({"names": true});
    let photos: i64 = b
        .db()
        .query_row(
            "SELECT id FROM dirs WHERE name=CAST('Photos' AS BLOB)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    more["into"] = json!({"dir": photos, "new": []});
    let plan = b.plan(0, more);
    b.press(&plan);
    b.wait_cut();
    b.start_again(&env);
    let job = b.wait(&plan);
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
    assert!(
        b.place.root().join("Photos/a.bin").exists(),
        "the only copy of a.bin went to the Safe Bin as a second name"
    );
    assert_eq!(
        p["count"], 1,
        "a.bin is called a second name of this copy: {job}"
    );
}
