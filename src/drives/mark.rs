//! What tells a drive from its clone beyond its key (drive safety update, review round 1). A
//! drive may give no serial, or the serial of the dock it stands in; its clone, plugged in after
//! it, then has the same key. So each kept thing (a scan, a copy, a job, a History line) also
//! keeps a mark: which plug-in it was made on, the disk's model and sizes, and how full the
//! drive was. A drive that gives no serial is known for one plug-in only, and so is a disc.

use super::*;
use rustix::fs::{AtFlags, StatxFlags};
use std::collections::HashMap;
use std::sync::Mutex;

/// Said when a job, or a plan, was made for another drive or plug-in than the one here now.
pub const NOT_SURE: &str = "TidyDrive cannot be sure that the drive plugged in now is the one this was started for: a copy of a drive can look the same. Nothing more was changed. Start again on the drive you mean.";
/// Said to a page of a drive's Safe Bin when the drive is not on the plug-in the page showed.
pub const OTHER_PLUG: &str = "This drive was plugged in or opened again since the page was loaded, or another drive is in its place. Load the page again. Nothing was changed.";
/// Said where a check was made, but not of the drive as it is now.
const NO_SERIAL: &str = "This drive gives no serial number, so TidyDrive cannot be sure that an earlier check was of this very drive. Scan it again.";
const NO_SERIAL_DISC: &str = "A disc has no serial number, so TidyDrive cannot be sure that an earlier check was of this very disc. Scan it again.";
const NOT_AS_IT_WAS: &str =
    "This drive is not as it was at its last check, or it is a copy of that drive. Scan it again.";

/// The field of a part in the helper's list that holds its mark.
const FIELD: &str = "mark";

/// The mark each drive was last listed with.
static SEEN: Mutex<Option<HashMap<String, Value>>> = Mutex::new(None);

/// Which plug-in of a disk this is, by the kernel's own count of the disks it has met since the
/// server started: a disk plugged in again gets a new number, and Allow changes, a restart of
/// TidyDrive or of its container do not change it. Where it cannot be read, the mount the drive
/// is on, which is a new one after each of those: safe, but the drive is then taken for another
/// more often. None when neither can be said. Asks the kernel only, never the drive. (Not by
/// /proc: the service sees nothing there but programs.)
fn plug(path: &str, id: &str) -> Option<String> {
    let x = rustix::fs::statx(
        rustix::fs::CWD,
        path,
        AtFlags::SYMLINK_NOFOLLOW | AtFlags::STATX_DONT_SYNC,
        StatxFlags::BASIC_STATS
            | StatxFlags::MNT_ID
            | StatxFlags::from_bits_retain(change::MNT_ID_UNIQUE),
    )
    .ok()?;
    const MOUNT_ROOT: u64 = 0x2000;
    let top = x.stx_attributes.bits() & MOUNT_ROOT != 0 || cfg!(feature = "testing");
    if !top {
        return None;
    }
    // Some formats give a device number of their own: then by the name in the helper's id. Of a
    // volume inside a partition ("sdi-SERIAL/sdi1/home") by its disk's: its own is any text.
    let name = match id.split('/').collect::<Vec<_>>()[..] {
        [disk, _, _, ..] => disk.split('-').next().unwrap_or(disk),
        [.., name] => name,
        [] => id,
    };
    let of_disk = |at: String| -> Option<String> {
        let at = std::fs::canonicalize(at).ok()?;
        [Some(at.as_path()), at.parent()]
            .into_iter()
            .flatten()
            .find_map(|d| std::fs::read_to_string(d.join("diskseq")).ok())
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
    };
    if let Some(n) = of_disk(format!(
        "/sys/dev/block/{}:{}",
        x.stx_dev_major, x.stx_dev_minor
    ))
    .or_else(|| {
        let plain = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric());
        plain.then(|| of_disk(format!("/sys/class/block/{name}")))?
    }) {
        return Some(format!("disk {n}"));
    }
    (x.stx_mask & change::MNT_ID_UNIQUE != 0 && !change::no_mount_id_asked())
        .then(|| format!("mount {}", x.stx_mnt_id))
}

/// The kernel's count of a disk as it was when a job began on it, to be looked at again while the job
/// reads: one small file of the kernel's, the drive is not asked. None where there is no such file.
#[derive(Clone)]
pub(crate) struct Plug {
    file: std::path::PathBuf,
    was: String,
}

