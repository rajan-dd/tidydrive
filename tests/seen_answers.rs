//! No answer names, counts or hints at something its reader may not see (03 section 10, rulings
//! I and AZ): what is outside their own and the shared folders, and what is at or below a hidden
//! prefix, for a viewer of everything too. Two Archives are made that are the same but for what
//! the reader may not see, and every route the reader may use is asked in both: the answers must
//! be the same. An id of a thing they may not see answers as an id that is not there.
//! Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};

const HIDDEN: &str =
    "hidden_prefixes=['Owner/Private', 'Kids/Asha/Diary', 'Shared/Sealed', 'Shared/note.txt']";

/// Names that are in the Archive only where the reader may not see them.
const HIDDEN_WORDS: [&str; 5] = ["Private", "Diary", "Sealed", "sesame", "note.txt"];
const OTHERS_WORDS: [&str; 3] = ["Ravi", "Work", "teapot"];

/// What an Archive holds beside what everyone in the test sees.
#[derive(Clone, Copy, PartialEq)]
enum Beside {
    Nothing,
    /// Things below hidden prefixes: the owner's.
    Hidden,
    /// These, and the folders of other people: outside what Asha and Neha are shown.
    HiddenAndOthers,
}

struct World {
    server: Server,
    config: tidydrive::config::Config,
    owner: String,
    /// Family: Kids/Asha, and Shared.
    asha: String,
    /// A viewer of the same.
    neha: String,
    /// A viewer of everything.
    tara: String,
    place: Place,
}

fn world(beside: Beside) -> World {
    let place = Place::new();
    // What everyone sees. The folders Kids and Owner hold it, so they are there in all worlds.
    place.put("Kids/Asha/Album/lone.jpg", &noise(1, 3000));
    place.put("Kids/Asha/Album/named.jpg", &noise(2, 4000));
    place.put("Kids/Asha/Old/one.jpg", &noise(3, 5000));
    place.put("Kids/Asha/Old/two.jpg", &noise(4, 6000));
    place.put("Kids/Asha/Old/empty.txt", b"");
    place.put("Kids/Asha/Part/one.jpg", &noise(3, 5000));
    place.put("Kids/Asha/Part/own.jpg", &noise(5, 2000));
    place.put("Kids/Asha/Gone/away.jpg", &noise(6, 7000));
    place.put("Kids/Asha/Gone/stays.jpg", &noise(7, 7100));
    place.put("Kids/Asha/Bare/lone2.jpg", &noise(21, 3300));
    place.put("Shared/Best/one.jpg", &noise(3, 5000));
    place.put("Shared/Best/two.jpg", &noise(4, 6000));
    place.put("Shared/Plain/three.jpg", &noise(8, 1000));
    place.put("Owner/open.jpg", &noise(9, 1500));
    if beside != Beside::Nothing {
        // Another name and a copy of what is in sight, a folder inside a folder, a Main folder.
        place.link(
            "Kids/Asha/Album/named.jpg",
            "Kids/Asha/Diary/sesame-named.jpg",
        );
        place.put("Kids/Asha/Diary/sesame-copy.jpg", &noise(1, 3000));
        place.put("Kids/Asha/Diary/Deep/sesame.txt", &noise(10, 900));
        place.put("Shared/Sealed/sesame-three.jpg", &noise(8, 1000));
        place.put("Shared/Sealed/binned-sesame.jpg", &noise(11, 1100));
        place.put("Shared/note.txt", &noise(12, 1200));
        place.put("Owner/Private/Safe/sesame-lone2.jpg", &noise(21, 3300));
        place.put("Owner/Private/Safe/sesame-stays.jpg", &noise(7, 7100));
        place.put("Owner/Private/Bare/lone2.jpg", &noise(21, 3300));
    }
    if beside == Beside::HiddenAndOthers {
        place.link("Kids/Asha/Album/lone.jpg", "Kids/Ravi/teapot-lone.jpg");
        place.put("Kids/Ravi/teapot-two.jpg", &noise(5, 2000));
        place.put("Kids/Ravi/teapot-three.jpg", &noise(8, 1000));
        place.put("Kids/Ravi/teapot-binned.jpg", &noise(13, 1300));
        place.put("Work/teapot.jpg", &noise(2, 4000));
        place.put("Work/Deep/teapot.txt", &noise(14, 1400));
    }
    let (server, config) = serve_root(&place, HIDDEN, &safety_extra(""), &[]);
    let owner = server.login();
    server.scan(&owner);
    // The pass over what changes below ends in a later second than the scan.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let shared = server.post("/api/people/shared", &owner, r#"{"folders":["Shared"]}"#);
    assert_eq!(shared.code, 200);
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let neha = server.person(&owner, "Neha", "viewer", &["Kids/Asha"]);
    let tara = server.person(&owner, "Tara", "viewer", &[]);
    let w = World {
        server,
        config,
        owner,
        asha,
        neha,
        tara,
        place,
    };
    w.main("Shared/Best");
    // A folder of hers and one in the shared folder that is left alone and protected.
    w.bin("Kids/Asha/Gone/away.jpg");
    if beside != Beside::Nothing {
        w.main("Owner/Private/Safe");
        w.main("Kids/Asha/Diary/Deep");
        w.bin("Shared/Sealed/binned-sesame.jpg");
    }
    if beside == Beside::HiddenAndOthers {
        w.main("Kids/Ravi");
        w.bin("Kids/Ravi/teapot-binned.jpg");
    }
    // Every world is asked after its folders were looked at again, not some before it.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let owed = || -> bool {
        w.conn()
            .query_row("SELECT EXISTS(SELECT 1 FROM changed_dirs)", [], |r| {
                r.get(0)
            })
            .unwrap()
    };
    while owed() || tidydrive::scan::owed::pass_due(&w.conn()).unwrap() {
        assert!(std::time::Instant::now() < end, "still owed");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    w
}

