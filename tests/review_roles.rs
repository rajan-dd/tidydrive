//! What each role may see and do, from the deep review of 25 Dec 2026 (ROLES-1 to 7, PAGES-4):
//! each of these faults was there once. Made-up names only (file 13).
mod common;
#[path = "common/server.rs"]
mod running;
use common::*;
use running::*;
use serde_json::{Value, json};

const SAFE: &str = "[safety]\nsnapshots='off'\nowner_name='Sam'\n";

fn txt(r: &Reply) -> String {
    format!("{} {}", r.code, String::from_utf8_lossy(&r.body))
}
fn child(s: &Server, c: &str, id: i64, name: &str) -> Value {
    let t = s.get(&format!("/api/tree/{id}"), c).json();
    t["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {t}"))
        .clone()
}
fn dir_of(s: &Server, c: &str, path: &str) -> i64 {
    path.split('/')
        .fold(0, |id, part| child(s, c, id, part)["id"].as_i64().unwrap())
}
fn label(s: &Server, c: &str, id: i64, label: &str) {
    let r = s.post(
        "/api/homes/set",
        c,
        &json!({"dir": id, "label": label}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", txt(&r));
}
fn login(s: &Server, name: &str, pass: &str) -> String {
    let r = s.post(
        "/api/login",
        "",
        &json!({"name": name, "password": pass}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", txt(&r));
    r.header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}
/// Two people with nearly the same photos, and duplicates elsewhere that Asha may not see.
fn two_homes() -> (Place, Server, String, String) {
    let place = Place::new();
    for i in 0..20u64 {
        place.put(&format!("Asha/p{i}.jpg"), &noise(40 + i, 3000));
        place.put(&format!("Ravi album/p{i}.jpg"), &noise(40 + i, 3000));
    }
    let (server, _c) = serve(&place, "data", "", SAFE);
    let owner = server.login();
    server.scan(&owner);
    let asha = server.person(&owner, "Asha", "family", &["Asha"]);
    (place, server, owner, asha)
}

#[test]
fn roles_1_no_name_of_a_folder_of_others() {
    let (_p, s, _o, asha) = two_homes();
    let me = child(&s, &asha, 0, "Asha");
    println!(
        "mark={} suggested={} twin={}",
        me["roll"]["mark"], me["suggested"], me["twin"]
    );
    let id = me["id"].as_i64().unwrap();
    for path in [
        "/api/tree/0".to_string(),
        format!("/api/tree/{id}"),
        format!("/api/tree/{id}/proof"),
    ] {
        let t = txt(&s.get(&path, &asha));
        assert!(
            !t.contains("Ravi album"),
            "{path} tells Asha the name of a folder of others: {t}"
        );
    }
}

#[test]
fn roles_2_own_history_is_there_after_much_work_of_others() {
    let (_p, s, owner, asha) = two_homes();
    let (a, r) = (dir_of(&s, &asha, "Asha"), dir_of(&s, &owner, "Ravi album"));
    label(&s, &asha, a, "old");
    let mine = s.get("/api/history", &asha).json()["lines"]
        .as_array()
        .unwrap()
        .len();
    assert!(mine > 0);
    // Real lines of the owner, by the real route.
    for i in 0..501 {
        label(&s, &owner, r, if i % 2 == 0 { "old" } else { "undecided" });
    }
    let now = s.get("/api/history", &asha).json()["lines"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(
        now, mine,
        "Asha's own History lines, before and after 501 lines of the owner"
    );
}

#[test]
fn roles_3_no_hidden_path_for_a_viewer() {
    let place = Place::new();
    for i in 0..20u64 {
        place.put(&format!("Homes/Family/x{i}.jpg"), &noise(140 + i, 3000));
        place.put(
            &format!("Private/Loans 2024/y{i}.jpg"),
            &noise(240 + i, 3000),
        );
    }
    let (server, _c) = serve(&place, "data", "", SAFE);
    let owner = server.login();
    server.scan(&owner);
    server.person(&owner, "Neha", "viewer", &[]);
    let id = dir_of(&server, &owner, "Private/Loans 2024");
    for (route, body) in [
        (
            "/api/protect",
            json!({"kind": "tree", "path": "Private/Loans 2024"}),
        ),
        ("/api/leave-alone", json!({"dir": id, "label": "ours"})),
    ] {
        let r = server.post(route, &owner, &body.to_string());
        assert_eq!(r.code, 200, "{}", txt(&r));
    }
    drop(server);
    let (server, _c) = serve_root(&place, "hidden_prefixes=['Private']", SAFE, &[]);
    let owner = server.login();
    server.scan(&owner);
    let vic = login(&server, "Neha", "Neha's long password");
    let told: Vec<String> = ["protected", "leave-alone", "homes", "tree/0"]
        .iter()
        .map(|r| (r, txt(&server.get(&format!("/api/{r}"), &vic))))
        .filter(|(_, t)| t.contains("Loans"))
        .map(|(r, t)| format!("{r}: {t}"))
        .collect();
    assert!(told.is_empty(), "hidden names told to a viewer: {told:#?}");
}

#[test]
fn roles_4_own_copy_is_in_the_list() {
    let place = Place::new();
    for n in 0..21u64 {
        place.put(&format!("Ravi/Old{n}/q.jpg"), &noise(60 + n, 3000));
    }
    place.put("Ravi/Main/p.jpg", &noise(1, 3000));
    place.put("Asha/Main/p.jpg", &noise(2, 3000));
    place.put("Asha/Old/q.jpg", &noise(3, 3000));
    let (s, _c) = serve(&place, "data", "", SAFE);
    let owner = s.login();
    s.scan(&owner);
    let asha = s.person(&owner, "Asha", "family", &["Asha"]);
    let gather = |c: &str, from: &str, to: &str| -> i64 {
        let ask = json!({"kind": "gather", "dir": dir_of(&s, c, from), "other": dir_of(&s, c, to)});
        let plan = s.post("/api/copy/plan", c, &ask.to_string());
        assert_eq!(plan.code, 200, "{}", txt(&plan));
        let plan = plan.json();
        let run = s.post(
            "/api/copy/run",
            c,
            &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
        );
        assert_eq!(run.code, 200, "{}", txt(&run));
        plan["id"].as_i64().unwrap()
    };
    label(&s, &asha, dir_of(&s, &asha, "Asha/Main"), "home");
    label(&s, &owner, dir_of(&s, &owner, "Ravi/Main"), "home");
    let id = gather(&asha, "Asha/Old", "Asha/Main");
    s.wait_for(&asha, &format!("/api/copy/jobs/{id}"), |j| {
        j["state"] == "done"
    });
    // Twenty real copies of the owner after it.
    for n in 0..20 {
        let j = gather(&owner, &format!("Ravi/Old{n}"), "Ravi/Main");
        s.wait_for(&owner, &format!("/api/copy/jobs/{j}"), |j| {
            j["state"] == "done"
        });
    }
    println!(
        "one: {}",
        s.get(&format!("/api/copy/jobs/{id}"), &asha).code
    );
    let list = s.get("/api/copy/jobs", &asha).json();
    assert!(
        list.as_array().unwrap().iter().any(|j| j["id"] == id),
        "Asha's own copy {id} is not in their list: {list}"
    );
}

#[test]
fn roles_5_figures_of_others_stay_out_of_a_preview() {
    let place = Place::new();
    for i in 0..20u64 {
        place.put(&format!("Asha/a{i}.jpg"), &noise(40 + i, 3000));
        place.put(&format!("Third/x{i}.jpg"), &noise(140 + i, 3000));
        place.put(&format!("Fourth/b/x{i}.jpg"), &noise(140 + i, 3000));
    }
    let (s, _c) = serve(&place, "data", "", SAFE);
    let owner = s.login();
    s.scan(&owner);
    let asha = s.person(&owner, "Asha", "family", &["Asha"]);
    let id = dir_of(&s, &asha, "Asha");
    let r = s.post(
        "/api/homes/set",
        &asha,
        &json!({"dir": id, "label": "home", "preview": true}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", txt(&r));
    // Asha has no duplicate at all: any figure above 0 is of the folders of others.
    assert_eq!(
        r.json()["before"]["frees"].as_i64().unwrap_or(0),
        0,
        "{}",
        txt(&r)
    );
}

fn renamed(s: &Server, owner: &str, from: &str, to: &str, folder: &str) {
    let people = s.get("/api/people", owner).json();
    let id = people["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == from)
        .unwrap()["id"]
        .clone();
    let r = s.post(
        "/api/people/save",
        owner,
        &json!({"id": id, "name": to, "role": "family", "folders": [folder]}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", txt(&r));
}

#[test]
fn roles_6a_a_renamed_person_keeps_their_history() {
    let (_p, s, owner, asha) = two_homes();
    label(&s, &asha, dir_of(&s, &asha, "Asha"), "old");
    renamed(&s, &owner, "Asha", "Asha K", "Asha");
    let asha = login(&s, "Asha K", "Asha's long password");
    let h = s.get("/api/history", &asha).json();
    assert!(
        !h["lines"].as_array().unwrap().is_empty(),
        "the History is empty after a new name"
    );
}

#[test]
fn roles_6b_a_freed_name_does_not_give_the_history_of_another() {
    let place = Place::new();
    place.put("Asha/Secret plan/a.jpg", &noise(1, 3000));
    place.put("Ravi/b.jpg", &noise(2, 3000));
    let (s, _c) = serve(&place, "data", "", SAFE);
    let owner = s.login();
    s.scan(&owner);
    s.person(&owner, "Ravi", "family", &["Ravi"]);
    let asha = s.person(&owner, "Asha", "family", &["Asha"]);
    label(&s, &asha, dir_of(&s, &asha, "Asha/Secret plan"), "old");
    renamed(&s, &owner, "Asha", "Asha K", "Asha");
    renamed(&s, &owner, "Ravi", "Asha", "Ravi");
    let ravi = login(&s, "Asha", "Ravi's long password");
    let h = txt(&s.get("/api/history", &ravi));
    assert!(
        !h.contains("Secret plan"),
        "Ravi reads the line of Asha: {h}"
    );
}

#[test]
fn roles_7_one_answer_by_number() {
    let place = Place::new();
    place.put("Asha/a.txt", b"made up 1");
    place.put("Private/will.txt", b"made up 2");
    place.put("Ravi/q.txt", b"made up 3");
    let (s, _c) = serve_root(&place, "hidden_prefixes=['Private']", SAFE, &[]);
    let owner = s.login();
    s.scan(&owner);
    let asha = s.person(&owner, "Asha", "family", &["Asha"]);
    let ask = |n: i64| txt(&s.get(&format!("/api/view?place=archive&id=f{n}&what=1"), &asha));
    let missing = ask(99_999);
    let other: Vec<String> = (1..=3)
        .map(ask)
        .filter(|t| !t.starts_with("200") && *t != missing)
        .collect();
    assert!(other.is_empty(), "missing: {missing}; others: {other:#?}");
}

/// Five rows of the table of the report, spot checked with good requests, not empty ones.
#[test]
fn table_five_rows() {
    let (_p, s, owner, asha) = two_homes();
    let some = s.person(&owner, "Neha", "viewer", &["Asha"]);
    let all = s.person(&owner, "Tara", "viewer", &[]);
    let id = dir_of(&s, &owner, "Asha");
    let ravi = dir_of(&s, &owner, "Ravi album");
    let upload = json!({"action": "upload", "to": {"place": "archive", "rel": hex_of(b"Asha")},
        "files": [{"name": hex_of(b"n.txt"), "size": 1}]})
    .to_string();
    let main = json!({"dir": id, "main": true}).to_string();
    let zip = json!({"things": [{"place": "archive", "id": format!("d{ravi}")}]}).to_string();
    let get = |p: &str, c: &str| s.get(p, c).code;
    let post = |p: &str, c: &str, b: &str| s.post(p, c, b).code;
    let four = |f: &dyn Fn(&str) -> u16| [f(&asha), f(&some), f(&all), f("")];
    // Family, viewer of some folders, viewer of everything, signed out.
    assert_eq!(
        four(&|c| post("/api/files/plan", c, &upload)),
        [200, 403, 403, 401],
        "files/plan"
    );
    assert_eq!(
        four(&|c| post("/api/main/set", c, &main)),
        [200, 403, 403, 401],
        "main/set"
    );
    assert_eq!(
        four(&|c| get(&format!("/api/tree/{ravi}"), c)),
        [404, 404, 200, 401],
        "tree of another"
    );
    assert_eq!(
        four(&|c| post("/api/zip", c, &zip)),
        [404, 404, 200, 401],
        "zip of another's folder"
    );
    assert_eq!(
        four(&|c| get("/api/restore-points", c)),
        [403, 403, 403, 401],
        "restore-points"
    );
}

/// PAGES-4: a viewer with no folder sees everything, so that is said outright or refused.
#[test]
fn a_viewer_of_everything_is_said_outright() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    let (s, _c) = serve(&place, "data", "", SAFE);
    let owner = s.login();
    let save = |more: Value| {
        let mut form = json!({"name": "Neha", "role": "viewer", "folders": []});
        for (k, v) in more.as_object().unwrap() {
            form[k] = v.clone();
        }
        s.post("/api/people/save", &owner, &form.to_string())
    };
    let r = save(json!({}));
    assert_eq!(r.code, 400, "{}", txt(&r));
    let people = s.get("/api/people", &owner).json();
    assert_eq!(people["people"], json!([]), "{people}");
    assert_eq!(save(json!({"folders": ["Photos"]})).code, 200);
    // A change that takes the last folder away is the same question.
    let id = s.get("/api/people", &owner).json()["people"][0]["id"].clone();
    assert_eq!(save(json!({"id": id})).code, 400);
    assert_eq!(save(json!({"id": id, "everything": true})).code, 200);
}

/// ROLES-6: a name that goes from one person to the next, and back: each reads the lines they
/// wrote under it, and no others.
#[test]
fn a_name_that_changes_hands_keeps_each_ones_lines() {
    let place = Place::new();
    place.put("Asha/One/a.jpg", &noise(1, 3000));
    place.put("Ravi/Two/b.jpg", &noise(2, 3000));
    let (s, _c) = serve(&place, "data", "", SAFE);
    let owner = s.login();
    s.scan(&owner);
    let ravi = s.person(&owner, "Ravi", "family", &["Ravi"]);
    let asha = s.person(&owner, "Asha", "family", &["Asha"]);
    label(&s, &asha, dir_of(&s, &asha, "Asha/One"), "old");
    label(&s, &ravi, dir_of(&s, &ravi, "Ravi/Two"), "old");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    renamed(&s, &owner, "Asha", "Mira", "Asha");
    renamed(&s, &owner, "Ravi", "Asha", "Ravi");
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let ravi = login(&s, "Asha", "Ravi's long password");
    label(&s, &ravi, dir_of(&s, &ravi, "Ravi/Two"), "home");
    let lines = |c: &str| s.get("/api/history", c).json()["lines"].to_string();
    let asha = login(&s, "Mira", "Asha's long password");
    let (a, r) = (lines(&asha), lines(&ravi));
    assert!(a.contains("One") && !a.contains("Two"), "{a}");
    assert!(r.matches("Two").count() >= 2 && !r.contains("One"), "{r}");
}

/// Review 2: a move that ends after its person got another name is in their History, and theirs
/// to undo.
#[test]
fn a_move_that_ends_under_a_new_name_is_still_theirs() {
    let place = Place::new();
    for n in 0..201 {
        place.put(&format!("Asha/New/{n:03}.txt"), &noise(n + 1, 40));
    }
    place.put("Asha/Keep/k.txt", &noise(999, 40));
    let (s, _c) = serve_root(
        &place,
        "",
        SAFE,
        &[("TIDYDRIVE_SLOW", "move_job:20".into())],
    );
    let owner = s.login();
    s.scan(&owner);
    let asha = s.person(&owner, "Asha", "family", &["Asha"]);
    let rel = |p: &str| json!({"place": "archive", "rel": hex_of(p.as_bytes())});
    let things: Vec<Value> = (0..201)
        .map(|n| rel(&format!("Asha/New/{n:03}.txt")))
        .collect();
    let ask = json!({"action": "move", "things": things, "to": rel("Asha/Keep")});
    let plan = s.post("/api/files/plan", &asha, &ask.to_string()).json();
    let press =
        json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE", "shown": true});
    let ran = s.post("/api/files/run", &asha, &press.to_string());
    assert_eq!(ran.code, 200, "{}", txt(&ran));
    renamed(&s, &owner, "Asha", "Asha K", "Asha");
    assert!(
        place.root().join("Asha/New/200.txt").exists(),
        "too late to ask"
    );
    // A line of the second in which the name changed counts for the old one.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let asha = login(&s, "Asha K", "Asha's long password");
    let h = s.wait_for(&asha, "/api/files/jobs", |j| {
        !j.to_string().contains("running")
    });
    assert!(place.root().join("Asha/Keep/200.txt").exists(), "{h}");
    let h = s.get("/api/history", &asha).json().to_string();
    assert!(h.contains("Asha K moved 201 files"), "{h}");
}
