//! Which drive is which (drive safety update). A file system's number (its UUID) is not enough:
//! a cloned drive has the same one. A drive's key is that number and a short fingerprint of the
//! disk's own serial and the partition's place on it, so what is kept of one drive (scans,
//! copies, changes, waiting jobs) is never tied to its clone. Where even that does not tell two
//! plugged-in drives apart, both are refused in words. And whether a drive was closed properly,
//! as the host's helper says it.

use super::*;

/// Said when two plugged-in drives have the same number and the same serial.
pub const TWINS: &str = "Two drives that are plugged in now cannot be told apart: they have the same number and the same serial. Eject or unplug one of them, then try again. Nothing was changed.";
/// Said of something kept by the number alone, by a version before this one.
pub const WHICH_DRIVE: &str = "This was made by an earlier version, which knew a drive only by its number. A copy of the drive has the same number, so TidyDrive cannot be sure which drive is meant. Nothing was changed.";
const NOT_CONNECTED: &str = "That drive is not connected any more.";

/// The key a drive's part is known by from one plug-in to the next. The device name in the
/// helper's id ("sdi-SERIAL/sdi1") changes from one plug-in to the next, so it is left out.
pub fn part_key(part: &Value) -> String {
    let id = part["id"].as_str().unwrap_or("");
    let number = number_of(part);
    if number.is_empty() {
        return id.to_string();
    }
    key_of(&number, id)
}

/// The file system's number, as it was the whole key before this version.
fn number_of(part: &Value) -> String {
    part["uuid"].as_str().unwrap_or("").trim().to_lowercase()
}

fn key_of(number: &str, id: &str) -> String {
    let (disk, name) = id.split_once('/').unwrap_or((id, ""));
    let (device, serial) = disk.split_once('-').unwrap_or((disk, ""));
    let place = name.strip_prefix(device).unwrap_or(name);
    // An id of another shape is taken whole: never the number alone.
    let of = if name.is_empty() {
        format!("{id}\0")
    } else {
        format!("{serial}\0{place}")
    };
    let mark = blake3::hash(of.as_bytes()).to_hex();
    format!("{number}_{}", &mark[..12])
}

/// Whether a key is one of a version before this one: the number alone.
pub fn number_alone(key: &str) -> bool {
    !key.is_empty() && !key.contains(['_', '/', ':'])
}

/// The file system's number in a key: how a version before this one knew the drive.
pub(crate) fn number_in(key: &str) -> Option<&str> {
    key.split_once('_').map(|(number, _)| number)
}

/// Whether the helper's id of a part ("sdi-SERIAL/sdi1") names its disk's own serial. An id of
/// another shape, which no helper gives, is in the key whole.
pub(super) fn has_serial(id: &str) -> bool {
    let Some((disk, _)) = id.split_once('/') else {
        return !id.is_empty();
    };
    disk.split_once('-')
        .is_some_and(|(_, serial)| !serial.is_empty())
}

/// Every part of the helper's list, with its drive's id.
pub(crate) fn parts(answer: &Value) -> impl Iterator<Item = (&str, &Value)> {
    answer["drives"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|d| {
            let id = d["id"].as_str().unwrap_or("");
            let parts = d["parts"].as_array().into_iter().flatten();
            parts.map(move |p| (id, p))
        })
}

/// The one part this key, or this id of the helper's, names in its list: None when it is not
/// there. Refused when it cannot be said for certain which one is meant.
pub(crate) fn the_part<'a>(answer: &'a Value, key: &str) -> Result<Option<(&'a str, &'a Value)>> {
    let named = |p: &Value| part_key(p) == key || p["id"].as_str() == Some(key);
    let Some((drive, part)) = parts(answer).find(|(_, p)| named(p)) else {
        if number_alone(key) && parts(answer).any(|(_, p)| number_of(p) == key) {
            return refuse(WHICH_DRIVE);
        }
        return Ok(None);
    };
    if is_twin(answer, part) {
        return refuse(TWINS);
    }
    Ok(Some((drive, part)))
}

/// `the_part`, refused in words when it is not there.
pub(crate) fn the_part_or_gone<'a>(answer: &'a Value, key: &str) -> Result<(&'a str, &'a Value)> {
    the_part(answer, key)?.ok_or_else(|| Refusal::new(NOT_CONNECTED).into())
}

