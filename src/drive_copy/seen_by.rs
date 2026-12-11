//! The drives list as one person may read it (UI review 2b round 2, R2-2 and R2-3; rulings
//! "UI round 2" and I). The list is made once for everyone; before it goes out:
//! - family never sees another person's copy: its job, its folder, its words; they see the
//!   newest copy of their own. The owner sees the newest copy of anyone (every folder);
//! - each drive says where a copy of this person would go by default (ruling N1).
//!
//! A scan is about the drive, not a person's folder, and carries no path, so it stays: Look
//! inside and the Plan's figures need it.

use super::*;

/// Rewrites a drives list for this person.
pub fn for_person(conn: &Connection, engine: &Engine, seen: &Seen, list: &mut Value) -> Result<()> {
    let me = seen.who.key();
    let day = plan::day(engine, engine.now());
    let dated_root = engine.config.drives.folder.clone();
    let Some(drives) = list.get_mut("drives").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    for drive in drives {
        let Some(parts) = drive.get_mut("parts").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in parts {
            let label = shown_name(part);
            // Family sees only their own copies: the newest one they made, even when someone
            // else copied the drive after them (design review 2b round 3, NIT B).
            if !seen.is_owner() {
                let key = part_key(part);
                part["copy"] = crate::drives::last_copy_by(conn, &key, &me)?.unwrap_or(Value::Null);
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
