//! Who may do what in a place (03 section 10, ruling 12 G): the one role check, and the second
//! wall in front of the handlers that reads the place from the query.

use super::Place;
use crate::web_safe::Access;

/// What a person needs to do there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    See,
    /// Change the thing itself: rename, move or delete it.
    Change,
    /// Write into the folder: a target of a copy or a move, a new folder or file, an upload.
    Into,
}

/// What a route does in a place, for the one role check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// The list of places.
    Places,
    /// A folder's contents or its tree.
    Look,
    /// A file's bytes: preview or download. Since ruling 2a-I it is allowed exactly where Look
    /// is, for every role and place (a unit test pins that); it stays its own word so the
    /// view route's second wall says what it guards, and so a later split is one line.
    View,
    /// Anything that changes the place.
    Change,
}

/// The one role check for places (03 section 10, ruling 12 G). The owner may do everything.
/// Family may look at, preview and download anything in every place, inside what their folders
/// allow; changes on drives stay the owner's. Viewers look at and preview the Archive and its
/// Safe Bin (ruling 2a-I: Safe Bin items are looked at by what the person may see), never
/// change anything; drives are not theirs to look into at all.
pub fn role_allows(access: Access, place: &Place, act: Act) -> bool {
    if act == Act::Places {
        return true;
    }
    // Nothing on a Windows share is ever changed, by anyone, the owner too (MUST a): refused
    // here by rule, before the owner's arm, whatever the helper or the mount says.
    if let Place::Share(_) = place {
        return act != Act::Change && !matches!(access, Access::Viewer { .. });
    }
    match access {
        Access::Owner => true,
        Access::Family => match place {
            Place::Archive => true,
            Place::Drive(_) | Place::Bin | Place::DriveBin(_) => act != Act::Change,
            Place::Share(_) => false,
        },
        Access::Viewer { .. } => match place {
            Place::Archive => act != Act::Change,
            Place::Bin => act != Act::Change,
            Place::Drive(_) | Place::DriveBin(_) | Place::Share(_) => false,
        },
    }
}

/// The second wall, in front of the handlers: a route of this module asked for a place the
/// person's role may not use there is refused before it runs. The place comes from the query.
pub fn query_allows(access: Access, path: &str, query: Option<&str>) -> bool {
    let act = match path {
        "/api/place/list" | "/api/place/tree" => Act::Look,
        "/api/view" => Act::View,
        _ => return true,
    };
    // Keys are read as the extractor reads them, %-escapes undone (`pl%61ce` is `place`); a
    // key that cannot be read at all makes the whole query unreadable.
    let mut broken = false;
    let mut places = Vec::new();
    for pair in query.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match unescape(k) {
            Some(k) if k == "place" => places.push(unescape(v)),
            Some(_) => {}
            None => broken = true,
        }
    }
    let place = match places.as_slice() {
        [Some(word)] if !broken => Place::parse(word),
        _ => None,
    };
    match place {
        Some(place) => role_allows(access, &place, act),
        // A query the handler would refuse anyway: only the owner gets as far as its words.
        None => access == Access::Owner,
    }
}

