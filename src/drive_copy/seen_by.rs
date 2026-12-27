//! The drives list as one person may read it (UI review 2b round 2, R2-2 and R2-3; rulings
//! "UI round 2" and I). The list shared by everyone holds only facts of the drives (design
//! review 2b R3, NIT A); this adds what is the person's own before it goes out:
//! - the newest copy they may see: family their own newest copy, never another person's (its
//!   job, its folder, its words); the owner the newest copy of anyone (every folder);
//! - each drive says where a copy of this person would go by default (ruling N1).
//!
//! A scan is about the drive, not a person's folder, so its figures stay: Look inside and the
//! Plan need them. The names it gives of things on the drive (not read, not looked at) are for
//! those who may look inside: a viewer gets the counts only, as for the drive's files.

use super::*;

/// Rewrites a drives list for this person.
pub fn for_person(conn: &Connection, engine: &Engine, seen: &Seen, list: &mut Value) -> Result<()> {
    let me = seen.who.key();
    let day = plan::day(engine, engine.now());
    let dated_root = engine.config.drives.folder.clone();
    // Windows shares: the person's last copy from each, and where a new one would go.
    if let Some(shares) = list.get_mut("shares").and_then(Value::as_array_mut) {
        for share in shares {
            let label = share["name"].as_str().unwrap_or("").to_string();
            let key = share["id"].as_str().unwrap_or("").to_string();
            share["copy"] = if seen.is_owner() {
                crate::drives::last_copy(conn, &key, None)?
            } else {
                crate::drives::last_copy_by(conn, &key, None, &me)?
            }
            .unwrap_or(Value::Null);
            shown_copy(seen, &mut share["copy"]);
            let dated = format!("{}/{}/{}", dated_root, folder_name(&label), day);
            share["copyTo"] = match plan::default_target(seen, &dated, &label, &day) {
                Ok(path) => json!({"path": lossy(&path), "pick": false}),
                Err(_) => json!({"path": null, "pick": true}),
            };
        }
    }
    let Some(drives) = list.get_mut("drives").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    for drive in drives {
        let Some(parts) = drive.get_mut("parts").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in parts {
            if matches!(seen.access, crate::web_safe::Access::Viewer { .. })
                && let Some(scan) = part.get_mut("scan").and_then(Value::as_object_mut)
            {
                for names in ["notRead", "leftNames", "proofBytes"] {
                    scan.remove(names);
                }
            }
            let label = shown_name(part);
            // Family sees only their own copies: the newest one they made, even when someone
            // else copied the drive after them (design review 2b round 3, NIT B).
            let key = part_key(part);
            // Drives that cannot be told apart have nothing kept shown (`list`).
            part["copy"] = if part["twin"].as_str().is_some_and(|w| !w.is_empty()) {
                None
            } else if seen.is_owner() {
                crate::drives::last_copy(conn, &key, Some(part))?
            } else {
                crate::drives::last_copy_by(conn, &key, Some(part), &me)?
            }
            .unwrap_or(Value::Null);
            shown_copy(seen, &mut part["copy"]);
            // What the helper says of a closed drive, what it is made or locked with, and what
            // unlocks it, is for the owner; the page has plain words for each state. A note of an
            // open drive is of its files: for those who may look inside.
            let viewer = matches!(seen.access, crate::web_safe::Access::Viewer { .. });
            if !seen.is_owner()
                && let Some(o) = part.as_object_mut()
            {
                let closed = o.get("path").is_none_or(Value::is_null);
                if closed || viewer {
                    o.insert("message".into(), json!(""));
                }
                if closed {
                    o.insert("format".into(), json!(""));
                    o.insert("fstype".into(), json!(""));
                }
                o.insert("unlock".into(), json!([]));
                if o.get("hiddenFiles")
                    .and_then(Value::as_str)
                    .is_some_and(|w| !w.is_empty())
                {
                    o.insert("hiddenFiles".into(), json!(crate::drives::HIDDEN_FILES));
                }
                for own in ["uuid", "partuuid", "set", "setOf", "hides", "mark"] {
                    o.remove(own);
                }
            }
            let dated = format!("{}/{}/{}", dated_root, folder_name(&label), day);
            part["copyTo"] = match plan::default_target(seen, &dated, &label, &day) {
                Ok(path) => json!({"path": lossy(&path), "pick": false}),
                Err(_) => json!({"path": null, "pick": true}),
            };
        }
    }
    Ok(())
}

/// A copy as this person may read it: its folder named only when they may see it (security
/// review 3a MUST 2, the "UI round 2" rule: no answer names a path its reader may not see).
pub fn shown_copy(seen: &Seen, copy: &mut Value) {
    if seen.access == crate::web_safe::Access::Owner {
        return;
    }
    if let Some(target) = copy.get("target").and_then(Value::as_str) {
        let path = target.as_bytes();
        if !seen.inside(path) || seen.hidden_for_me(path) {
            // The finished line names the folder too (handover 16 part A): "into the Archive".
            if let Some(message) = copy.get("message").and_then(Value::as_str) {
                let named = format!(" into {}", folder_words(path));
                copy["message"] = json!(message.replace(&named, " into the Archive"));
            }
            copy["target"] = json!(crate::access::OUTSIDE);
        }
    }
}