impl Plug {
    pub(crate) fn of(part: &Value) -> Option<Plug> {
        #[cfg(feature = "testing")]
        if let Some(file) = std::env::var_os("TIDYDRIVE_FAKE_DISKSEQ") {
            return Plug::at(file.into());
        }
        let id = part["id"].as_str()?;
        let disk = id.split('/').next()?.split('-').next()?;
        let plain = !disk.is_empty() && disk.bytes().all(|b| b.is_ascii_alphanumeric());
        // By the disk's name in the helper's id: a new disk of that name has a new count, and
        // without a disk of that name there is no file.
        plain.then(|| Plug::at(format!("/sys/block/{disk}/diskseq").into()))?
    }

    fn at(file: std::path::PathBuf) -> Option<Plug> {
        let was = std::fs::read_to_string(&file).ok()?;
        Some(Plug { file, was })
    }

    pub(crate) fn is_same(&self) -> bool {
        std::fs::read_to_string(&self.file).is_ok_and(|now| now == self.was)
    }
}

/// When the server started, by the clock of the day: the counts above begin again then. The two
/// clocks run alike, so this stays the same but for a clock that is put right.
pub(crate) fn started() -> Option<i64> {
    use rustix::time::{ClockId, DynamicClockId, clock_gettime, clock_gettime_dynamic};
    let up = clock_gettime_dynamic(DynamicClockId::Boottime).ok()?.tv_sec;
    Some(clock_gettime(ClockId::Realtime).tv_sec - up)
}
/// A server cannot stop and be up again in less (seconds).
const SAME_START: i64 = 20;

/// Whether two `started()` are of one run of the server.
pub(crate) fn same_start(a: Option<i64>, b: Option<i64>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if (a - b).abs() < SAME_START)
}

/// Puts each part's mark into the helper's list, as soon as it comes, and its labels as they
/// are shown.
pub(super) fn put_marks(answer: &mut Value) {
    ident::tidy_labels(answer);
    ident::note_sets(answer);
    super::helper::note_drives(answer);
    let all = answer.clone();
    let started = started();
    let drives = answer.get_mut("drives").and_then(Value::as_array_mut);
    for drive in drives.into_iter().flatten() {
        let disk = format!("{}|{}", drive["model"], drive["size"]);
        let parts = drive.get_mut("parts").and_then(Value::as_array_mut);
        for part in parts.into_iter().flatten() {
            let id = part["id"].as_str().unwrap_or("").to_string();
            let path = part["path"].as_str().unwrap_or("");
            let plug = (!path.is_empty())
                .then(|| plug(path, &id))
                .flatten()
                .map(|p| format!("{p}|{id}"));
            let mut mark = json!({
                "plug": plug, "start": started, "serial": ident::has_serial(&id),
                "disk": format!("{disk}|{}", part["size"]), "used": part["used"],
                "partuuid": part["partuuid"].as_str().unwrap_or(""),
            });
            // A volume of a set may be listed under another drive of the set the next time: it
            // is known by all of them.
            if part[ident::SET_OF].is_string() {
                let members = ident::set_members(&all, part);
                mark["serial"] = json!(!members.is_empty());
                mark["disk"] = json!(format!("set|{}", part["size"]));
                mark["members"] = json!(members);
            }
            let key = part_key(part);
            if let Some(o) = part.as_object_mut() {
                o.insert(FIELD.into(), mark.clone());
            }
            SEEN.lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_with(HashMap::new)
                .insert(key, mark);
        }
    }
}

/// The mark of a part of the list, as it is kept with a row.
pub(crate) fn of(part: &Value) -> Option<String> {
    part.get(FIELD)
        .filter(|m| m.is_object())
        .map(Value::to_string)
}

/// The mark the drive `key` was last listed with.
pub(crate) fn seen(key: &str) -> Option<Value> {
    let seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    seen.as_ref()?.get(key).cloned()
}

fn same_plug(kept: &Value, now: &Value) -> bool {
    let same_start = same_start(kept["start"].as_i64(), now["start"].as_i64());
    // The disk too: a dock that hides a change of its disk from the kernel keeps the number.
    kept["plug"].is_string()
        && kept["plug"] == now["plug"]
        && kept["disk"] == now["disk"]
        && !other_members(kept, now)
        && same_start
}