impl World {
    fn conn(&self) -> rusqlite::Connection {
        tidydrive::db::open(&self.config.db_path()).unwrap()
    }
    fn dir(&self, path: &str) -> i64 {
        let conn = self.conn();
        let root = tidydrive::scan::root_id(&conn, &self.config).unwrap();
        tidydrive::db::dir_at(&conn, root, path.as_bytes())
            .unwrap()
            .unwrap_or_else(|| panic!("{path} is not in the index"))
    }
    fn file(&self, path: &str) -> i64 {
        let (dir, name) = path.rsplit_once('/').unwrap();
        self.conn()
            .query_row(
                "SELECT id FROM files WHERE dir_id=?1 AND CAST(name AS TEXT)=?2 AND status<>'gone'",
                rusqlite::params![self.dir(dir), name],
                |r| r.get(0),
            )
            .unwrap_or_else(|e| panic!("{path}: {e}"))
    }
    /// The finding a file is in, and the file, as the pages name one copy.
    fn copy_of(&self, path: &str) -> (i64, i64) {
        let item = self.file(path);
        let group = self
            .conn()
            .query_row(
                "SELECT m.group_id FROM group_members m JOIN groups g ON g.id=m.group_id
                  WHERE m.item_id=?1 AND g.kind='file'",
                [item],
                |r| r.get(0),
            )
            .unwrap_or_else(|e| panic!("{path}: {e}"));
        (group, item)
    }
    fn main(&self, path: &str) {
        let r = self.server.post(
            "/api/main/set",
            &self.owner,
            &json!({"dir": self.dir(path), "main": true}).to_string(),
        );
        assert_eq!(r.code, 200, "{path}: {}", body(&r));
    }
    fn bin(&self, path: &str) {
        self.bin_all(&[path]);
    }
    /// These go in one batch.
    fn bin_all(&self, paths: &[&str]) {
        let things: Vec<Value> = paths.iter().map(|p| rel(p)).collect();
        let plan = self.server.post(
            "/api/cleanup/plan",
            &self.owner,
            &json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string(),
        );
        assert_eq!(plan.code, 200, "{paths:?}: {}", body(&plan));
        let plan = plan.json();
        let ran = self.server.post(
            "/api/cleanup/run",
            &self.owner,
            &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
        );
        assert_eq!(ran.code, 200, "{paths:?}: {}", body(&ran));
        for path in paths {
            assert!(!self.place.root().join(path).exists(), "{path}");
        }
    }