/// Undoes the %-escapes of a query value; None when one is broken or not text.
fn unescape(v: &str) -> Option<String> {
    let mut out = Vec::new();
    let b = v.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let hex = b.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_role_table() {
        let owner = Access::Owner;
        let family = Access::Family;
        let all = Access::Viewer { everything: true };
        let some = Access::Viewer { everything: false };
        let drive = Place::Drive("7e57d71e".into());
        let drive_bin = Place::DriveBin("7e57d71e".into());
        let share = Place::Share("0123456789abcdef".into());
        for p in [&Place::Archive, &drive, &Place::Bin, &drive_bin] {
            for a in [Act::Places, Act::Look, Act::View, Act::Change] {
                assert!(role_allows(owner, p, a));
            }
        }
        // A share: look, view and copy from, for the owner and family; never a change, the
        // owner's included (MUST a); viewers its name only (ruling BT.2.2).
        for (a, look) in [(owner, true), (family, true), (all, false), (some, false)] {
            assert!(role_allows(a, &share, Act::Places));
            assert_eq!(role_allows(a, &share, Act::Look), look);
            assert_eq!(role_allows(a, &share, Act::View), look);
            assert!(!role_allows(a, &share, Act::Change));
        }
        for (p, look, view, change) in [
            (&Place::Archive, true, true, true),
            (&drive, true, true, false),
            (&Place::Bin, true, true, false),
            (&drive_bin, true, true, false),
        ] {
            assert_eq!(role_allows(family, p, Act::Look), look);
            assert_eq!(role_allows(family, p, Act::View), view);
            assert_eq!(role_allows(family, p, Act::Change), change);
        }
        for v in [all, some] {
            assert!(role_allows(v, &Place::Archive, Act::Look));
            assert!(role_allows(v, &Place::Archive, Act::View));
            assert!(role_allows(v, &Place::Bin, Act::Look));
            // Ruling 2a-I: a viewer may preview a Safe Bin item it may see, never change one.
            assert!(role_allows(v, &Place::Bin, Act::View));
            assert!(!role_allows(v, &Place::Bin, Act::Change));
            for p in [&drive, &drive_bin] {
                for a in [Act::Look, Act::View, Act::Change] {
                    assert!(!role_allows(v, p, a));
                }
            }
            for p in [&Place::Archive, &Place::Bin] {
                assert!(!role_allows(v, p, Act::Change));
            }
            assert!(role_allows(v, &drive, Act::Places));
        }
    }

    #[test]
    fn view_is_allowed_exactly_where_look_is() {
        let places = [
            Place::Archive,
            Place::Bin,
            Place::Drive("7e57d71e".into()),
            Place::DriveBin("7e57d71e".into()),
            Place::Share("0123456789abcdef".into()),
        ];
        for a in [
            Access::Owner,
            Access::Family,
            Access::Viewer { everything: true },
            Access::Viewer { everything: false },
        ] {
            for p in &places {
                assert_eq!(role_allows(a, p, Act::View), role_allows(a, p, Act::Look));
            }
        }
    }

    #[test]
    fn the_second_wall_reads_the_place_from_the_query() {
        let viewer = Access::Viewer { everything: true };
        let q = |s: &str| Some(s.to_string());
        let allows = |a, p: &str, s: Option<String>| query_allows(a, p, s.as_deref());
        assert!(allows(viewer, "/api/place/list", q("place=bin")));
        assert!(!allows(
            viewer,
            "/api/place/list",
            q("place=drive:7e57d71e")
        ));
        assert!(!allows(
            viewer,
            "/api/place/list",
            q("place=drive%3A7e57d71e&rel=")
        ));
        assert!(!allows(
            viewer,
            "/api/place/tree",
            q("rel=&place=drive%3a7e57d71e")
        ));
        assert!(!allows(
            viewer,
            "/api/view",
            q("place=drive:7e57d71e&rel=61")
        ));
        assert!(allows(viewer, "/api/view", q("place=archive&id=f1")));
        assert!(allows(viewer, "/api/view", q("place=bin&batch=b&n=1")));
        // Two places, a broken escape or none at all: only the owner gets to the handler.
        assert!(!allows(
            viewer,
            "/api/view",
            q("place=archive&place=drive:7e57d71e")
        ));
        assert!(!allows(viewer, "/api/view", q("place=%zz")));
        assert!(!allows(viewer, "/api/view", None));
        assert!(!allows(Access::Family, "/api/view", None));
        assert!(allows(Access::Owner, "/api/view", None));
        assert!(allows(
            Access::Family,
            "/api/view",
            q("place=drive:7e57d71e&rel=61")
        ));
        // Keys are %-decoded as the extractor decodes them.
        assert!(!allows(
            viewer,
            "/api/view",
            q("pl%61ce=drive%3A7e57d71e&rel=61")
        ));
        assert!(!allows(
            viewer,
            "/api/place/list",
            q("pl%61ce=drive:7e57d71e&place=archive")
        ));
        assert!(!allows(viewer, "/api/view", q("place=archive&%zz=1")));
        assert!(allows(viewer, "/api/view", q("pl%61ce=archive&id=f1")));
        assert!(!allows(
            viewer,
            "/api/place/list",
            q("place=share%3A0123456789abcdef")
        ));
        assert!(!allows(
            viewer,
            "/api/view",
            q("place=share:0123456789abcdef&rel=61")
        ));
        assert!(allows(
            Access::Family,
            "/api/view",
            q("place=share:0123456789abcdef&rel=61")
        ));
        assert!(allows(viewer, "/api/places", None));
        assert!(allows(viewer, "/api/tree/0", None));
    }
}