/// Whether two marks of a volume of a set name drives, and not one is in both.
fn other_members(kept: &Value, now: &Value) -> bool {
    match (kept["members"].as_array(), now["members"].as_array()) {
        (Some(then), Some(here)) => {
            !then.is_empty() && !here.is_empty() && !then.iter().any(|m| here.contains(m))
        }
        _ => false,
    }
}

/// Whether a drive is the one a mark was kept of, as far as that can be known: the same plug-in,
/// or a disk with a serial and the same model and sizes. A row of an earlier version (None) has
/// the serial in its key alone.
/// The partition table's own number of the partition tells two disks of one serial apart, where
/// both are known.
fn same_drive(kept: Option<&Value>, now: &Value) -> bool {
    let serial = now["serial"] == true;
    let table = |m: &Value| m["partuuid"].as_str().unwrap_or("").to_ascii_lowercase();
    if let Some(kept) = kept {
        let (then, now) = (table(kept), table(now));
        if !then.is_empty() && !now.is_empty() && then != now {
            return false;
        }
    }
    let members = |m: &Value| -> Option<Vec<String>> {
        let all = m["members"].as_array()?;
        Some(
            all.iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect(),
        )
    };
    // A volume of a set: one drive of it that was there then is there now. A copy of the set has
    // the set's word too, and other serials.
    if let Some(here) = members(now) {
        return kept.is_some_and(|k| {
            let then = members(k).unwrap_or_default();
            same_plug(k, now) || (k["disk"] == now["disk"] && then.iter().any(|m| here.contains(m)))
        });
    }
    match kept.filter(|k| k.is_object()) {
        None => serial,
        Some(kept) => same_plug(kept, now) || (serial && kept["disk"] == now["disk"]),
    }
}

/// Whether the drive that is there now is still on the plug-in the page's mark is of. Asked of
/// the kernel afresh, as the helper's list may be seconds old. A serial is not enough here: a
/// copy of a card in the same reader has the same one.
pub(crate) fn same_here(kept: &str, part: &change::PartNow) -> bool {
    let plug = plug(&part.path, &part.id).map(|p| format!("{p}|{}", part.id));
    read(Some(kept)).is_some_and(|k| {
        same_plug(&k, &part.mark) && plug.is_some_and(|p| k["plug"].as_str() == Some(p.as_str()))
    })
}

fn read(kept: Option<&str>) -> Option<Value> {
    kept.and_then(|k| serde_json::from_str(k).ok())
}

/// Whether `part`, as listed now, is the drive a kept mark is of.
pub(crate) fn is_of(kept: Option<&str>, part: &Value) -> bool {
    same_drive(read(kept).as_ref(), &part[FIELD])
}

/// The same for the drive `key` as it was last listed; of one not listed there is nothing to say.
pub(crate) fn key_is_of(kept: Option<&Value>, key: &str) -> bool {
    seen(key).is_none_or(|now| same_drive(kept, &now))
}

/// Whether what a scan or copy says still fits the drive: the same drive, and as full as it was
/// then unless it was never unplugged since. "" when it does, else why not, in words.
pub(crate) fn misfit(kept: Option<&str>, part: &Value) -> &'static str {
    let now = &part[FIELD];
    let kept = read(kept);
    // Kept before there were marks, of a file system without a number: it could be of any.
    let nameless = kept.is_none() && ident::number_of(part).is_empty();
    if nameless || !same_drive(kept.as_ref(), now) {
        return if now["serial"] == true {
            NOT_AS_IT_WAS
        } else if ident::disc_drive(part["id"].as_str().unwrap_or("")) {
            NO_SERIAL_DISC
        } else {
            NO_SERIAL
        };
    }
    // How full it is. The helper leaves it out of a drive that is slow to answer: then the check
    // is not taken for one of the drive as it is now either, until it answers.
    match kept {
        Some(k) if !same_plug(&k, now) && (k["used"].is_null() || k["used"] != now["used"]) => {
            NOT_AS_IT_WAS
        }
        _ => "",
    }
}

