//! Immich v4.0.0's answers as TidyDrive reads them (security S1 of the T15 panel): each answer
//! is parsed straight into a typed struct that names only the fields TidyDrive reads; every other
//! field is skipped without being kept. An answer is at most 32 MiB (`http`), and each list in an
//! answer has a cap of its own: a search page at most `MOST_PAGE_ITEMS` items, the key at most
//! `MOST_PERMISSIONS` permissions, the albums answer at most `MOST_ALBUMS` albums. Each list is
//! counted while it is read, and refused at the first item past its cap, before it is kept (in
//! the words of an answer this TidyDrive does not know). So a wrong answer (a dense array, a huge
//! list) costs no more memory than its bytes.

use super::{EXTRA_ITEMS, Fault, PAGE};
use serde::de::{self, DeserializeOwned, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

/// At most this many items in one search page: Immich's page plus the extra allowed.
pub const MOST_PAGE_ITEMS: usize = PAGE + EXTRA_ITEMS;

/// At most this many permissions on the key. A read-only key lists 2 or 3. The cap sits above the
/// number of permission names Immich has (well over 64, under 256 as we read its list), so a key
/// with every one ticked still gets "This key can change things", not an unknown answer.
pub const MOST_PERMISSIONS: usize = 256;

/// At most this many albums in the answer to `GET /api/albums?name=To%20delete`: the name is an
/// exact match in v4.0.0, so 0 or 1 are expected (more are refused by name, `Fault::Albums`).
pub const MOST_ALBUMS: usize = 100;

/// Parses one answer; anything else than the expected shape is an answer this TidyDrive does
/// not know.
pub fn parse<T: DeserializeOwned>(bytes: &[u8], what: &'static str) -> Result<T, Fault> {
    serde_json::from_slice(bytes).map_err(|_| Fault::Unknown(what))
}

/// `GET /api/server/version`.
#[derive(Deserialize)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

/// `GET /api/api-keys/me`.
#[derive(Deserialize)]
pub struct KeyMe {
    #[serde(deserialize_with = "capped::<_, String, MOST_PERMISSIONS>")]
    pub permissions: Vec<String>,
}

/// `GET /api/albums?name=...`.
#[derive(Deserialize)]
pub struct Albums(
    #[serde(deserialize_with = "capped::<_, AlbumDto, MOST_ALBUMS>")] pub Vec<AlbumDto>,
);

/// One album of `GET /api/albums?name=...`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumDto {
    pub id: String,
    pub album_name: String,
    pub asset_count: i64,
}

/// `POST /api/search/metadata`.
#[derive(Deserialize)]
pub struct Search {
    pub assets: SearchAssets,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchAssets {
    #[serde(deserialize_with = "capped::<_, AssetDto, MOST_PAGE_ITEMS>")]
    pub items: Vec<AssetDto>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// The fields of `AssetResponseDto` TidyDrive reads. Those v4.0.0 makes required are required
/// here; `originalPath` may be missing (the item is then refused, not the answer).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetDto {
    pub id: String,
    #[serde(default)]
    pub original_path: Option<String>,
    pub original_file_name: String,
    pub is_trashed: bool,
    #[allow(dead_code)]
    pub is_offline: bool,
    pub file_modified_at: String,
    #[serde(rename = "type")]
    #[allow(dead_code)]
    pub kind: String,
    #[allow(dead_code)]
    pub visibility: String,
    #[serde(default)]
    pub exif_info: Option<Exif>,
    #[serde(default)]
    pub live_photo_video_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Exif {
    #[serde(default)]
    pub file_size_in_byte: Option<i64>,
}

/// A list of at most `MOST` items, refused at the first one past it: no more than `MOST` items
/// are ever kept.
fn capped<'de, D, T, const MOST: usize>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Capped<T, const MOST: usize>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>, const MOST: usize> Visitor<'de> for Capped<T, MOST> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            write!(f, "a list of at most {MOST} items")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(item) = seq.next_element::<T>()? {
                if out.len() == MOST {
                    return Err(de::Error::custom("too many items"));
                }
                out.push(item);
            }
            Ok(out)
        }
    }
    d.deserialize_seq(Capped::<T, MOST>(std::marker::PhantomData))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(n: usize) -> String {
        format!(
            r#"{{"id":"7e57d71e-0000-4000-8000-{n:012}","originalFileName":"a.jpg","isTrashed":false,"isOffline":false,"fileModifiedAt":"2017-07-14T02:40:00.000Z","type":"IMAGE","visibility":"timeline","unknown":{{"deep":[1,2,3]}}}}"#
        )
    }

    #[test]
    fn unknown_fields_are_skipped_and_the_items_capped() {
        let page = |n: usize| {
            let items: Vec<String> = (0..n).map(item).collect();
            format!(
                r#"{{"assets":{{"items":[{}],"nextCursor":null,"facets":[0,0]}}}}"#,
                items.join(",")
            )
        };
        let ok: Search = parse(page(MOST_PAGE_ITEMS).as_bytes(), "search").unwrap();
        assert_eq!(ok.assets.items.len(), MOST_PAGE_ITEMS);
        assert!(ok.assets.items[0].original_path.is_none());
        assert!(parse::<Search>(page(MOST_PAGE_ITEMS + 1).as_bytes(), "search").is_err());
        // A dense array is refused at its first element.
        let dense = format!(r#"{{"assets":{{"items":[{}0]}}}}"#, "0,".repeat(100_000));
        assert!(parse::<Search>(dense.as_bytes(), "search").is_err());
        // A required field missing.
        let missing = page(1).replace(r#""isTrashed":false,"#, "");
        assert!(parse::<Search>(missing.as_bytes(), "search").is_err());
    }

    #[test]
    fn the_key_permissions_and_the_albums_are_capped() {
        let key = |n: usize| {
            format!(
                r#"{{"id":"x","permissions":[{}]}}"#,
                vec![r#""a""#; n].join(",")
            )
        };
        let ok: KeyMe = parse(key(MOST_PERMISSIONS).as_bytes(), "key").unwrap();
        assert_eq!(ok.permissions.len(), MOST_PERMISSIONS);
        assert!(parse::<KeyMe>(key(MOST_PERMISSIONS + 1).as_bytes(), "key").is_err());
        let one = r#"{"id":"a","albumName":"To delete","assetCount":3,"shared":false}"#;
        let albums = |n: usize| format!("[{}]", vec![one; n].join(","));
        let ok: Albums = parse(albums(MOST_ALBUMS).as_bytes(), "albums").unwrap();
        assert_eq!(ok.0.len(), MOST_ALBUMS);
        assert_eq!(ok.0[0].asset_count, 3);
        let none: Albums = parse(b"[]", "albums").unwrap();
        assert!(none.0.is_empty());
        assert!(parse::<Albums>(albums(MOST_ALBUMS + 1).as_bytes(), "albums").is_err());
    }
}
