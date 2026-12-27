//! The routes of the Immich "To delete" list (T15, ROUTE-PLAN-IMMICH section 1), all under
//! `/api/immich/` and all the owner's: family has none of them at the wall (`family_may_use`),
//! no viewer reaches them (`viewer_may_use` excludes the whole prefix, planning's MUST), and each
//! handler asks again. Test and list are POSTs because each makes TidyDrive reach out to another
//! computer: a POST needs our Origin and header, so no other site can make TidyDrive call Immich.
//! Nothing is kept on the server but the settings file; the list goes to the page, which hands
//! the ready ids to the normal Delete.

use crate::immich::http::{Answer, Client, Get};
use crate::immich::key::{self, Settings};
use crate::immich::{
    self, Album, Fault, Item, MOST_ITEMS, PAGE, READ_PERMISSIONS, Secret, wire, words,
};
use crate::web::{App, Problem, Shared, problem, with_db};
use crate::web_safe::Access;
use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;

/// One ask of Immich at a time, for the whole program; a second press is answered in words.
static ASKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/immich/settings", get(settings).post(save))
        .route("/api/immich/forget", post(forget))
        .route("/api/immich/test", post(test))
        .route("/api/immich/list", post(list))
}

fn owner_only(access: Access) -> Result<(), Problem> {
    if access == Access::Owner {
        Ok(())
    } else {
        Err(problem(
            StatusCode::FORBIDDEN,
            "The Immich list is for the owner only.",
        ))
    }
}

fn said(fault: Fault) -> Problem {
    // The log gets the kind word only: no address, key, body or Immich's own message.
    tracing::info!(kind = fault.kind(), "asking Immich did not give a list");
    problem(StatusCode::CONFLICT, &fault.words())
}

fn refused(text: &str) -> Problem {
    problem(StatusCode::CONFLICT, text)
}

/// The settings as read now; a file that cannot be read is said in words.
fn read(app: &App) -> Result<Option<Settings>, Problem> {
    key::read(&app.config).map_err(|e| match e.downcast::<key::Unreadable>() {
        Ok(u) => refused(u.0),
        Err(e) => e.into(),
    })
}

/// What the page is told: never the key, only whether one is set and its last 4 characters.
fn shown(s: &Settings) -> Value {
    json!({
        "address": s.address,
        "archiveFolder": s.folder,
        "keySet": s.key.is_some(),
        "keyEnd": s.key.as_ref().map(|k| k.end()).unwrap_or_default(),
    })
}

