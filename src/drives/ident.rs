//! Which drive is which (drive safety update). A file system's number (its UUID) is not enough:
//! a cloned drive has the same one. A drive's key is that number and a short fingerprint of the
//! disk's own serial and the partition's place on it, so what is kept of one drive (scans,
//! copies, changes, waiting jobs) is never tied to its clone. Where even that does not tell two
//! plugged-in drives apart, both are refused in words. And whether a drive was closed properly,
//! as the host's helper says it.

use super::*;

/// Said when two plugged-in drives have one key: the same number, and the same serial or none.
pub const TWINS: &str = "Two drives that are plugged in now cannot be told apart: what they say of themselves is the same. Eject or unplug one of them, then try again. Nothing was changed.";
/// Said of something kept by the number alone, by a version before this one.
pub const WHICH_DRIVE: &str = "This was made by an earlier version, which knew a drive only by its number. A copy of the drive has the same number, so TidyDrive cannot be sure which drive is meant. Nothing was changed.";
const NOT_CONNECTED: &str = "That drive is not connected any more.";

/// The key a drive's part is known by from one plug-in to the next. The device name in the
/// helper's id ("sdi-SERIAL/sdi1") changes from one plug-in to the next, so it is left out.
pub fn part_key(part: &Value) -> String {
    // A Windows share, as the Copy to Archive Plan reads it: its own name for itself is its key.
    if let Some(id) = part["id"].as_str().filter(|id| id.starts_with("share:")) {
        return id.to_string();
    }
    let number = number_of(part);
    match part[SET_OF].as_str() {
        // A volume of a set: which drive of the set lists it depends on which came first.
        Some(place) => key_with(&number, &format!("\0set\0{place}")),
        None => key_of(&number, part["id"].as_str().unwrap_or("")),
    }
}

/// The field of a volume of a set in the helper's list, put there by `note_sets`: the set's word
/// and the volume's place in the set.
pub(super) const SET_OF: &str = "setOf";

/// Notes on each volume of the list that is in a set which set, and where in it.
pub(super) fn note_sets(answer: &mut Value) {
    let drives = answer.get_mut("drives").and_then(Value::as_array_mut);
    for drive in drives.into_iter().flatten() {
        let Some(all) = drive.get_mut("parts").and_then(Value::as_array_mut) else {
            continue;
        };
        let known: HashMap<String, (Option<String>, String)> = all
            .iter()
            .map(|p| {
                let inside = p["inside"].as_str().map(str::to_string);
                let id = p["id"].as_str().unwrap_or("").to_string();
                (id, (inside, set_word(p).to_string()))
            })
            .collect();
        for part in all {
            let id = part["id"].as_str().unwrap_or("").to_string();
            let mut at = part["inside"].as_str().map(str::to_string);
            let mut found = None;
            // The nearest set around it; no list has more parts in each other than it has parts.
            for _ in 0..known.len() {
                let Some(box_id) = at.take() else { break };
                let Some((next, word)) = known.get(&box_id) else {
                    break;
                };
                if !word.is_empty() {
                    let place = id.strip_prefix(&box_id).unwrap_or(&id);
                    found = Some(format!("{word}{place}"));
                    break;
                }
                at = next.clone();
            }
            if let Some(o) = part.as_object_mut() {
                match found {
                    Some(place) => o.insert(SET_OF.into(), json!(place)),
                    None => o.remove(SET_OF),
                };
            }
        }
    }
}

