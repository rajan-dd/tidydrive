//! What single answers say to a person who may not see all of it (03 section 10, rulings I, J
//! and AZ): why a Safe Bin item is held, a copy into a Main folder, the sizes and counts of the
//! Folders tree, second names, a batch put back in part, whose Plan is pressed, notes and old
//! copy jobs. The owner's answers stay as they were. Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use tidydrive::config::Config;
use tidydrive::safe::manifest::{self, Line};

fn body(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

fn dir(config: &Config, path: &str) -> i64 {
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root = tidydrive::scan::root_id(&conn, config).unwrap();
    tidydrive::db::dir_at(&conn, root, path.as_bytes())
        .unwrap()
        .unwrap_or_else(|| panic!("{path} is not in the index"))
}

fn share(server: &Server, owner: &str, folders: &[&str]) {
    let r = server.post(
        "/api/people/shared",
        owner,
        &json!({"folders": folders}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", body(&r));
}

fn main_folder(server: &Server, owner: &str, id: i64) {
    let r = server.post(
        "/api/main/set",
        owner,
        &json!({"dir": id, "main": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", body(&r));
}

/// Writes in the batch's own list that an item is held, as a removal that found its kept copy
/// gone does.
fn hold(place: &Place, planted: &Planted, n: u32, why: &str) {
    use std::io::Write;
    let at = place
        .root()
        .join(".tidydrive-safebin")
        .join(&planted.batch)
        .join("manifest.jsonl");
    let line = Line::Held {
        n,
        at: T0 + 2,
        why: why.into(),
    };
    std::fs::OpenOptions::new()
        .append(true)
        .open(at)
        .unwrap()
        .write_all(&[manifest::encode(&line).to_vec(), b"\n".to_vec()].concat())
        .unwrap();
}

/// Item 1: the stored reason names the kept copy by its path. It is told whole to a person who
/// may see that path, and without it to anyone else, on the Safe Bin page and in a put-back.
#[test]
fn why_an_item_is_held_names_its_kept_copy_only_to_who_may_see_it() {
    let place = Place::new();
    for (n, name) in ["ravi.jpg", "hidden.jpg", "own.jpg", "plain.jpg"]
        .iter()
        .enumerate()
    {
        place.put(&format!("Kids/Asha/{name}"), &noise(n as u64, 900));
    }
    place.put("Kids/Asha/stays.jpg", &noise(9, 900));
    let paths: [&[u8]; 4] = [
        b"Kids/Asha/ravi.jpg",
        b"Kids/Asha/hidden.jpg",
        b"Kids/Asha/own.jpg",
        b"Kids/Asha/plain.jpg",
    ];
    let keepers: [Option<&[u8]>; 4] = [
        Some(b"Kids/Ravi/teapot.jpg"),
        Some(b"Kids/Asha/Diary/sesame.jpg"),
        Some(b"Kids/Asha/kept.jpg"),
        None,
    ];
    let planted = plant_binned(&place, &paths, &keepers, 30, T0);
    let why = |n: usize| match keepers[n] {
        Some(k) => format!("its kept copy, {}, is gone", String::from_utf8_lossy(k)),
        None => "it changed while in the Safe Bin".to_string(),
    };
    for n in 0..4 {
        hold(&place, &planted, n as u32, &why(n));
    }
    let (server, _config) = serve_root(
        &place,
        "hidden_prefixes=['Kids/Asha/Diary']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let neha = server.person(&owner, "Neha", "viewer", &["Kids/Asha"]);
    let tara = server.person(&owner, "Tara", "viewer", &[]);
    const UNSEEN: &str = "it or its kept copy is not as TidyDrive wrote it down";
    for (whose, who, told) in [
        ("the owner", &owner, [true, true, true, true]),
        ("family", &asha, [false, false, true, true]),
        (
            "a viewer of some folders",
            &neha,
            [false, false, true, true],
        ),
        ("a viewer of everything", &tara, [true, false, true, true]),
    ] {
        for route in ["/api/safebin", "/api/place/list?place=bin"] {
            let r = server.get(route, who);
            assert_eq!(r.code, 200, "{whose} {route}: {}", body(&r));
            for (n, told) in told.iter().enumerate() {
                let k = String::from_utf8_lossy(keepers[n].unwrap_or(b"-/-")).into_owned();
                if !told {
                    assert!(!body(&r).contains(&k), "{whose} {route}: {}", body(&r));
                }
            }
        }
        let page = server.get("/api/safebin", who).json();
        let items = page["items"].as_array().unwrap();
        assert_eq!(items.len(), 4, "{whose}: {page}");
        for (n, told) in told.iter().enumerate() {
            let item = items.iter().find(|i| i["n"] == n).unwrap();
            let want = if *told { why(n) } else { UNSEEN.into() };
            assert_eq!(item["held"], json!(want), "{whose}: {item}");
        }
    }
    // The words of a put-back that leaves it there.
    let back = |n: usize| {
        let r = server.post(
            "/api/safebin/put-back",
            &asha,
            &json!({"batch": planted.batch, "n": n}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", body(&r));
        r.json()["text"].as_str().unwrap().to_string()
    };
    for (n, name) in [(0, "ravi"), (1, "hidden")] {
        assert_eq!(
            back(n),
            format!("Kids/Asha/{name}.jpg is held for Sam to look at: {UNSEEN}. Ask Sam.")
        );
    }
    assert_eq!(
        back(2),
        "Kids/Asha/own.jpg is held for Sam to look at: its kept copy, Kids/Asha/kept.jpg, is gone. Ask Sam."
    );
}

/// Item 2: a copy in a Main folder the person may not see is not counted as "there already":
/// the file is copied as well, and the words say what was looked at.
#[test]
fn a_copy_into_a_main_folder_counts_only_the_copies_the_person_may_see() {
    let place = Place::new();
    place.put("Kids/Asha/Old/seen.jpg", &noise(1, 3000));
    place.put("Kids/Asha/Old/ravi.jpg", &noise(2, 3000));
    place.put("Kids/Asha/Old/hidden.jpg", &noise(3, 3000));
    place.put("Kids/Asha/Old/named.jpg", &noise(4, 3000));
    place.put("Kids/Asha/Old/lone.jpg", &noise(5, 3000));
    place.put("Kids/Asha/Best/seen.jpg", &noise(1, 3000));
    place.put("Kids/Ravi/ravi.jpg", &noise(2, 3000));
    place.put("Owner/Private/hidden.jpg", &noise(3, 3000));
    place.link("Kids/Asha/Old/named.jpg", "Kids/Ravi/named.jpg");
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Private']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    for main in ["Kids/Asha/Best", "Kids/Ravi", "Owner/Private"] {
        main_folder(&server, &owner, dir(&config, main));
    }
    let plan = |who: &str| {
        let r = server.post(
            "/api/copy/plan",
            who,
            &json!({"kind": "gather", "dir": dir(&config, "Kids/Asha/Old"),
                    "other": dir(&config, "Kids/Asha/Best")})
            .to_string(),
        );
        assert_eq!(r.code, 200, "{}", body(&r));
        r.json()
    };
    let p = plan(&asha);
    assert_eq!((&p["files"], &p["already"]), (&json!(4), &json!(1)), "{p}");
    assert_eq!(p["button"], "Copy 4 files into Best", "{p}");
    let first = p["lines"][0].as_str().unwrap();
    assert!(
        first.contains("have no copy in a Main folder that you can see."),
        "{first}"
    );
    for word in ["Ravi", "Private"] {
        assert!(!p.to_string().contains(word), "{p}");
    }
    // The owner's stays as it was: all Main folders count.
    let p = plan(&owner);
    assert_eq!((&p["files"], &p["already"]), (&json!(1), &json!(4)), "{p}");
    assert!(
        p["lines"][0]
            .as_str()
            .unwrap()
            .contains("has no copy in a Main folder yet."),
        "{p}"
    );
    // What the Folders page says of the same folder agrees: one copy, four only here.
    let roll = server
        .get(
            &format!("/api/tree/{}", dir(&config, "Kids/Asha/Old")),
            &asha,
        )
        .json()["folder"]["roll"]
        .clone();
    assert_eq!(
        (&roll["inMain"], &roll["only"]),
        (&json!(1), &json!(4)),
        "{roll}"
    );
}

/// Items 3 and 4: a folder on the way to a person's own shows only what is theirs and shared; a
/// folder shown to anyone but the owner leaves out what is hidden below it; and a second name
/// outside their view is no "other name".
#[test]
fn sizes_counts_and_second_names_are_of_what_the_person_may_see() {
    let place = Place::new();
    place.put("Kids/Asha/a.jpg", &noise(1, 1000));
    place.put("Kids/Asha/two.jpg", &noise(2, 2000));
    place.link("Kids/Asha/two.jpg", "Kids/Ravi/two.jpg");
    place.put("Kids/Asha/three.jpg", &noise(3, 4000));
    place.link("Kids/Asha/three.jpg", "Kids/Asha/Diary/three.jpg");
    place.put("Kids/Asha/four.jpg", &noise(4, 8000));
    place.link("Kids/Asha/four.jpg", "Kids/Asha/Copy/four.jpg");
    place.put("Kids/Asha/Diary/d.txt", &noise(5, 16_000));
    place.put("Kids/Ravi/r.jpg", &noise(6, 32_000));
    place.put("Shared/s.jpg", &noise(7, 64_000));
    place.put("Shared/note.txt", &noise(8, 128_000));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Kids/Asha/Diary', 'Shared/note.txt']",
        &safety_extra(""),
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    share(&server, &owner, &["Shared"]);
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let tara = server.person(&owner, "Tara", "viewer", &[]);
    let roll = |who: &str, path: &str| {
        let got = server
            .get(&format!("/api/tree/{}", dir(&config, path)), who)
            .json();
        got["folder"]["roll"].clone()
    };
    // (path, size, files) as each is told it.
    for (whose, who, want) in [
        (
            "family",
            &asha,
            [
                ("", 87_000, 6),
                ("Kids", 23_000, 5),
                ("Kids/Asha", 23_000, 5),
                ("Shared", 64_000, 1),
            ],
        ),
        (
            "a viewer of everything",
            &tara,
            [
                ("", 121_000, 8),
                ("Kids", 57_000, 7),
                ("Kids/Asha", 23_000, 5),
                ("Shared", 64_000, 1),
            ],
        ),
    ] {
        for (path, size, files) in want {
            let r = roll(who, path);
            assert_eq!(
                (&r["size"], &r["files"], &r["bytes"]),
                (&json!(size), &json!(files), &json!(size)),
                "{whose}, {path:?}: {r}"
            );
        }
    }
    // The owner is told the whole of it, as before.
    assert_eq!(roll(&owner, "Kids/Asha")["size"], 43_000);
    assert_eq!(roll(&owner, "Shared")["size"], 192_000);
    // Two of the names are for her only: four.jpg and its other name in Copy.
    let r = roll(&asha, "Kids/Asha");
    assert_eq!(
        (&r["names"], &r["namesBytes"]),
        (&json!(2), &json!(16_000)),
        "{r}"
    );
    let rows = server
        .get(
            &format!("/api/tree/{}/rows", dir(&config, "Kids/Asha")),
            &asha,
        )
        .json();
    for (name, second) in [
        ("two.jpg", Value::Null),
        ("three.jpg", Value::Null),
        ("four.jpg", json!("Kids › Asha › Copy › four.jpg")),
    ] {
        let row = rows["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == name)
            .unwrap();
        assert_eq!(row["secondName"], second, "{row}");
    }
    // Two panels and By folder, for the viewer of everything, by the same numbers.
    let kids = dir(&config, "Kids");
    for route in ["panel", "by-folder"] {
        let p = server.get(&format!("/api/{route}/{kids}"), &tara).json();
        assert_eq!(
            (&p["rows"][0]["size"], &p["rows"][0]["files"]),
            (&json!(23_000), &json!(5)),
            "{route}: {p}"
        );
    }
    let three = tidydrive::db::open(&config.db_path())
        .unwrap()
        .query_row(
            "SELECT id FROM files WHERE dir_id=?1 AND CAST(name AS TEXT)='three.jpg'",
            [dir(&config, "Kids/Asha")],
            |r| r.get::<_, i64>(0),
        )
        .unwrap();
    let links = |who: &str| server.get(&format!("/api/file/{three}"), who).json()["links"].clone();
    assert_eq!(links(&tara), 1);
    assert_eq!(links(&owner), 2);
}

/// Item 5: in a batch, an item from a hidden folder in a person's own folders is one more item
/// outside their folders: the same words, status and count as another person's.
#[test]
fn a_hidden_item_of_a_mixed_batch_counts_as_one_outside_their_folders() {
    let answer = |other: &'static str, single: bool| {
        let place = Place::new();
        place.put("Kids/Asha/a.jpg", &noise(1, 900));
        place.put(other, &noise(2, 900));
        let planted = plant_binned(
            &place,
            &[b"Kids/Asha/a.jpg", other.as_bytes()],
            &[None, None],
            30,
            T0,
        );
        let (server, _config) = serve_root(
            &place,
            "hidden_prefixes=['Kids/Asha/Diary']",
            &safety_extra(""),
            &[],
        );
        let owner = server.login();
        server.scan(&owner);
        let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
        let mut ask = json!({"batch": planted.batch});
        if single {
            ask["n"] = json!(1);
        }
        let r = server.post("/api/safebin/put-back", &asha, &ask.to_string());
        assert!(!place.root().join(other).exists(), "{other}");
        assert_eq!(place.root().join("Kids/Asha/a.jpg").exists(), !single);
        (r.code, r.json())
    };
    let (code, hidden) = answer("Kids/Asha/Diary/b.jpg", false);
    assert_eq!(code, 200, "{hidden}");
    assert_eq!(
        hidden["not_back"],
        json!(["1 item outside your folders stays in the Safe Bin. Ask Sam."])
    );
    assert_eq!((code, hidden), answer("Kids/Ravi/b.jpg", false));
    let one = answer("Kids/Asha/Diary/b.jpg", true);
    assert_eq!(one, answer("Kids/Ravi/b.jpg", true));
    assert_eq!(one.0, 403, "{}", one.1);
}

/// The same of what came into the batch after the page was loaded: a hidden thing is not counted.
#[test]
fn a_hidden_item_deleted_since_the_page_was_loaded_is_not_counted() {
    let answer = |other: &'static str| {
        let place = Place::new();
        place.put("Kids/Asha/a.jpg", &noise(1, 900));
        place.put(other, &noise(2, 900));
        let paths: [&[u8]; 2] = [b"Kids/Asha/a.jpg", other.as_bytes()];
        let planted = plant_binned(&place, &paths, &[None, None], 30, T0);
        let hidden = "hidden_prefixes=['Kids/Asha/Diary']";
        let (server, _config) = serve_root(&place, hidden, &safety_extra(""), &[]);
        let owner = server.login();
        server.scan(&owner);
        let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
        let ask = json!({"batch": planted.batch, "upTo": 0});
        let r = server.post("/api/safebin/put-back", &asha, &ask.to_string());
        assert!(place.root().join("Kids/Asha/a.jpg").exists());
        (r.code, r.json()["not_back"].clone())
    };
    let hidden = answer("Kids/Asha/Diary/b.jpg");
    assert_eq!(hidden, (200, json!([])));
    assert_eq!(hidden, answer("Kids/Ravi/b.jpg"));
    let seen = answer("Kids/Asha/b.jpg").1.to_string();
    assert!(seen.contains("1 thing deleted since"), "{seen}");
}

/// Item 6: a number that is no Plan, and another person's Plan, get one same answer before the
/// typed word or anything else is asked; a person's own still asks for the word.
#[test]
fn whose_copy_plan_it_is_comes_before_the_typed_word() {
    let place = Place::new();
    for who in ["Asha", "Ravi"] {
        place.put(
            &format!("Kids/{who}/One/a.jpg"),
            &noise(who.len() as u64, 900),
        );
        place.put(&format!("Kids/{who}/Two/b.jpg"), &noise(7, 900));
    }
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha"]);
    let ravi = server.person(&owner, "Ravi", "family", &["Kids/Ravi"]);
    let plan = |form: Value| {
        let r = server.post("/api/copy/plan", &ravi, &form.to_string());
        assert_eq!(r.code, 200, "{}", body(&r));
        assert_eq!(r.json()["typed"], true, "one of the first three moves");
        r.json()["id"].as_i64().unwrap()
    };
    let (one, two) = (dir(&config, "Kids/Ravi/One"), dir(&config, "Kids/Ravi/Two"));
    let single = plan(json!({"kind": "merge", "dir": one, "other": two}));
    let set = plan(json!({"kind": "merge_many", "dir": one, "others": [two]}));
    let run = |who: &str, id: i64, typed: &str| {
        let r = server.post(
            "/api/copy/run",
            who,
            &json!({"id": id, "confirm": "x", "typed": typed}).to_string(),
        );
        (r.code, r.json()["error"].clone())
    };
    for typed in ["", "MOVE"] {
        let missing = run(&asha, 9_999_999, typed);
        assert_eq!(
            missing,
            (
                409,
                json!("That is not a Plan TidyDrive made. Make a Plan first.")
            )
        );
        for id in [single, set] {
            assert_eq!(run(&asha, id, typed), missing, "typed {typed:?}");
        }
    }
    for id in [single, set] {
        assert_eq!(
            run(&ravi, id, ""),
            (
                409,
                json!("Type MOVE in capital letters to confirm this Plan.")
            )
        );
    }
}

/// Item 7: a note, and a copy job, written while a person had other folders names no place they
/// do not see now.
#[test]
fn an_old_note_and_an_old_copy_job_name_no_place_out_of_sight() {
    let place = Place::new();
    place.put("Kids/Asha/a.jpg", &noise(1, 900));
    place.put("Kids/Ravi/a.jpg", &noise(1, 900));
    place.put("Work/Old/b.jpg", &noise(2, 900));
    place.put("Work/Best/c.jpg", &noise(3, 900));
    place.put("Work/Set/d.jpg", &noise(4, 900));
    place.put("Kids/Asha/Keep/e.jpg", &noise(5, 900));
    let (server, config) = serve(&place, "data", "", &safety_extra(""));
    let owner = server.login();
    server.scan(&owner);
    let asha = server.person(&owner, "Asha", "family", &["Kids/Asha", "Work"]);
    let id = server.get("/api/people", &owner).json()["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "Asha")
        .unwrap()["id"]
        .clone();
    for (path, other) in [("Kids/Asha", "Kids/Ravi"), ("Work/Old", "Kids/Asha")] {
        let r = server.post(
            "/api/people/tell",
            &owner,
            &json!({"id": id, "path": path, "other": other, "files": 1, "bytes": 900}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", body(&r));
    }
    main_folder(&server, &owner, dir(&config, "Work/Best"));
    let plan = server
        .post(
            "/api/copy/plan",
            &asha,
            &json!({"kind": "gather", "dir": dir(&config, "Work/Old"),
                    "other": dir(&config, "Work/Best")})
            .to_string(),
        )
        .json();
    let job = plan["id"].as_i64().unwrap();
    let r = server.post(
        "/api/copy/run",
        &asha,
        &json!({"id": job, "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", body(&r));
    server.wait_for(&asha, &format!("/api/copy/jobs/{job}"), |j| {
        matches!(j["state"].as_str(), Some("done" | "failed"))
    });
    assert!(body(&server.get("/api/copy/jobs", &asha)).contains("Work/Old"));
    // A set has no one folder it comes from; each of its merges has.
    let plan = server
        .post(
            "/api/copy/plan",
            &asha,
            &json!({"kind": "merge_many", "dir": dir(&config, "Kids/Asha/Keep"),
                    "others": [dir(&config, "Work/Set")]})
            .to_string(),
        )
        .json();
    let r = server.post(
        "/api/copy/run",
        &asha,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{plan} {}", body(&r));
    let set = plan["id"].as_i64().unwrap();
    let card = server.wait_for(&asha, &format!("/api/copy/jobs/{set}"), |j| {
        j["set"]["words"]
            .as_str()
            .is_some_and(|w| w.contains("1 done"))
    });
    assert_eq!(card["set"]["merges"][0]["source"], "Work/Set", "{card}");
    // Work is not hers any more.
    let r = server.post(
        "/api/people/save",
        &owner,
        &json!({"id": id, "name": "Asha", "role": "family", "folders": ["Kids/Asha"]}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", body(&r));
    // A change of a person logs them out.
    let login = server.post(
        "/api/login",
        "",
        &json!({"name": "Asha", "password": "Asha's long password"}).to_string(),
    );
    assert_eq!(login.code, 200, "{}", body(&login));
    let cookie = login.header("set-cookie").unwrap();
    let asha = cookie.split(';').next().unwrap().to_string();
    let notes = server.get("/api/notes", &asha);
    assert_eq!(
        notes.json().as_array().unwrap().len(),
        1,
        "{}",
        body(&notes)
    );
    assert_eq!(
        notes.json()[0]["text"],
        "Sam noticed that 1 files in Kids/Asha (900 bytes) are also outside your folders. Only if you want: you can look at them."
    );
    assert_eq!(notes.json()[0]["other"], "outside your folders");
    for route in [
        "/api/copy/jobs".to_string(),
        format!("/api/copy/jobs/{set}"),
        format!("/api/copy/jobs/{job}"),
    ] {
        let r = server.get(&route, &asha);
        assert_eq!(r.code, 200);
        for word in ["Work", "Best", "Old"] {
            assert!(!body(&r).contains(word), "{route}: {}", body(&r));
        }
        assert!(body(&r).contains("outside your folders"), "{}", body(&r));
    }
    assert!(body(&server.get("/api/copy/jobs", &owner)).contains("Work/Old"));
}