async fn settings(
    State(app): Shared,
    Extension(access): Extension<Access>,
) -> Result<Json<Value>, Problem> {
    owner_only(access)?;
    Ok(Json(shown(&read(&app)?.unwrap_or_default())))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SaveForm {
    address: Option<String>,
    archive_folder: Option<String>,
    /// Empty or left out: keep the key that is set.
    key: Option<String>,
}

async fn save(
    State(app): Shared,
    Extension(access): Extension<Access>,
    body: Bytes,
) -> Result<Json<Value>, Problem> {
    owner_only(access)?;
    // Fixed words for a body that cannot be read: the parser's own text can quote what was sent,
    // and that can be the key in a wrong place.
    let form: SaveForm = serde_json::from_slice(&body).map_err(|_| {
        problem(
            StatusCode::BAD_REQUEST,
            "The Immich settings could not be read. Nothing was changed.",
        )
    })?;
    drop(body);
    let mut s = read(&app)?.unwrap_or_default();
    if let Some(address) = form.address {
        let address = address.trim().to_string();
        let parsed = immich::http::parse_address(&address).map_err(said)?;
        immich::http::resolve(&parsed).await.map_err(said)?;
        s.address = address;
    }
    if let Some(folder) = form.archive_folder {
        let folder = folder.trim().to_string();
        if !immich::folder_ok(&folder) {
            return Err(refused(words::FOLDER));
        }
        s.folder = folder;
    }
    if let Some(k) = form.key.filter(|k| !k.is_empty()) {
        if !immich::key_form_ok(&k) {
            return Err(refused(words::KEY_FORM));
        }
        s.key = Some(Secret::new(k));
    }
    let config = app.config.clone();
    let to_write = s.clone();
    tokio::task::spawn_blocking(move || key::write(&config, &to_write))
        .await
        .map_err(|_| problem(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong."))??;
    tracing::info!("the Immich settings were changed");
    Ok(Json(shown(&s)))
}

async fn forget(
    State(app): Shared,
    Extension(access): Extension<Access>,
) -> Result<Json<Value>, Problem> {
    owner_only(access)?;
    // Not while an ask runs: it read the key already, and should end before it is forgotten.
    let _turn = ASKING.try_lock().map_err(|_| said(Fault::Busy))?;
    let config = app.config.clone();
    let was = tokio::task::spawn_blocking(move || key::remove(&config))
        .await
        .map_err(|_| problem(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong."))??;
    if was {
        tracing::info!("the Immich settings were removed");
    }
    Ok(Json(shown(&Settings::default())))
}

/// Version, key and album, each refused in words (section 6). Each answer is parsed into its
/// own typed struct (`immich::wire`).
async fn album_of(client: &Client) -> Result<(String, Vec<String>, Album), Fault> {
    let version: wire::Version = match client.get(Get::Version).await? {
        Answer::Json(b) => wire::parse(&b, "version")?,
        Answer::Status(code) => return Err(status(code, Fault::Key403)),
    };
    let (major, minor, patch) = (version.major, version.minor, version.patch);
    if major != 4 {
        return Err(Fault::Version(major, minor));
    }
    let me: wire::KeyMe = match client.get(Get::KeyMe).await? {
        Answer::Json(b) => wire::parse(&b, "key")?,
        Answer::Status(code) => return Err(status(code, Fault::Key403)),
    };
    let perms = me.permissions;
    // A key that names no right is not known to only read (security NIT 3 of the T15 panel).
    if perms.is_empty() {
        return Err(Fault::Key403);
    }
    if perms
        .iter()
        .any(|p| !READ_PERMISSIONS.contains(&p.as_str()))
    {
        return Err(Fault::MoreRights);
    }
    let wire::Albums(albums) = match client.get(Get::Album).await? {
        Answer::Json(b) => wire::parse(&b, "albums")?,
        Answer::Status(code) => return Err(status(code, Fault::Key403)),
    };
    // "Album name (exact match)" in v4.0.0; checked again here.
    let named: Vec<&wire::AlbumDto> = albums
        .iter()
        .filter(|a| a.album_name == immich::ALBUM)
        .collect();
    let album = match named.as_slice() {
        [] => return Err(Fault::NoAlbum),
        [one] if !one.id.is_empty() => Album {
            id: one.id.clone(),
            count: one.asset_count,
        },
        [_] => return Err(Fault::Unknown("album")),
        many => return Err(Fault::Albums(many.len())),
    };
    if album.count > MOST_ITEMS {
        return Err(Fault::OverCap);
    }
    Ok((format!("{major}.{minor}.{patch}"), perms, album))
}

fn status(code: u16, forbidden: Fault) -> Fault {
    match code {
        401 => Fault::Key401,
        403 => forbidden,
        300..=399 => Fault::Unknown("redirect"),
        _ => Fault::Unknown("status"),
    }
}

/// The album's items, page by page with the cursor, each once by its id.
async fn items_of(client: &Client, album: &Album) -> Result<Vec<Item>, Fault> {
    let most = album.count.max(0) as usize + immich::EXTRA_ITEMS;
    let most_pages = most / PAGE + 2;
    let mut cursor: Option<String> = None;
    let (mut got, mut pages) = (0usize, 0usize);
    let mut ids: HashSet<String> = HashSet::new();
    let mut items = Vec::new();
    loop {
        pages += 1;
        if pages > most_pages {
            return Err(Fault::Unknown("too many pages"));
        }
        let mut body =
            json!({"filter": {"albumIds": {"any": [album.id]}}, "size": PAGE, "withExif": true});
        if let Some(c) = &cursor {
            body["cursor"] = json!(c);
        }
        let page: wire::Search = match client.search(&body).await? {
            Answer::Json(b) => wire::parse(&b, "search")?,
            Answer::Status(code) => return Err(status(code, Fault::Album403)),
        };
        got += page.assets.items.len();
        if got > most {
            return Err(Fault::Unknown("too many items"));
        }
        for dto in page.assets.items {
            let item = item_of(dto)?;
            if ids.insert(item.id.clone()) {
                items.push(item);
            }
        }
        cursor = match page.assets.next_cursor {
            None => None,
            Some(c) if !c.is_empty() => Some(c),
            Some(_) => return Err(Fault::Unknown("cursor")),
        };
        if cursor.is_none() {
            return Ok(items);
        }
    }
}

/// One item as TidyDrive keeps it.
fn item_of(dto: wire::AssetDto) -> Result<Item, Fault> {
    let bad = Fault::Unknown("item");
    if dto.id.is_empty() {
        return Err(bad);
    }
    let modified =
        chrono::DateTime::parse_from_rfc3339(&dto.file_modified_at).map_err(|_| bad.clone())?;
    let modified_ns = modified.timestamp_nanos_opt().ok_or(bad)?;
    Ok(Item {
        id: dto.id,
        path: dto.original_path.filter(|p| !p.is_empty()),
        name: dto.original_file_name,
        trashed: dto.is_trashed,
        modified_ns,
        size: dto.exif_info.and_then(|e| e.file_size_in_byte),
        motion: dto.live_photo_video_id.is_some_and(|s| !s.is_empty()),
    })
}

/// The settings, or "not set up".
fn ready_settings(app: &App) -> Result<Settings, Problem> {
    match read(app)? {
        Some(s) if s.key.is_some() && !s.address.is_empty() => Ok(s),
        _ => Err(said(Fault::NotSetUp)),
    }
}

async fn test(
    State(app): Shared,
    Extension(access): Extension<Access>,
) -> Result<Json<Value>, Problem> {
    owner_only(access)?;
    let _turn = ASKING.try_lock().map_err(|_| said(Fault::Busy))?;
    let s = ready_settings(&app)?;
    let ask = async {
        let client = Client::new(&s).await?;
        album_of(&client).await
    };
    let (version, perms, album) = tokio::time::timeout(immich::WHOLE, ask)
        .await
        .map_err(|_| said(Fault::Whole))?
        .map_err(said)?;
    Ok(Json(json!({"words": [
        format!("Immich {version} answers at this address."),
        format!("The key can only read ({}).", perms.join(", ")),
        format!("The album '{}' holds {}.", immich::ALBUM, crate::safe::count(album.count, "item", "items")),
        "TidyDrive refuses items in Immich's trash, and files whose time differs from Immich's by more than 2 seconds.".to_string(),
    ]})))
}

async fn list(
    State(app): Shared,
    Extension(access): Extension<Access>,
) -> Result<Json<Value>, Problem> {
    owner_only(access)?;
    let _turn = ASKING.try_lock().map_err(|_| said(Fault::Busy))?;
    let s = ready_settings(&app)?;
    let ask = async {
        let client = Client::new(&s).await?;
        let (_, _, album) = album_of(&client).await?;
        let items = items_of(&client, &album).await?;
        Ok::<_, Fault>((album, items))
    };
    let (album, items) = tokio::time::timeout(immich::WHOLE, ask)
        .await
        .map_err(|_| said(Fault::Whole))?
        .map_err(said)?;
    let read_at = crate::db::now();
    let items = Arc::new(items);
    // Rows 1 to 8, and what rows 9 to 14 need once: the hidden prefixes, what is binned.
    let (mapped, in_bin) = {
        let (items, folder) = (items.clone(), s.folder.clone());
        with_db(&app, move |conn, app| {
            let hidden = crate::db::hidden_keys(conn)?;
            let in_bin = crate::safe::mirror::in_bin_paths(conn, &app.config.root.path)?;
            Ok((immich::map::map_all(&items, &folder, &hidden), in_bin))
        })
        .await?
    };
    let in_bin = Arc::new(in_bin);
    let mut answers: Vec<Option<Result<immich::check::Ready, String>>> = vec![None; items.len()];
    let mut to_check: Vec<(usize, Vec<u8>)> = Vec::new();
    for (n, m) in mapped.into_iter().enumerate() {
        match m {
            Ok(path) => to_check.push((n, path)),
            Err(why) => answers[n] = Some(Err(why.words().to_string())),
        }
    }
    // Rows 9 to 14, 500 items per short call on its own connection.
    for slice in to_check.chunks(immich::SLICE) {
        let slice = slice.to_vec();
        let (items, in_bin) = (items.clone(), in_bin.clone());
        let done = with_db(&app, move |conn, app| {
            let asked: Vec<immich::check::Asked> = slice
                .into_iter()
                .map(|(n, path)| immich::check::Asked {
                    n,
                    item: &items[n],
                    path,
                })
                .collect();
            Ok(immich::check::check_slice(
                conn,
                &app.config,
                &app.engine,
                &in_bin,
                &asked,
            )?)
        })
        .await?;
        for (n, answer) in done {
            answers[n] = Some(answer);
        }
    }
    // The copies that would stay, by the Plan's keeper rule, leaving out every ready item of
    // this list (safety MUST 1 of the T15 panel).
    let ready_ids: HashSet<i64> = answers
        .iter()
        .filter_map(|a| match a {
            Some(Ok(r)) => Some(r.file),
            _ => None,
        })
        .collect();
    let copies: std::collections::HashMap<i64, i64> = {
        let in_bin = in_bin.clone();
        with_db(&app, move |conn, app| {
            let mut out = std::collections::HashMap::new();
            for &file in &ready_ids {
                let n =
                    immich::check::copies_outside(conn, &app.config, &in_bin, &ready_ids, file)?;
                out.insert(file, n);
            }
            Ok(out)
        })
        .await?
    };
    let mut ready = Vec::new();
    let mut refused_list = Vec::new();
    for (n, answer) in answers.into_iter().enumerate() {
        let item = &items[n];
        match answer {
            Some(Ok(r)) => {
                let path =
                    immich::map::archive_path(item.path.as_deref(), &s.folder).unwrap_or_default();
                ready.push(json!({
                    "ref": format!("f{}", r.file),
                    "path": String::from_utf8_lossy(&path),
                    "immichName": item.name,
                    "size": r.size,
                    "copies": copies.get(&r.file).copied().unwrap_or(0),
                    "motion": item.motion,
                    // What the delete carries into its Plan, to be checked again at the run
                    // (planning MUST 7).
                    "listed": {
                        "id": format!("f{}", r.file),
                        "size": r.size,
                        // As text: past what the page's numbers hold exactly.
                        "mtime_ns": r.mtime_ns.to_string(),
                        "ino": r.ino.to_string(),
                        "hash": r.hash.as_ref().map(hex::encode),
                    },
                }));
            }
            Some(Err(why)) => refused_list.push(json!({
                "shown": item.path.clone().unwrap_or_else(|| item.name.clone()),
                "why": why,
            })),
            None => {
                return Err(problem(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong.",
                ));
            }
        }
    }
    let given = items.len() as i64;
    let not_given = (album.count - given).max(0);
    let mut lines = Vec::new();
    if not_given > 0 {
        lines.push(format!(
            "{} of the album {} not given to TidyDrive (locked in Immich).",
            crate::safe::count(not_given, "item", "items"),
            if not_given == 1 { "was" } else { "were" }
        ));
    }
    Ok(Json(json!({
        "album": {"items": album.count, "given": given, "readAt": read_at},
        "ready": ready,
        "refused": refused_list,
        "notGiven": not_given,
        "words": lines,
    })))
}