/// What tells the drives a volume's files are on apart from copies of them: a fingerprint of each
/// disk's own serial, model and size, whichever of them lists the volume. A set may be made of
/// volumes of other sets (LVM on a RAID): then the drives of those. A drive that is of the set
/// but whose files are not the ones shown (an exact copy, an older half) is not one of them: it
/// was never read. A drive without a serial adds none.
pub(super) fn set_members(answer: &Value, volume: &Value) -> Vec<String> {
    let all: HashMap<&str, &Value> = parts(answer)
        .filter_map(|(_, p)| Some((p["id"].as_str()?, p)))
        .collect();
    // The words of the sets around a part, the nearest first.
    let around = |part: &Value| {
        let mut words = Vec::new();
        let mut at = part["inside"].as_str();
        for _ in 0..all.len() {
            let Some(p) = at.and_then(|id| all.get(id)) else {
                break;
            };
            if !set_word(p).is_empty() {
                words.push(set_word(p).to_string());
            }
            at = p["inside"].as_str();
        }
        words
    };
    let used = |p: &Value| p["state"] == "volumes" && unused(p).is_empty();
    let mut words = around(volume);
    let mut n = 0;
    while n < words.len() {
        let word = words[n].clone();
        for (_, p) in parts(answer).filter(|(_, p)| set_word(p) == word && used(p)) {
            for word in around(p) {
                if !words.contains(&word) {
                    words.push(word);
                }
            }
        }
        n += 1;
    }
    let mut members = Vec::new();
    for drive in answer["drives"].as_array().into_iter().flatten() {
        for p in drive["parts"].as_array().into_iter().flatten() {
            let id = p["id"].as_str().unwrap_or("");
            let one = words.iter().any(|w| w == set_word(p));
            if one && used(p) && has_serial(id) && around(p).is_empty() {
                let disk = format!("{}|{}|{}", drive["model"], drive["size"], p["size"]);
                members.push(key_with("", &format!("{}\0{disk}", key_of("", id))));
            }
        }
    }
    members
}

/// Why the files of a drive of a set are not the ones shown, by the helper's word: "older" (it
/// fell out of the set some time ago), "copy" (an exact copy of a drive that is here); "" when
/// they are, or when the helper does not say.
pub(crate) fn unused(part: &Value) -> &str {
    part["unused"].as_str().unwrap_or("").trim()
}

/// Stands for the number of a file system that has none (an old Linux format, some discs).
const NO_NUMBER: &str = "none";

/// A number as a key takes it: a number is the drive's own text, so one that is too long for a
/// key, or holds other signs than a key may, is taken by its fingerprint.
fn in_key(number: &str) -> String {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    if number.is_empty() {
        NO_NUMBER.into()
    } else if number.len() <= 48 && number.bytes().all(plain) {
        number.to_string()
    } else {
        format!("x{}", &blake3::hash(number.as_bytes()).to_hex()[..32])
    }
}