/// The newest finished scan of a part that fits the drive as it is now.
pub(crate) fn fitting_scan(conn: &Connection, part: &Value) -> Result<Option<i64>> {
    let row: Option<(i64, Option<String>)> = conn
        .prepare_cached(
            "SELECT id,mark FROM drive_scans WHERE drive=?1 AND state='done' ORDER BY id DESC LIMIT 1",
        )?
        .query_row([part_key(part)], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(row
        .filter(|(_, mark)| misfit(mark.as_deref(), part).is_empty())
        .map(|(id, _)| id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_word_fits_the_very_drive_only() {
        let m = |plug: &str, serial: bool, disk: &str, used: i64| json!({"plug": plug, "start": started(), "serial": serial, "disk": disk, "used": used});
        let part = |mark: Value| json!({"mark": mark});
        let kept = m("b:1|sdi/sdi1", false, "M|64|63", 5).to_string();
        for (now, fits, drive) in [
            (m("b:1|sdi/sdi1", false, "M|64|63", 6), true, true),
            (m("b:2|sdi/sdi1", false, "M|64|63", 5), false, false),
            (m("b:2|sdi/sdi1", true, "M|64|63", 5), true, true),
            (m("b:2|sdi/sdi1", true, "M|64|63", 6), false, true),
            (m("b:2|sdi/sdi1", true, "M|80|63", 5), false, false),
            (m("b:1|sdi/sdi1", false, "M|80|63", 5), false, false),
        ] {
            let p = part(now);
            assert_eq!(misfit(Some(&kept), &p).is_empty(), fits, "{p}");
            assert_eq!(is_of(Some(&kept), &p), drive, "{p}");
        }
        // One serial for all: the partition table's number tells, where both have one.
        let table = |n: &str| {
            let mut m = m("b:2|sdi/sdi1", true, "M|64|63", 5);
            m["partuuid"] = json!(n);
            m
        };
        for (then, now, same) in [
            ("A-1", "a-1", true),
            ("a-1", "b-1", false),
            ("", "b-1", true),
            ("a-1", "", true),
        ] {
            let kept = table(then).to_string();
            assert_eq!(is_of(Some(&kept), &part(table(now))), same, "{then} {now}");
        }
        // A volume of a set: by the serials of the set's drives, whichever lists it.
        let set = |plug: &str, members: &[&str]| {
            let mut m = m(plug, !members.is_empty(), "set|63", 5);
            m["members"] = json!(members);
            m
        };
        for (then, now, same) in [
            (vec!["a", "b"], vec!["b"], true),
            (vec!["a", "b"], vec!["c", "d"], false),
            (vec![], vec![], false),
        ] {
            let kept = set("b:1|x", &then).to_string();
            assert_eq!(is_of(Some(&kept), &part(set("b:2|y", &now))), same);
            // Never unplugged: only a set of none of the same drives is another (a dock).
            assert_eq!(
                is_of(Some(&kept), &part(set("b:1|x", &now))),
                same || then.is_empty(),
                "never unplugged"
            );
        }
        assert!(!is_of(None, &part(set("b:1|x", &["a"]))));
        // Kept before marks were, of a file system without a number: any disk could be it.
        let mut p = part(m("b:1|sdi/sdi1", true, "M|64|63", 5));
        assert!(misfit(None, &json!({"mark": p["mark"], "uuid": "7e57"})).is_empty());
        p["uuid"] = json!("");
        assert!(!misfit(None, &p).is_empty());
        // The same numbers after another start of the server; a clock put right by a second is not one.
        let mut later = m("b:1|sdi/sdi1", false, "M|64|63", 5);
        later["start"] = json!(1000);
        let kept = later.to_string();
        for (start, same) in [(1001, true), (1300, false)] {
            later["start"] = json!(start);
            assert_eq!(is_of(Some(&kept), &part(later.clone())), same, "{start}");
        }
        // How full it is was not known, then or now: nothing to go by.
        let unknown = |plug: &str| {
            let mut m = m(plug, true, "M|64|63", 5);
            m["used"] = Value::Null;
            m
        };
        let (then, now) = (unknown("b:1|sdi/sdi1").to_string(), unknown("b:2|sdi/sdi1"));
        assert!(!misfit(Some(&then), &part(now)).is_empty());
        // No mount known: only a serial tells.
        let none = json!({"plug": null, "serial": false, "disk": "M", "used": 5});
        assert!(!is_of(Some(&none.to_string()), &part(none.clone())));
        assert!(!is_of(None, &part(none)));
    }
}
