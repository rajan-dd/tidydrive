//! People: the owner adds family and viewers, gives them a one-time link to choose a password,
//! sees the same files in two people's folders (never counted as copies), and may tell one of
//! them, who may say no without the owner learning which.

mod common;
#[path = "common/server.rs"]
mod running;

use common::*;
use running::*;
use serde_json::{Value, json};

fn cookie_of(reply: &Reply) -> String {
    reply
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

fn child<'v>(tree: &'v Value, name: &str) -> &'v Value {
    tree["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {tree}"))
}

#[test]
fn people_are_added_invited_told_and_removed() {
    let place = Place::new();
    for i in 0..3u64 {
        place.put(&format!("Kids/Asha/trip/{i}.jpg"), &noise(40 + i, 3000));
        place.put(&format!("Kids/Ravi/copied/{i}.jpg"), &noise(40 + i, 3000));
    }
    place.put("Kids/Asha/mine.txt", &noise(50, 1200));
    place.put("Kids/Ravi/mine.txt", &noise(51, 1300));
    place.put("Shared/recipes.txt", &noise(52, 1400));
    let (server, _config) = serve(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    let owner = server.login();
    server.scan(&owner);

    // Adding: family needs a folder, the owner's name and a taken name are refused.
    let add = |body: Value| server.post("/api/people/save", &owner, &body.to_string());
    assert_eq!(
        add(json!({"name": "Asha", "role": "family", "folders": []})).code,
        400
    );
    assert_eq!(add(json!({"name": "sam", "role": "viewer"})).code, 400);
    assert_eq!(
        add(json!({"name": "X", "role": "family", "folders": ["../etc"]})).code,
        400
    );
    let asha = add(json!({"name": "Asha", "role": "family", "folders": ["Kids/Asha"]}));
    assert_eq!(asha.code, 200, "{}", String::from_utf8_lossy(&asha.body));
    let asha_id = asha.json()["id"].as_i64().unwrap();
    assert_eq!(
        add(json!({"name": "Ravi", "role": "family", "folders": ["Kids/Ravi"]})).code,
        200
    );
    assert_eq!(
        add(json!({"name": "ASHA", "role": "viewer", "everything": true})).code,
        409
    );
    assert_eq!(
        server
            .post(
                "/api/people/shared",
                &owner,
                &json!({"folders": ["Shared"]}).to_string()
            )
            .code,
        200
    );

    let page = server.get("/api/people", &owner).json();
    assert_eq!(page["people"].as_array().unwrap().len(), 2);
    assert_eq!(page["shared"], json!(["Shared"]));
    // The same three photos in both children's folders: one pair, counted once.
    let pairs = page["pairs"].as_array().unwrap();
    assert_eq!(pairs.len(), 1, "{page}");
    assert_eq!(pairs[0]["files"], 3);
    assert_eq!(pairs[0]["bytes"], 9000);
    assert_eq!(pairs[0]["aFolder"], "Kids/Asha");
    assert_eq!(pairs[0]["bFolder"], "Kids/Ravi");

    // A one-time link: the page learns the name; a short password is refused, the link stays.
    let link = server
        .post(
            "/api/people/invite",
            &owner,
            &json!({"id": asha_id}).to_string(),
        )
        .json();
    let token = link["link"]
        .as_str()
        .unwrap()
        .split("invite=")
        .nth(1)
        .unwrap()
        .to_string();
    let name = server.post("/api/invite/name", "", &json!({"token": token}).to_string());
    assert_eq!(name.json()["name"], "Asha");
    assert_eq!(
        server
            .post(
                "/api/invite/name",
                "",
                &json!({"token": "00ff"}).to_string()
            )
            .code,
        404
    );
    assert_eq!(
        server
            .post(
                "/api/invite/use",
                "",
                &json!({"token": token, "password": "short"}).to_string()
            )
            .code,
        400
    );
    let used = server.post(
        "/api/invite/use",
        "",
        &json!({"token": token, "password": "asha's own password"}).to_string(),
    );
    assert_eq!(used.code, 200, "{}", String::from_utf8_lossy(&used.body));
    let asha_cookie = cookie_of(&used);
    // Once only.
    assert_eq!(
        server
            .post(
                "/api/invite/use",
                "",
                &json!({"token": token, "password": "another password!"}).to_string()
            )
            .code,
        404
    );
    let me = server.get("/api/me", &asha_cookie).json();
    assert_eq!(me["role"], "family");
    // And the password works for a plain log-in.
    let login = server.post(
        "/api/login",
        "",
        &json!({"name": "Asha", "password": "asha's own password"}).to_string(),
    );
    assert_eq!(login.code, 200);

    // Family never sees the people page, nor can change it.
    assert_eq!(server.get("/api/people", &asha_cookie).code, 403);
    assert_eq!(
        server
            .post(
                "/api/people/save",
                &asha_cookie,
                &json!({"name": "Z", "role": "viewer"}).to_string()
            )
            .code,
        403
    );

    // Family decides only inside their own folders: "mine" says so.
    let top = server.get("/api/tree/0", &asha_cookie).json();
    let kids = child(&top, "Kids");
    assert_eq!(kids["mine"], false);
    let kids_tree = server
        .get(&format!("/api/tree/{}", kids["id"]), &asha_cookie)
        .json();
    assert_eq!(child(&kids_tree, "Asha")["mine"], true);

    // The owner tells Asha; she sees a note, says no, and it is gone. The owner is not told.
    assert_eq!(server.get("/api/notes", &asha_cookie).json(), json!([]));
    let tell = json!({"id": asha_id, "path": "Kids/Asha", "other": "Kids/Ravi", "files": 3, "bytes": 9000});
    assert_eq!(
        server
            .post("/api/people/tell", &owner, &tell.to_string())
            .code,
        200
    );
    assert_eq!(
        server
            .post("/api/people/tell", &asha_cookie, &tell.to_string())
            .code,
        403
    );
    let notes = server.get("/api/notes", &asha_cookie).json();
    assert_eq!(notes.as_array().unwrap().len(), 1, "{notes}");
    assert!(
        notes[0]["text"]
            .as_str()
            .unwrap()
            .contains("Only if you want")
    );
    let note_id = notes[0]["id"].as_i64().unwrap();
    assert_eq!(
        server
            .post(
                "/api/notes/answer",
                &asha_cookie,
                &json!({"id": note_id}).to_string()
            )
            .code,
        200
    );
    assert_eq!(server.get("/api/notes", &asha_cookie).json(), json!([]));

    // A change of folders ends her sessions; removing her ends the log-in.
    assert_eq!(add(json!({"id": asha_id, "name": "Asha", "role": "family", "folders": ["Kids/Asha", "Shared"]})).code, 200);
    assert_eq!(server.get("/api/me", &asha_cookie).code, 401);
    assert_eq!(
        server
            .post(
                "/api/people/remove",
                &owner,
                &json!({"id": asha_id}).to_string()
            )
            .code,
        200
    );
    let again = server.post(
        "/api/login",
        "",
        &json!({"name": "Asha", "password": "asha's own password"}).to_string(),
    );
    assert_ne!(again.code, 200);
    assert_eq!(
        server.get("/api/people", &owner).json()["people"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Every change is in History, in plain words.
    let history = server.get("/api/history", &owner).json().to_string();
    assert!(history.contains("Asha was added as family"), "{history}");
    assert!(history.contains("Asha chose a password."), "{history}");
    assert!(history.contains("Asha can no longer log in."), "{history}");
}