    /// Everything one person may read, and the Plans they may ask for, about what is in sight.
    fn ask_all(&self, who: &str) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        let get = |name: &str, route: String, out: &mut Vec<(String, Value)>| {
            out.push((format!("GET {name}"), said(&self.server.get(&route, who))));
        };
        for route in [
            "/api/me",
            "/api/progress",
            "/api/safety-line",
            "/api/safebin",
            "/api/safebin?only=in_bin",
            "/api/notes",
            "/api/copy/jobs",
            "/api/copy/mains",
            "/api/copy/queue",
            "/api/copy/jobs/1",
            "/api/drives",
            "/api/places",
            "/api/place/list?place=bin",
            "/api/files/jobs",
            "/api/home",
            "/api/findings?min=0",
            "/api/findings?min=0&left=1",
            "/api/protected",
            "/api/leave-alone",
            "/api/homes",
            "/api/plan",
            "/api/plan?probably=1",
            "/api/trust",
            "/api/spotcheck",
            "/api/exports",
            "/api/advanced/runs",
            "/api/advanced/skipped",
            "/api/restore-points",
            "/api/search?q=jpg",
            "/api/search?q=sesame",
            "/api/search?q=teapot",
            "/api/search?q=a",
        ] {
            get(route, route.into(), &mut out);
        }
        for path in [
            "",
            "Kids",
            "Kids/Asha",
            "Kids/Asha/Album",
            "Kids/Asha/Old",
            "Kids/Asha/Part",
            "Kids/Asha/Gone",
            "Kids/Asha/Bare",
            "Shared",
            "Shared/Best",
            "Shared/Plain",
        ] {
            let id = self.dir(path);
            for (route, tail) in [
                ("tree", ""),
                ("tree", "/rows"),
                ("tree", "/rows?sort=size"),
                ("tree", "/proof"),
                ("folders", ""),
                ("by-folder", ""),
                ("panel", ""),
                ("panel", "?counts=1&sort=size"),
                ("panel", "?only=1"),
                ("panel", "?hideBin=1"),
                ("copies/folder", ""),
            ] {
                get(
                    &format!("{route}{tail} of {path:?}"),
                    format!("/api/{route}/{id}{tail}"),
                    &mut out,
                );
            }
            get(
                &format!("folders linked with {path:?}"),
                format!("/api/folders/linked?dir={id}"),
                &mut out,
            );
            for other in ["Kids/Asha/Old", "Shared"] {
                let with = self.dir(other);
                get(
                    &format!("compare {path:?} with {other}"),
                    format!("/api/compare/{id}/{with}"),
                    &mut out,
                );
                get(
                    &format!("panel {path:?} against {other}"),
                    format!("/api/panel/{id}?vs={with}"),
                    &mut out,
                );
            }
        }
        for path in [
            "Kids/Asha/Album/lone.jpg",
            "Kids/Asha/Album/named.jpg",
            "Kids/Asha/Old/one.jpg",
            "Kids/Asha/Bare/lone2.jpg",
            "Shared/Plain/three.jpg",
        ] {
            let id = self.file(path);
            for route in ["file/", "copies/file/"] {
                get(
                    &format!("{route} {path}"),
                    format!("/api/{route}{id}"),
                    &mut out,
                );
            }
            get(
                &format!("view {path}"),
                format!("/api/view?place=archive&id=f{id}&what=1"),
                &mut out,
            );
        }
        for path in ["Kids/Asha", "Kids/Asha/Old", "Kids/Asha/Bare", "Shared"] {
            let id = self.dir(path);
            for (route, form) in [
                ("/api/main/preview", json!({"dir": id, "main": true})),
                (
                    "/api/cleanup/plan",
                    json!({"ask": {"kind": "folder", "dir": id}, "days": 30}),
                ),
                (
                    "/api/cleanup/plan",
                    json!({"ask": {"kind": "only_copy", "item_kind": "folder", "item": id}, "days": 30}),
                ),
                (
                    "/api/copy/plan",
                    json!({"kind": "gather", "dir": id, "other": self.dir("Shared/Best")}),
                ),
                ("/api/selection", json!({"dirs": [id], "files": []})),
            ] {
                let r = self.server.post(route, who, &form.to_string());
                out.push((format!("POST {route} {path}"), said(&r)));
            }
        }
        out
    }
}

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

