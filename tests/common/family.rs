//! For the tests of what a family member may do: an Archive with a hidden folder in Asha's own
//! folder and one in the shared folder, its server, Sam (the owner) and Asha (family), and the
//! asks as the pages make them. Made-up names only (file 13).
#![allow(dead_code)]

use crate::common::*;
use crate::running::*;
use crate::safe_kit::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub const HIDDEN: &str = "hidden_prefixes=['Kids/Asha/Old/Private', 'Shared/Trip 2019/Private']";

pub struct Home {
    pub place: Place,
    pub server: Server,
    pub config: tidydrive::config::Config,
    pub sam: String,
    pub asha: String,
}

impl std::ops::Deref for Home {
    type Target = Server;
    fn deref(&self) -> &Server {
        &self.server
    }
}

pub fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

pub fn home(files: &[(&str, u64)], env: &[(&str, String)]) -> Home {
    home_hiding(HIDDEN, files, env)
}

/// `home` with other hidden folders (a line of the settings).
pub fn home_hiding(hidden: &str, files: &[(&str, u64)], env: &[(&str, String)]) -> Home {
    let place = Place::new();
    for (path, seed) in files {
        let len = if *seed == 0 { 0 } else { 300 };
        place.put(path, &noise(*seed, len));
    }
    let (server, config) = serve_root(&place, hidden, &safety_extra(""), env);
    let sam = server.login();
    let shared = server.post("/api/people/shared", &sam, r#"{"folders": ["Shared"]}"#);
    assert_eq!(shared.code, 200, "{}", text(&shared));
    server.scan(&sam);
    let asha = server.person(&sam, "Asha", "family", &["Kids/Asha"]);
    Home {
        place,
        server,
        config,
        sam,
        asha,
    }
}

pub fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

impl Home {
    pub fn has(&self, path: &str) -> bool {
        self.place.root().join(path).exists()
    }

    /// Plan, then run, as the page does; the last answer.
    pub fn act(&self, who: &str, ask: Value) -> Reply {
        let plan = self.post("/api/files/plan", who, &ask.to_string());
        if plan.code != 200 {
            return plan;
        }
        let plan = plan.json();
        self.post(
            "/api/files/run",
            who,
            &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE", "shown": true})
                .to_string(),
        )
    }

    /// As `act`, for an action that runs as a job: the job at its end.
    pub fn job(&self, who: &str, ask: Value) -> Value {
        let ran = self.act(who, ask);
        assert_eq!(ran.code, 200, "{}", text(&ran));
        self.ended(who, ran.json()["job"].as_i64().expect("a job"))
    }

    pub fn ended(&self, who: &str, id: i64) -> Value {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let j = self.get(&format!("/api/files/jobs/{id}"), who).json();
            if matches!(j["state"].as_str(), Some("done" | "stopped" | "failed")) {
                return j;
            }
            assert!(Instant::now() < end, "{j}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn delete_plan(&self, who: &str, paths: &[&str]) -> Reply {
        let things: Vec<Value> = paths.iter().map(|p| rel(p)).collect();
        self.post(
            "/api/cleanup/plan",
            who,
            &json!({"ask": {"kind": "things", "things": things}, "days": 30}).to_string(),
        )
    }

    pub fn delete(&self, who: &str, paths: &[&str]) -> Reply {
        let plan = self.delete_plan(who, paths);
        if plan.code != 200 {
            return plan;
        }
        let plan = plan.json();
        self.post(
            "/api/cleanup/run",
            who,
            &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
        )
    }

    /// The owner gives a person another role or other folders; the person logs in again.
    pub fn change(&self, name: &str, role: &str, folders: &[&str]) -> String {
        let people = self.get("/api/people", &self.sam).json();
        let id = people["people"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap()["id"]
            .clone();
        let saved = self.post(
            "/api/people/save",
            &self.sam,
            &json!({"id": id, "name": name, "role": role, "folders": folders}).to_string(),
        );
        assert_eq!(saved.code, 200, "{}", text(&saved));
        let link = self
            .post(
                "/api/people/invite",
                &self.sam,
                &json!({"id": id}).to_string(),
            )
            .json();
        let token = link["link"]
            .as_str()
            .unwrap()
            .split("invite=")
            .nth(1)
            .unwrap()
            .to_string();
        let used = self.post(
            "/api/invite/use",
            "",
            &json!({"token": token, "password": "another long password"}).to_string(),
        );
        assert_eq!(used.code, 200, "{}", text(&used));
        used.header("set-cookie")
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string()
    }

    /// The owner hides these folders too, from now on.
    pub fn hide(&self, folders: &[&str]) {
        let conn = tidydrive::db::open(&self.config.db_path()).unwrap();
        let now = conn.execute(
            "UPDATE roots SET hidden_prefixes=?1",
            [json!(folders).to_string()],
        );
        assert_eq!(now.unwrap(), 1);
    }

    pub fn history(&self, who: &str) -> Vec<Value> {
        self.get("/api/history", who).json()["lines"]
            .as_array()
            .unwrap()
            .clone()
    }

    pub fn undo(&self, who: &str, seq: &Value) -> Reply {
        self.post("/api/files/undo", who, &json!({"seq": seq}).to_string())
    }
}

pub fn refused(r: &Reply, code: u16, words: &str) {
    assert_eq!(r.code, code, "{}", text(r));
    assert_eq!(r.json()["error"], words, "{}", text(r));
}

pub fn rename(path: &str, name: &str) -> Value {
    json!({"action": "rename", "things": [rel(path)], "name": hex_of(name.as_bytes())})
}

pub fn put(action: &str, paths: &[&str], to: &str) -> Value {
    let things: Vec<Value> = paths.iter().map(|p| rel(p)).collect();
    json!({"action": action, "things": things, "to": rel(to)})
}

pub fn many(folder: &str, first: u64) -> Vec<(String, u64)> {
    (0..201)
        .map(|i| (format!("{folder}/{i:03}.jpg"), first + i))
        .collect()
}

pub fn listed(files: &[(String, u64)]) -> Vec<(&str, u64)> {
    files.iter().map(|(p, s)| (p.as_str(), *s)).collect()
}

pub fn slow(step: &str) -> Vec<(&'static str, String)> {
    vec![("TIDYDRIVE_SLOW", step.into())]
}