/// Whether a disk of the helper's list is a disc drive ("sr0"), by its name in a part's id.
pub(super) fn disc_drive(id: &str) -> bool {
    let device = id.split(['/', '-']).next().unwrap_or("");
    device
        .strip_prefix("sr")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The file system's number, as it was the whole key before this version.
pub(super) fn number_of(part: &Value) -> String {
    part["uuid"].as_str().unwrap_or("").trim().to_lowercase()
}

fn key_of(number: &str, id: &str) -> String {
    let (disk, name) = id.split_once('/').unwrap_or((id, ""));
    let (device, serial) = disk.split_once('-').unwrap_or((disk, ""));
    let place = name.strip_prefix(device).unwrap_or(name);
    // The serial of a disc drive is not the disc's: a disc is itself in any drive.
    let serial = if disc_drive(id) { "disc" } else { serial };
    // An id of another shape is taken whole: never the number alone.
    let of = if name.is_empty() {
        format!("{id}\0")
    } else {
        format!("{serial}\0{place}")
    };
    key_with(number, &of)
}

fn key_with(number: &str, of: &str) -> String {
    let mark = blake3::hash(of.as_bytes()).to_hex();
    format!("{}_{}", in_key(number), &mark[..12])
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
/// another shape, which no helper gives, is in the key whole. A disc has none.
pub(super) fn has_serial(id: &str) -> bool {
    if disc_drive(id) {
        return false;
    }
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

/// The word of the set a part is one drive of (a pool, a RAID, a Btrfs set), as the helper gives
/// it, the same on every drive of the set; "" for none.
pub(crate) fn set_word(part: &Value) -> &str {
    part["set"].as_str().unwrap_or("").trim()
}

/// Whether other parts of the list have the same number, and so look like copies of this one:
/// (one on the same drive, one on another drive). The drives of one set have one number between
/// them and are no copies of each other.
pub(crate) fn copies(answer: &Value, part: &Value) -> (bool, bool) {
    let number = number_of(part);
    let of_a_set = |p: &Value| matches!(p["state"].as_str(), Some("volumes" | "set-incomplete"));
    if number.is_empty() || of_a_set(part) {
        return (false, false);
    }
    let disk = |p: &Value| disk_of(p["id"].as_str().unwrap_or("")).to_string();
    let (mut beside, mut elsewhere) = (false, false);
    for (_, p) in parts(answer) {
        let mates = !set_word(p).is_empty() && set_word(p) == set_word(part);
        if p["id"] == part["id"] || number_of(p) != number || of_a_set(p) || mates {
            continue;
        }
        if disk(p) == disk(part) {
            beside = true;
        } else {
            elsewhere = true;
        }
    }
    (beside, elsewhere)
}

/// The disk in the helper's id of a part.
fn disk_of(id: &str) -> &str {
    id.split('/').next().unwrap_or(id)
}

/// Every part whose files are on this disk: its own, and those of a set it is one drive of,
/// which the helper lists under another drive of the set. Work on any of them holds the disk.
/// The drives of one set have one `set` word, in any state; where the helper gives none, those
/// that hold volumes go by their number.
pub(crate) fn parts_on<'a>(answer: &'a Value, disk: &str) -> Vec<&'a Value> {
    let set = |p: &Value| -> Option<String> {
        let word = match set_word(p) {
            "" if p["state"] == "volumes" => number_of(p),
            word => word.to_string(),
        };
        (!word.is_empty()).then(|| format!("{}|{word}", p["fstype"]))
    };
    let mut sets: Vec<String> = Vec::new();
    let mut on: Vec<&Value> = Vec::new();
    // A set may be made of volumes of another one: until nothing more is found.
    loop {
        let before = (sets.len(), on.len());
        for (d, p) in parts(answer) {
            let within = |id: &Value| id.is_string() && on.iter().any(|o| o["id"] == *id);
            let mine =
                d == disk || within(&p["inside"]) || set(p).is_some_and(|s| sets.contains(&s));
            if mine && !on.iter().any(|o| o["id"] == p["id"]) {
                on.push(p);
                sets.extend(set(p));
            }
        }
        if (sets.len(), on.len()) == before {
            return on;
        }
    }
}

/// The labels of the helper's list as the pages show them: a label is the drive's own text, so
/// control characters and marks that turn the direction of writing become a space. Of several
/// volumes in one part, one without a label goes by its volume's name, and two with one label
/// (a snapshot has its volume's) have it added.
pub(super) fn tidy_labels(answer: &mut Value) {
    let drives = answer.get_mut("drives").and_then(Value::as_array_mut);
    for drive in drives.into_iter().flatten() {
        let Some(parts) = drive.get_mut("parts").and_then(Value::as_array_mut) else {
            continue;
        };
        let all: Vec<(Option<String>, String)> = parts
            .iter()
            .map(|p| {
                let label = plain_line(p["label"].as_str().unwrap_or(""));
                (p["inside"].as_str().map(str::to_string), label)
            })
            .collect();
        for (part, (inside, label)) in parts.iter_mut().zip(&all) {
            let beside = |same: &dyn Fn(&str) -> bool| {
                let in_it = all.iter().filter(|(i, l)| i == inside && same(l));
                inside.is_some() && in_it.count() > 1
            };
            let id = part["id"].as_str().unwrap_or("");
            let name = plain_line(id.rsplit('/').next().unwrap_or(""));
            let shown = if label.is_empty() && beside(&|_| true) {
                name
            } else if !label.is_empty() && beside(&|l| l == label) {
                format!("{label} ({name})")
            } else {
                label.clone()
            };
            if let Some(o) = part.as_object_mut() {
                o.insert("label".into(), json!(shown));
            }
        }
    }
}

/// Text of a drive on one line, with nothing in it that is not seen.
pub(super) fn plain_line(text: &str) -> String {
    let seen = |c: char| {
        if c.is_control() || turns_writing(c) {
            ' '
        } else {
            c
        }
    };
    // Signs without any width: two labels would look the same.
    let no_width = |c: &char| matches!(c, '\u{00AD}' | '\u{200B}' | '\u{2060}' | '\u{FEFF}');
    let text: String = text.chars().filter(|c| !no_width(c)).map(seen).collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Marks that turn the direction of writing, so a name can read as another one.
pub(super) fn turns_writing(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Whether files on the drive may not show, as it was not closed properly: the helper says so
/// (`UNCLEAN`), that the kernel could not read parts of it since it was plugged in (`DAMAGED`), or
/// that some of what is on it does not show (`HIDDEN`), or a helper before this version does not
/// say it of a format that keeps a journal
/// (`UNKNOWN`). "" when nothing is held back.
pub(crate) fn may_miss(part: &Value) -> &'static str {
    // A folder the kernel cannot read shows as a shorter one on FAT; only its log tells.
    if part["read_errors"].as_i64().is_some_and(|n| n > 0) {
        return DAMAGED;
    }
    // There, and nothing in it: the helper could not read the kernel's log.
    if part.get("read_errors").is_some_and(Value::is_null) {
        return UNKNOWN;
    }
    match part["incomplete"].as_bool() {
        Some(true) => UNCLEAN,
        // Volumes or files of the drive that the helper could not show (`helper::note_drives`).
        _ if part["hiddenFiles"].as_str().is_some_and(|w| !w.is_empty()) => HIDDEN,
        Some(false) => "",
        None if keeps_journal(part) => UNKNOWN,
        None => "",
    }
}

pub(crate) const UNCLEAN: &str = "unclean";
pub(crate) const UNKNOWN: &str = "unknown";
pub(crate) const DAMAGED: &str = "damaged";
pub(crate) const HIDDEN: &str = "hidden";

/// The formats that write a change first in a journal: after a drive was pulled out, what is
/// only there does not show when it is opened read-only.
pub(crate) fn keeps_journal(part: &Value) -> bool {
    let kind = part["fstype"].as_str().unwrap_or("").to_ascii_lowercase();
    ![
        "vfat", "fat", "fat16", "fat32", "msdos", "exfat", "ext2", "iso9660", "udf", "apfs",
    ]
    .contains(&kind.as_str())
}

/// The formats whose change times and inode numbers show that a file changed, however the helper
/// opened the drive. It shows Linux drives through a program (bindfs), so the kernel names them
/// FUSE, as it does NTFS, exFAT and Mac drives; the program hands both on as they are.
pub(crate) fn keeps_facts(part: &Value) -> bool {
    matches!(
        part["fstype"].as_str().unwrap_or(""),
        "ext2"
            | "ext3"
            | "ext4"
            | "ext4dev"
            | "xfs"
            | "btrfs"
            | "f2fs"
            | "jfs"
            | "nilfs2"
            | "squashfs"
            | "erofs"
    )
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
        HIDDEN => {
            "Some files of this drive do not show here, so they are not in this check. Do not wipe it."
        }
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
        DAMAGED => {
            "Parts of this drive could not be read, so some files on it may not show here. Do not wipe it. Copy off it what you can, then unplug it, plug it in again and scan it again. If this comes back, the drive is damaged: have a computer check it for errors."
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
        HIDDEN if now == HIDDEN => {
            "Some files of the drive did not show, so they are not in this check. Do not wipe it."
        }
        HIDDEN => {
            "Some files of the drive did not show at this check, so they are not in it. Do not wipe it. Scan it again."
        }
        UNCLEAN if !now.is_empty() => {
            "The drive was not closed properly, so this check may have missed files. Do not wipe it."
        }
        UNCLEAN => {
            "The drive was not closed properly at this check, so files may have been missed. Do not wipe it. Scan it again."
        }
        DAMAGED => {
            "Parts of the drive could not be read at this check, so files may have been missed. Do not wipe it. Unplug it, plug it in again, then scan it again."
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

/// A drive as a scan or copy finds it when it starts.
pub(crate) struct OpenNow {
    pub path: String,
    /// `may_miss` of it.
    pub miss: &'static str,
    /// What is asked again of it while it is read.
    pub kept: Kept,
    /// `other_parts` of it.
    pub others: i64,
}

/// How many other parts of the same drive hold files, or could: what is said of this part is not
/// said of them.
pub(crate) fn other_parts(part: &Value) -> i64 {
    part["otherParts"].as_i64().unwrap_or(0)
}

/// Said after what was found on one part of a drive: the others were not looked at. `what`:
/// "check" or "copy". "" when there are none.
pub(crate) fn others_words(others: i64, what: &str) -> String {
    match others {
        ..1 => String::new(),
        1 => format!("The other part of this drive is not in this {what}."),
        n => format!("The other {n} parts of this drive are not in this {what}."),
    }
}

/// The drive of a scan or copy that starts, or goes on after a restart: where it is open now,
/// and `may_miss` of it. Refused when that very part is not there, or cannot be told for certain:
/// `kept` is the mark (`mark.rs`) of the drive the job was made for.
pub(crate) fn open_now(config: &Config, key: &str, kept: Option<&str>) -> Result<OpenNow> {
    let part = open_part(config, key)?;
    if !super::mark::is_of(kept, &part) {
        return refuse(super::NOT_SURE);
    }
    match part["path"].as_str() {
        Some(path) if !path.is_empty() => Ok(OpenNow {
            path: path.to_string(),
            miss: may_miss(&part),
            kept: Kept {
                facts: keeps_facts(&part),
                plug: super::mark::Plug::of(&part),
            },
            others: other_parts(&part),
        }),
        _ => refuse(super::DRIVE_GONE),
    }
}

/// What a scan or copy knows of the drive it reads, from its start on.
#[derive(Clone)]
pub(crate) struct Kept {
    /// `keeps_facts` of it.
    pub(crate) facts: bool,
    pub(crate) plug: Option<super::mark::Plug>,
}

/// Said when the drive a scan or copy reads was taken out, or another one is in its place.
pub(crate) const SWAPPED: &str = "The drive was unplugged, changed for another one, or it reset itself, so this stopped. Nothing was changed on it. Plug in the drive you mean and start again.";

impl Kept {
    /// An error once the drive is not the one of the start. What was opened before stays open for the
    /// one who reads it, and gives what the card in the reader holds now: so this is asked after a
    /// read and before what was read is kept.
    pub(crate) fn still_here(&self) -> Result<()> {
        match &self.plug {
            Some(plug) if !plug.is_same() => refuse(SWAPPED),
            _ => Ok(()),
        }
    }
}

/// At the end of a scan or copy: `may_miss` of the drive as it is after all of it was read. The
/// kernel tells of a folder it could not read only then. A drive that is not there any more, or a
/// helper that does not answer, cannot say that nothing went wrong.
pub(crate) fn miss_at_end(config: &Config, key: &str, mark: Option<&str>) -> Result<&'static str> {
    let part = open_part(config, key)?;
    if !super::mark::is_of(mark, &part) {
        return refuse(SWAPPED);
    }
    Ok(may_miss(&part))
}

/// The part in the helper's list, asked a few times while the helper is away.
fn open_part(config: &Config, key: &str) -> Result<Value> {
    let mut tries = 0;
    loop {
        match super::find_part(config, key) {
            Ok((_, part)) => return Ok(part),
            Err(e) if tries < TRIES && e.to_string() == super::helper::NOT_RUNNING => tries += 1,
            Err(e) => return Err(e),
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// At start: what a version before this one kept by the number alone goes to the drive it was
/// made for, which the row itself says by the helper's id of the part. A row that does not say it
/// stays as it is, and is shown for no drive. The version before may have run again meanwhile, so
/// this is done at every start.
pub fn rekey(conn: &Connection) -> Result<()> {
    let tx = crate::db::begin_write(conn)?;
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
            // A file system without a number was kept by the helper's id of the part.
            let no_number = part == old && old.contains('/');
            if !no_number && (!number_alone(&old) || part.is_empty() || part == old) {
                continue;
            }
            let key = key_of(if no_number { "" } else { &old }, &part);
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
        // A volume inside a partition has a key of its own, the same at each plug-in.
        let volume = part_key(&part("sdi-SER-1/sdi1/home"));
        assert_eq!(volume, part_key(&part("sdk-SER-1/sdk1/home")));
        assert_ne!(volume, key);
        assert_ne!(volume, part_key(&part("sdi-SER-1/sdi1/home2")));
    }

    #[test]
    fn a_disc_has_no_serial_and_a_drive_named_alike_keeps_its_own() {
        for (id, disc) in [
            ("sr0-S/sr0", true),
            ("sr0/sr0", true),
            ("sr12", true),
            ("sdr-S/sdr1", false),
            ("srx-S/srx1", false),
        ] {
            assert_eq!(disc_drive(id), disc, "{id}");
            assert_eq!(has_serial(id), !disc, "{id}");
        }
    }

    #[test]
    fn a_volume_without_a_label_goes_by_its_name_only_beside_others() {
        let mut list = json!({"drives": [{"id": "d", "parts": [
            {"id": "d/1", "label": ""}, {"id": "d/1/home", "label": "", "inside": "d/1"},
            {"id": "d/1/root", "label": "Root\u{200f} \n1", "inside": "d/1"},
            {"id": "d/1/one", "label": "Same", "inside": "d/1"}, {"id": "d/1/two", "label": "Same", "inside": "d/1"},
            {"id": "d/2/open", "label": null, "inside": "d/2"}, {"id": "d/3", "label": "Same"}]}, {"id": "e"}]});
        tidy_labels(&mut list);
        let labels: Vec<_> = parts(&list).map(|(_, p)| p["label"].clone()).collect();
        assert_eq!(
            labels,
            ["", "home", "Root 1", "Same (one)", "Same (two)", "", "Same"]
        );
    }

    #[test]
    fn a_set_of_sets_is_on_every_drive_of_it() {
        let p = |id: &str, state: &str, uuid: &str, inside: Value| json!({"id": id, "state": state, "uuid": uuid, "fstype": "x", "inside": inside});
        let list = json!({"drives": [
            {"id": "a", "parts": [p("a/1", "volumes", "R", Value::Null), p("a/1/m", "volumes", "V", json!("a/1"))]},
            {"id": "b", "parts": [p("b/1", "volumes", "R", Value::Null)]},
            {"id": "c", "parts": [p("c/1", "volumes", "V", Value::Null), p("c/1/f", "mounted-ro", "F", json!("c/1"))]},
            {"id": "z", "parts": [p("z/1", "mounted-ro", "F", Value::Null), p("z/2", "volumes", "", Value::Null)]}]});
        for d in ["a", "b", "c"] {
            assert!(parts_on(&list, d).iter().any(|p| p["id"] == "c/1/f"), "{d}");
        }
        let z: Vec<_> = parts_on(&list, "z")
            .iter()
            .map(|p| p["id"].clone())
            .collect();
        assert_eq!(z, ["z/1", "z/2"]);
    }

    #[test]
    fn a_volume_of_a_set_has_one_key_under_any_drive_of_it() {
        let list = |disk: &str, dev: &str| {
            let of = format!("{disk}/{dev}");
            let p = |id: String, set: Value, inside: Value| json!({"id": id, "uuid": "R", "fstype": "x", "set": set, "inside": inside});
            let mut list = json!({"drives": [{"id": disk, "parts": [
                p(of.clone(), json!("w1"), Value::Null),
                p(format!("{of}/crypt"), Value::Null, json!(of)),
                p(format!("{of}/crypt/home"), Value::Null, json!(format!("{of}/crypt"))),
                p(format!("{of}/crypt/root"), json!("w2"), json!(format!("{of}/crypt")))]}]});
            note_sets(&mut list);
            parts(&list).map(|(_, p)| part_key(p)).collect::<Vec<_>>()
        };
        let (a, b) = (list("sdi-S1", "sdi1"), list("sdk-S2", "sdk3"));
        assert_eq!(a[1..], b[1..]);
        assert_ne!(a[0], b[0], "the drives themselves are two");
        let all: std::collections::BTreeSet<_> = a.iter().collect();
        assert_eq!(all.len(), 4);
        // Not in a set: as before, whatever a list says.
        let mut plain =
            json!({"drives": [{"id": "d", "parts": [{"id": "d/1", "uuid": "R", "setOf": "x/y"}]}]});
        note_sets(&mut plain);
        assert_eq!(
            part_key(&plain["drives"][0]["parts"][0]),
            key_of("r", "d/1")
        );
    }

    #[test]
    fn labels_show_no_sign_that_is_not_seen() {
        assert_eq!(
            plain_line("Ca\u{200b}m\u{ad} \u{feff}one\u{2060}"),
            "Cam one"
        );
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

    #[test]
    fn a_drive_the_kernel_could_not_read_may_miss_files() {
        // A helper before this version says nothing of it: as before.
        let old = json!({"fstype": "vfat", "incomplete": false});
        assert_eq!(may_miss(&old), "");
        for (errors, want) in [
            (json!(1), DAMAGED),
            (json!(0), ""),
            (Value::Null, UNKNOWN), // the kernel's log cannot be read
        ] {
            let p = json!({"fstype": "vfat", "incomplete": false, "read_errors": errors});
            assert_eq!(may_miss(&p), want, "{errors}");
        }
        for words in [
            miss_words(DAMAGED, &Value::Null),
            past_words(DAMAGED, true, ""),
        ] {
            assert!(words.contains("could not be read") && words.contains("Do not wipe it"));
        }
    }
}