fn body(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

/// An answer as it is compared: its status, and its words and figures without ids and times.
fn said(r: &Reply) -> Value {
    let mut v = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
    plain(&mut v);
    json!({"code": r.code, "body": v})
}

fn plain(v: &mut Value) {
    const OWN: [&str; 32] = [
        "id",
        "dir",
        "item",
        "group",
        "whereDir",
        "secondNameDir",
        "chiefMainDir",
        "batch",
        "movedAt",
        "purgeAfter",
        "purge_after",
        "next_purge",
        "batchCreated",
        "scanAt",
        "lastScan",
        "from",
        "started",
        "finished",
        "created",
        "at",
        "expires",
        "modified",
        "free",
        "changed",
        "limitMbPerS",
        "mbPerS",
        "n",
        "size_on_disk",
        "hash",
        "inode",
        "fullPath",
        "checking",
    ];
    match v {
        Value::Object(o) => {
            for k in OWN {
                if o.get(k).is_some_and(|x| !x.is_object() && !x.is_array()) {
                    o.insert(k.into(), Value::Null);
                }
            }
            // By the id of each batch, which begins with its time: they stay in their order.
            if let Some(Value::Object(by_id)) = o.get("batches") {
                let in_order: std::collections::BTreeMap<_, _> = by_id.iter().collect();
                let figures = in_order.into_values().cloned().collect();
                o.insert("batches".into(), figures);
            }
            o.values_mut().for_each(plain);
        }
        Value::Array(a) => a.iter_mut().for_each(plain),
        // The place of the disk's free bytes in a Plan's words.
        Value::String(s) if s.contains(" free") => *s = "(space)".into(),
        _ => {}
    }
}

/// Where two answers differ, in a few words each.
fn differs(at: &str, a: &Value, b: &Value, out: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let keys: std::collections::BTreeSet<&String> = x.keys().chain(y.keys()).collect();
            for k in keys {
                let none = Value::Null;
                differs(
                    &format!("{at}.{k}"),
                    x.get(k).unwrap_or(&none),
                    y.get(k).unwrap_or(&none),
                    out,
                );
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (x, y)) in x.iter().zip(y).enumerate() {
                differs(&format!("{at}[{i}]"), x, y, out);
            }
        }
        _ if a == b => {}
        _ => out.push(format!("{at}: {a} without it, {b} with it")),
    }
}

/// Every answer of the two worlds side by side; what differs, or names a thing out of sight.
fn compare(plain: &[(String, Value)], full: &[(String, Value)], words: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for ((name, a), (_, b)) in plain.iter().zip(full) {
        // The one answer that is another on purpose: a Main folder around a hidden one is
        // refused, in words that do not say why (UI review round 3, R3-2; that a refusal is there
        // is accepted).
        if b["body"]["error"] == "This folder cannot be made a Main folder. Ask Sam." {
            continue;
        }
        let mut d = Vec::new();
        differs("", &a["body"], &b["body"], &mut d);
        if a["code"] != b["code"] {
            d.push(format!(
                "code {} without it, {} with it",
                a["code"], b["code"]
            ));
        }
        let text = b["body"].to_string();
        for w in words {
            if text.contains(w) {
                d.push(format!("it names {w}"));
            }
        }
        out.extend(d.into_iter().map(|d| format!("{name} {d}")));
    }
    out
}