/// Whether another part of the list has the same key: nothing kept can be tied to either.
pub(crate) fn is_twin(answer: &Value, part: &Value) -> bool {
    let key = part_key(part);
    parts(answer).filter(|(_, p)| part_key(p) == key).count() > 1
}

/// Whether another part of the list has the same number: the pages say so.
pub(crate) fn same_number(answer: &Value, part: &Value) -> bool {
    let number = number_of(part);
    !number.is_empty()
        && parts(answer)
            .filter(|(_, p)| number_of(p) == number)
            .count()
            > 1
}

/// Whether files on the drive may not show, as it was not closed properly: the helper says so
/// (`UNCLEAN`), or a helper before this version does not say it of a format that keeps a journal
/// (`UNKNOWN`). "" when nothing is held back.
pub(crate) fn may_miss(part: &Value) -> &'static str {
    match part["incomplete"].as_bool() {
        Some(true) => UNCLEAN,
        Some(false) => "",
        None if keeps_journal(part) => UNKNOWN,
        None => "",
    }
}

pub(crate) const UNCLEAN: &str = "unclean";
pub(crate) const UNKNOWN: &str = "unknown";

/// The formats that write a change first in a journal: after a drive was pulled out, what is
/// only there does not show when it is opened read-only.
pub(crate) fn keeps_journal(part: &Value) -> bool {
    let kind = part["fstype"].as_str().unwrap_or("").to_ascii_lowercase();
    ![
        "vfat", "fat", "fat16", "fat32", "msdos", "exfat", "ext2", "iso9660", "udf", "apfs",
    ]
    .contains(&kind.as_str())
}

/// Whether files may have been missing from a scan: what was written with it, or, for a scan by
/// a version that did not ask (None), whether the drive's format can hold files back at all.
pub(crate) fn missed(kept: Option<String>, part: &Value) -> String {
    kept.unwrap_or_else(|| if keeps_journal(part) { UNKNOWN } else { "" }.to_string())
}

/// What a person reads for `may_miss`: "" when nothing is held back.
pub(crate) fn miss_words(code: &str, part: &Value) -> &'static str {
    match code {
        "" => "",
        UNCLEAN
            if part["fstype"]
                .as_str()
                .unwrap_or("")
                .to_ascii_lowercase()
                .starts_with("ntfs") =>
        {
            "This drive was not closed properly the last time it was used, so some files on it may not show here. Do not wipe it. Connect it to a Windows computer, right-click the drive, choose Properties, Tools, Check, and let Windows repair it. Then eject it there and connect it here again."
        }
        UNCLEAN => {
            "This drive was not closed properly the last time it was used, so some files on it may not show here. Do not wipe it. Connect it to the computer it was used on, eject it there, then connect it here again."
        }
        _ => {
            "TidyDrive cannot tell whether this drive was closed properly, so some files on it may not show here. Do not wipe it on the word of this check. The drive helper on the server needs an update to tell."
        }
    }
}

/// The same for a Plan or Look inside: the drive's own words when it is so now, else those of the
/// scan it rests on.
pub(crate) fn plan_words(code: &str, part: &Value) -> &'static str {
    let now = may_miss(part);
    if !now.is_empty() {
        return miss_words(now, part);
    }
    // A scan that asked and could not tell reads as one that never asked: scan it again.
    past_words(code, false, "")
}

/// The same of a scan or copy that ended: what was so then. `asked`: whether it asked at all.
/// `now`: `may_miss` of the drive now, whose words say the way out.
pub(crate) fn past_words(code: &str, asked: bool, now: &str) -> &'static str {
    match code {
        "" => "",
        UNCLEAN if !now.is_empty() => {
            "The drive was not closed properly, so this check may have missed files. Do not wipe it."
        }
        UNCLEAN => {
            "The drive was not closed properly at this check, so files may have been missed. Do not wipe it. Scan it again."
        }
        _ if !asked => {
            "This check was made before TidyDrive looked at whether a drive was closed properly, so files may have been missed. Do not wipe it. Scan it again."
        }
        _ => {
            "TidyDrive cannot tell whether this drive was closed properly at this check, so files may have been missed. Do not wipe it."
        }
    }
}

/// How often the helper is asked again when it does not answer at the start of a job (after a
/// restart of the server it may come up a moment later than TidyDrive).
const TRIES: u32 = 5;