#[test]
fn every_answer_is_the_same_with_and_without_what_its_reader_may_not_see() {
    let (nothing, hidden, others) = (
        world(Beside::Nothing),
        world(Beside::Hidden),
        world(Beside::HiddenAndOthers),
    );
    let mut found = Vec::new();
    let all_words: Vec<&str> = HIDDEN_WORDS.iter().chain(&OTHERS_WORDS).copied().collect();
    let family = (nothing.ask_all(&nothing.asha), others.ask_all(&others.asha));
    let some = (nothing.ask_all(&nothing.neha), others.ask_all(&others.neha));
    let all = (nothing.ask_all(&nothing.tara), hidden.ask_all(&hidden.tara));
    // The test asks what they may use: each of these is answered.
    assert!(family.0.iter().filter(|a| a.1["code"] == 200).count() > 50);
    assert!(all.0.iter().filter(|a| a.1["code"] == 200).count() > 150);
    for (who, (plain, full), words) in [
        ("family", family, all_words.as_slice()),
        ("a viewer of some folders", some, all_words.as_slice()),
        ("a viewer of everything", all, HIDDEN_WORDS.as_slice()),
    ] {
        for line in compare(&plain, &full, words) {
            found.push(format!("{who}: {line}"));
        }
    }
    let n = found.len();
    found.truncate(400);
    assert!(found.is_empty(), "{n} answers tell:\n{}", found.join("\n"));
}

/// The figures of each batch ("Put back all of these") are of what the reader sees and may put
/// back, also in a batch with things out of sight; a batch of only such things is not there.
#[test]
fn the_figures_of_a_batch_leave_out_what_its_reader_may_not_see() {
    let w = world(Beside::HiddenAndOthers);
    w.bin_all(&[
        "Kids/Asha/Album/lone.jpg",
        "Kids/Asha/Diary/sesame-copy.jpg",
        "Kids/Ravi/teapot-three.jpg",
    ]);
    let of = |who: &str| w.server.get("/api/safebin", who).json();
    let batch_of = |bin: &Value, path: &str| -> String {
        let items = bin["items"].as_array().unwrap();
        let item = items.iter().find(|i| i["path"] == path);
        let item = item.unwrap_or_else(|| panic!("{path} is not listed: {bin}"));
        item["batch"].as_str().unwrap().to_string()
    };
    let owner = of(&w.owner);
    let mixed = batch_of(&owner, "Kids/Asha/Album/lone.jpg");
    assert_eq!(owner["batches"][&mixed], json!({"waiting": 3, "upTo": 2}));
    assert_eq!(owner["batches"].as_object().unwrap().len(), 4, "{owner}");

    let asha = of(&w.asha);
    let gone = batch_of(&asha, "Kids/Asha/Gone/away.jpg");
    let mut want = json!({});
    want[&mixed] = json!({"waiting": 1, "upTo": 0});
    want[&gone] = json!({"waiting": 1, "upTo": 0});
    assert_eq!(asha["batches"], want, "{asha}");
    for path in [
        "Shared/Sealed/binned-sesame.jpg",
        "Kids/Ravi/teapot-binned.jpg",
    ] {
        let id = batch_of(&owner, path);
        for who in [&w.asha, &w.neha] {
            assert!(!of(who).to_string().contains(&id), "{path}");
        }
    }
    // A viewer puts nothing back.
    for who in [&w.neha, &w.tara] {
        assert_eq!(of(who)["batches"], json!({}));
    }
}

/// The same for the Plan of copies chosen in their findings, and for the two routes that set a
/// label, which change what they are asked of: each world is asked once, at its end.
#[test]
fn chosen_copies_and_new_labels_answer_the_same_too() {
    let ask = |w: &World, who: &str| {
        let mut out = Vec::new();
        for chosen in [
            &["Kids/Asha/Old/one.jpg"][..],
            &["Kids/Asha/Part/one.jpg", "Kids/Asha/Old/two.jpg"],
            &["Kids/Asha/Old/one.jpg", "Kids/Asha/Part/one.jpg"],
            &["Shared/Best/one.jpg"],
        ] {
            let members: Vec<(i64, i64)> = chosen.iter().map(|p| w.copy_of(p)).collect();
            let form = json!({"ask": {"kind": "members", "members": members}, "days": 30});
            let r = w.server.post("/api/cleanup/plan", who, &form.to_string());
            out.push((format!("members {chosen:?}"), said(&r)));
        }
        // Kids/Asha is last and is not taken back: a hidden Main folder in it refuses it, which is
        // accepted (`compare`).
        for (path, back) in [
            ("Kids/Asha/Old", true),
            ("Kids/Asha/Bare", true),
            ("Shared", true),
            ("Kids/Asha", false),
        ] {
            for (route, key, on, off) in [
                ("/api/main/set", "main", json!(true), json!(false)),
                ("/api/homes/set", "label", json!("home"), json!("undecided")),
            ] {
                for value in [Some(on), back.then_some(off)].into_iter().flatten() {
                    let form = json!({"dir": w.dir(path), key: value});
                    let r = w.server.post(route, who, &form.to_string());
                    out.push((format!("{route} {path} {value}"), said(&r)));
                }
            }
        }
        out
    };
    let mut found = Vec::new();
    for person in ["family", "a viewer of some folders"] {
        let of = |w: &World| match person {
            "family" => ask(w, &w.asha),
            _ => ask(w, &w.neha),
        };
        let (plain, full) = (
            of(&world(Beside::Nothing)),
            of(&world(Beside::HiddenAndOthers)),
        );
        if person == "family" {
            assert!(
                plain.iter().filter(|a| a.1["code"] == 200).count() > 8,
                "{plain:?}"
            );
        }
        let words: Vec<&str> = HIDDEN_WORDS.iter().chain(&OTHERS_WORDS).copied().collect();
        let differ = compare(&plain, &full, &words);
        found.extend(differ.into_iter().map(|l| format!("{person}: {l}")));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// The id of a thing out of sight, on every route that takes one, gets the answer of an id that
/// is not there.
#[test]
fn an_id_out_of_sight_answers_as_one_that_is_not_there() {
    let w = world(Beside::HiddenAndOthers);
    let hidden_dirs = [
        "Kids/Asha/Diary",
        "Kids/Asha/Diary/Deep",
        "Owner/Private/Safe",
    ];
    let hidden_files = [
        "Kids/Asha/Diary/sesame-copy.jpg",
        "Kids/Asha/Diary/sesame-named.jpg",
        "Owner/Private/Safe/sesame-lone2.jpg",
        "Shared/note.txt",
    ];
    let other_dirs = ["Kids/Ravi", "Work", "Work/Deep"];
    let other_files = ["Kids/Ravi/teapot-lone.jpg", "Work/teapot.jpg"];
    let best = w.dir("Shared/Best");
    let old = w.dir("Kids/Asha/Old");
    let mut found = Vec::new();
    for (whose, who, others) in [
        ("family", &w.asha, true),
        ("a viewer of some folders", &w.neha, true),
        ("a viewer of everything", &w.tara, false),
    ] {
        let dirs = hidden_dirs
            .iter()
            .chain(other_dirs.iter().filter(|_| others));
        let files = hidden_files
            .iter()
            .chain(other_files.iter().filter(|_| others));
        let mut both = |what: String, path: &str, id: i64, ask: &dyn Fn(i64) -> Reply| {
            let (a, b) = (ask(id), ask(9_999_999));
            // What was asked for may be said again, as the id it was asked by.
            let clean = |r: &Reply, id: i64| body(r).replace(&id.to_string(), "<id>");
            let same = a.body == b.body || clean(&a, id) == clean(&b, 9_999_999);
            if a.code != b.code || !same {
                found.push(format!(
                    "{whose}: {what} of {path}: {} {}\n    a missing one: {} {}",
                    a.code,
                    body(&a),
                    b.code,
                    body(&b)
                ));
            }
        };
        for path in dirs {
            let id = w.dir(path);
            for route in [
                "/api/tree/{}",
                "/api/tree/{}/rows",
                "/api/tree/{}/proof",
                "/api/folders/{}",
                "/api/by-folder/{}",
                "/api/panel/{}",
                "/api/copies/folder/{}",
                "/api/view?place=archive&id=d{}&what=1",
            ] {
                both(route.into(), path, id, &|id| {
                    w.server.get(&route.replace("{}", &id.to_string()), who)
                });
            }
            both("compare".into(), path, id, &|id| {
                w.server.get(&format!("/api/compare/{old}/{id}"), who)
            });
            both("panel vs".into(), path, id, &|id| {
                w.server.get(&format!("/api/panel/{old}?vs={id}"), who)
            });
            for (route, form) in [
                ("/api/tree/{}/check", json!({})),
                ("/api/main/preview", json!({"dir": "{}", "main": true})),
                ("/api/main/preview", json!({"dir": "{}", "main": false})),
                ("/api/main/set", json!({"dir": "{}", "main": true})),
                ("/api/homes/set", json!({"dir": "{}", "label": "home"})),
                (
                    "/api/homes/set",
                    json!({"dir": "{}", "label": "old", "preview": true}),
                ),
                (
                    "/api/copy/plan",
                    json!({"kind": "gather", "dir": "{}", "other": best}),
                ),
                (
                    "/api/copy/plan",
                    json!({"kind": "gather", "dir": old, "other": "{}"}),
                ),
                (
                    "/api/copy/plan",
                    json!({"kind": "merge", "dir": old, "other": "{}"}),
                ),
                (
                    "/api/cleanup/plan",
                    json!({"ask": {"kind": "folder", "dir": "{}"}}),
                ),
                (
                    "/api/cleanup/plan",
                    json!({"ask": {"kind": "only_copy", "item_kind": "folder", "item": "{}"}}),
                ),
                ("/api/selection", json!({"dirs": ["{}"], "files": []})),
                (
                    "/api/files/plan",
                    json!({"action": "move", "things": [{"place": "archive", "id": "d{}"}],
                           "to": rel("Kids/Asha/Old")}),
                ),
                (
                    "/api/zip",
                    json!({"things": [{"place": "archive", "id": "d{}"}]}),
                ),
            ] {
                both(format!("{route} {form}"), path, id, &|id| {
                    let id = id.to_string();
                    let text = form.to_string().replace("\"{}\"", &id).replace("{}", &id);
                    w.server.post(&route.replace("{}", &id), who, &text)
                });
            }
        }
        for path in files {
            let id = w.file(path);
            for route in [
                "/api/file/{}",
                "/api/copies/file/{}",
                "/api/view?place=archive&id=f{}",
                "/api/view?place=archive&id=f{}&what=1",
            ] {
                both(route.into(), path, id, &|id| {
                    w.server.get(&route.replace("{}", &id.to_string()), who)
                });
            }
            for (route, form) in [
                (
                    "/api/cleanup/plan",
                    json!({"ask": {"kind": "only_copy", "item_kind": "file", "item": "{}"}}),
                ),
                ("/api/selection", json!({"dirs": [], "files": ["{}"]})),
                (
                    "/api/files/plan",
                    json!({"action": "move", "things": [{"place": "archive", "id": "f{}"}],
                           "to": rel("Kids/Asha/Old")}),
                ),
                (
                    "/api/zip",
                    json!({"things": [{"place": "archive", "id": "f{}"}]}),
                ),
            ] {
                both(format!("{route} {form}"), path, id, &|id| {
                    let id = id.to_string();
                    let text = form.to_string().replace("\"{}\"", &id).replace("{}", &id);
                    w.server.post(route, who, &text)
                });
            }
        }
    }
    assert!(found.is_empty(), "{}:\n{}", found.len(), found.join("\n"));
}