/// The drive of a scan or copy that starts, or goes on after a restart: where it is open now,
/// and `may_miss` of it. Refused when that very part is not there, or cannot be told for certain:
/// `kept` is the mark (`mark.rs`) of the drive the job was made for.
pub(crate) fn open_now(
    config: &Config,
    key: &str,
    kept: Option<&str>,
) -> Result<(String, &'static str)> {
    let mut tries = 0;
    let part = loop {
        match super::find_part(config, key) {
            Ok((_, part)) => break part,
            Err(e) if tries < TRIES && e.to_string() == super::helper::NOT_RUNNING => tries += 1,
            Err(e) => return Err(e),
        }
        std::thread::sleep(Duration::from_secs(1));
    };
    if !super::mark::is_of(kept, &part) {
        return refuse(super::NOT_SURE);
    }
    match part["path"].as_str() {
        Some(path) if !path.is_empty() => Ok((path.to_string(), may_miss(&part))),
        _ => refuse(super::DRIVE_GONE),
    }
}

/// At start: what a version before this one kept by the number alone goes to the drive it was
/// made for, which the row itself says by the helper's id of the part. A row that does not say it
/// stays as it is, and is shown for no drive. The version before may have run again meanwhile, so
/// this is done at every start.
pub fn rekey(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let mut new: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        Default::default();
    for table in ["drive_scans", "drive_copies"] {
        let rows: Vec<(String, String)> = tx
            .prepare(&format!("SELECT DISTINCT drive,part FROM {table}"))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (old, part) in rows {
            if let Some(number) = number_in(&old) {
                new.entry(number.to_string()).or_default().insert(old);
                continue;
            }
            if !number_alone(&old) || part.is_empty() || part == old {
                continue;
            }
            let key = key_of(&old, &part);
            tx.execute(
                &format!("UPDATE {table} SET drive=?1 WHERE drive=?2 AND part=?3"),
                params![key, old, part],
            )?;
            new.entry(old).or_default().insert(key);
        }
    }
    for (old, keys) in &new {
        for key in keys {
            // Changed folders take words away, never give any: they go to each drive it may be.
            tx.execute(
                "INSERT INTO drive_changed(drive,dir,at)
                 SELECT ?1,dir,at FROM drive_changed WHERE drive=?2
                 ON CONFLICT(drive,dir) DO UPDATE SET at=max(at,excluded.at)",
                params![key, old],
            )?;
        }
        // "Same folder as last time" is only offered: for the one drive that had the number.
        if keys.len() == 1
            && let Some(at) = db::setting(&tx, &format!("drive_target:{old}"))?
        {
            let name = format!("drive_target:{}", keys.first().expect("one key"));
            if db::setting(&tx, &name)?.is_none() {
                db::set_setting(&tx, &name, &at)?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(id: &str) -> Value {
        json!({"id": id, "uuid": "7E57D71E"})
    }

    #[test]
    fn a_key_follows_the_drive_and_not_its_place_or_its_clone() {
        let key = part_key(&part("sdi-SER-1/sdi1"));
        assert_eq!(key, part_key(&part("sdk-SER-1/sdk1")), "another plug-in");
        for other in ["sdi-SER-2/sdi1", "sdi-SER-1/sdi2", "sdi/sdi1", "sdi1"] {
            assert_ne!(key, part_key(&part(other)), "{other}");
        }
        assert!(key.starts_with("7e57d71e_") && !number_alone(&key));
        // The longest number there is still makes a key the places take (64 signs).
        let long = json!({"id": "sdi-S/sdi1", "uuid": "0be7ce11-0000-4000-8000-0be7ce110be7"});
        assert!(part_key(&long).len() <= 64);
        assert_eq!(key_of("7e57d71e", "sdb1"), "7e57d71e_fde44e5888ba");
        // Kept from version to version: a change of this loses every drive's record.
        assert_eq!(key_of("7e57d71e", "sdi-SER1/sdi1"), "7e57d71e_6ba92fc74347");
    }

    #[test]
    fn a_helper_that_does_not_say_is_asked_by_format() {
        for (kind, said, want) in [
            ("ntfs", Value::Null, UNKNOWN),
            ("xfs", Value::Null, UNKNOWN),
            ("something new", Value::Null, UNKNOWN),
            ("exfat", Value::Null, ""),
            ("exfat", json!(true), UNCLEAN),
            ("ntfs", json!(false), ""),
        ] {
            let p = json!({"fstype": kind, "incomplete": said});
            assert_eq!(may_miss(&p), want, "{kind}");
        }
    }
}
