//! The manifest beside each batch in the Safe Bin: one line per event, written and on the disk
//! before the step it announces. It is the truth about the Safe Bin. The index only keeps a
//! copy of it for the pages, so a Put back works with the manifest alone.

use crate::paths::{at_or_below, rename_path};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const NAME: &[u8] = b"manifest.jsonl";
pub const ITEMS: &[u8] = b"items";
/// Beside the batches: folders that were renamed after a batch was made (a merge renames the
/// folder that stays). A kept copy recorded under the old name is found under the new one.
/// Older versions skip this file, as its name is not a batch name.
pub const RENAMES: &[u8] = b"renames.jsonl";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rename {
    pub at: i64,
    /// Paths below the root, as hex of the raw bytes.
    pub from: String,
    pub to: String,
    /// Where its line begins in the renames file (not written: read from the file). A batch
    /// follows exactly the renames written after it was made (safety review 3a R2-3).
    #[serde(skip)]
    pub pos: u64,
}

/// The renames in a renames file, each with where its line begins; a line that cannot be read
/// is left out.
pub fn read_renames(text: &[u8]) -> Vec<Rename> {
    let mut out = Vec::new();
    let mut pos = 0u64;
    for raw in text.split(|b| *b == b'\n') {
        if let Ok(mut r) = serde_json::from_slice::<Rename>(raw) {
            r.pos = pos;
            out.push(r);
        }
        pos += raw.len() as u64 + 1;
    }
    out
}

pub const VERSION: u32 = 1;

/// Days in the Safe Bin; `NEVER` stays until "Delete now".
pub const NEVER: i64 = -1;
pub const CHOICES: [i64; 5] = [30, 90, 180, 365, NEVER];

pub fn retention_word(days: i64) -> String {
    if days == NEVER {
        "until you delete it".into()
    } else {
        format!("for {days} days")
    }
}

/// Mode and owner of one folder above the item, from the top down, to make it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parent {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub n: u32,
    /// "file" or "folder".
    pub kind: String,
    /// The path below the root, as hex of the raw bytes, so any name survives.
    pub path: String,
    pub parents: Vec<Parent>,
    pub size: i64,
    /// The original date.
    pub mtime_ns: i64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub dev: i64,
    pub ino: i64,
    /// BLAKE3 of a file, or the content digest of a folder, at the moment of the move.
    pub hash: String,
    pub files: i64,
    pub bytes: i64,
    pub group: i64,
    /// The copy that stays, as hex of its path; none for an only copy.
    pub keeper: Option<String>,
    /// The inode of the kept file, to find it again after a rename.
    #[serde(default)]
    pub keeper_ino: Option<i64>,
    pub only_copy: bool,
    pub retention_days: i64,
    /// For a folder a merge left: the same place in the folder that stays, as hex of its path,
    /// where every empty file below the folder had its empty twin. Checked again before the
    /// folder is removed for good. Older programs ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub twins_at: Option<String>,
}

impl Item {
    pub fn path_bytes(&self) -> Vec<u8> {
        hex::decode(&self.path).unwrap_or_default()
    }
    pub fn keeper_bytes(&self) -> Option<Vec<u8>> {
        self.keeper.as_ref().and_then(|k| hex::decode(k).ok())
    }
    pub fn is_folder(&self) -> bool {
        self.kind == "folder"
    }
}

/// What a removal begun before took of an item that is put back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// A part of it is gone.
    Gone,
    /// A part of it may be gone: nobody can say.
    Maybe,
}

/// In the line of a put back or a removal for good: what its History line says besides. The
/// program that writes it names each such item in History too, right after; so a start that does
/// not find the item there writes the line then (`untold`). Older programs neither write it nor
/// read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Told {
    /// Put back, but it may not be saved on the disk.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsaved: bool,
    /// The bytes a removal freed.
    #[serde(default)]
    pub bytes: i64,
    /// It was the last copy.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub last: bool,
    /// Put back, but not whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<Part>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Line {
    Batch {
        batch: String,
        version: u32,
        created: i64,
        by: String,
        plan: String,
        root_dev: i64,
        /// How long the renames file was when the batch was made: the renames after it are
        /// the ones it follows, in exact order (older batches: by time, whole seconds).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        renames_at: Option<u64>,
        /// A drive's batch (T8, 04 C): the drive's format and its place word. An Archive batch
        /// has neither; older programs ignore both.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fs_kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place: Option<String>,
    },
    Item(Item),
    Moving {
        n: u32,
        at: i64,
    },
    Moved {
        n: u32,
        at: i64,
        ino: i64,
        purge_after: Option<i64>,
        /// A file's change time in the Safe Bin just after its move, when all five facts were
        /// the same from before its fingerprint was read until the move (ruling CX 7). The run
        /// itself takes it to the index (`reindex::went`); read back from here it proves nothing,
        /// as others can write in the tree. Older programs ignore it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ctime: Option<i64>,
    },
    NotMoved {
        n: u32,
        at: i64,
        why: String,
    },
    PuttingBack {
        n: u32,
        at: i64,
        to: String,
    },
    PutBack {
        n: u32,
        at: i64,
        to: String,
        by: String,
        changed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        told: Option<Told>,
    },
    Announced {
        n: u32,
        at: i64,
    },
    Purging {
        n: u32,
        at: i64,
    },
    Purged {
        n: u32,
        at: i64,
        by: String,
        /// Nothing was removed: it was not found, and was taken off the list. An older program
        /// does not read this.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        not_found: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        told: Option<Told>,
    },
    Held {
        n: u32,
        at: i64,
        why: String,
    },
    /// The clean-up that made the batch came to its end (it may have stopped early, but it
    /// was not cut off). A batch without it was cut off: the next start says what had moved.
    Closed {
        at: i64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Planned,
    Moving,
    Moved,
    NotMoved,
    PuttingBack,
    PutBack,
    Purging,
    Purged,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::Planned => "planned",
            State::Moving => "moving",
            State::Moved => "in_bin",
            State::NotMoved => "not_moved",
            State::PuttingBack => "putting_back",
            State::PutBack => "put_back",
            State::Purging => "purging",
            State::Purged => "purged",
        }
    }
}

/// Where one item stands after every line so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemState {
    pub item: Item,
    pub state: State,
    pub moved_at: Option<i64>,
    pub bin_ino: Option<i64>,
    pub bin_ctime: Option<i64>,
    pub purge_after: Option<i64>,
    pub announced_at: Option<i64>,
    pub put_back_at: Option<i64>,
    /// Where its last put back was begun to, following the folders renamed since. A rename from
    /// before that can lead it astray, so `put_back_to` itself is looked at too.
    pub putting_to: Option<Vec<u8>>,
    pub put_back_to: Option<String>,
    pub purged_at: Option<i64>,
    pub held: Option<String>,
    pub changed_in_bin: bool,
    pub not_moved_why: Option<String>,
    pub moving_at: Option<i64>,
    /// When it was held last: the day of the last try, for one that waits (`tries_again`).
    pub held_at: Option<i64>,
    /// Its removal for good was begun once. A folder that is not as it was since then may have
    /// lost a part.
    pub removal_begun: bool,
    /// When it was begun last.
    pub purging_at: Option<i64>,
    /// Taken off the list as it was not found.
    pub not_found: bool,
    /// Who put it back or removed it for good, and what its History line says besides.
    pub told: Option<(String, Told)>,
    /// Where programs before `Followed` took its own place to, when that is another one: the
    /// index can still say that place (`mirror::disagreements`).
    pub path_before: Option<Vec<u8>>,
    /// Where its kept copy is when that follows only the folder it was in, as the item's own
    /// place does, and that is another place than `item.keeper` says (`kept_places`).
    pub keeper_own: Option<Vec<u8>>,
    /// The same for `item.twins_at`.
    pub twins_own: Option<Vec<u8>>,
}

/// Why a whole item waits in the Safe Bin that was due or asked to go: some of it cannot be
/// removed. The purge tries again once a day. An older program holds it for the owner to look at.
pub const CANNOT_GO: &str = "it cannot be removed now: ";
/// The same, when its removal was cut half way.
pub const REST_STAYS: &str = "a part of it is gone, and the rest cannot be removed now: ";

impl ItemState {
    /// Whether it is held only because it could not be removed.
    pub fn tries_again(&self) -> bool {
        let why = self.held.as_deref().unwrap_or_default();
        why.starts_with(CANNOT_GO) || why.starts_with(REST_STAYS)
    }

    /// What the manifest alone says of a part that went at a removal begun before.
    pub fn lost_part(&self) -> Option<Part> {
        if (self.held.as_deref()).is_some_and(|h| h.starts_with(REST_STAYS)) {
            Some(Part::Gone)
        } else {
            (self.removal_begun && self.item.is_folder()).then_some(Part::Maybe)
        }
    }

    /// The places its kept copy can be at. A merged folder that took another folder's name can
    /// hold the copy, or the other folder that is back under it: the renames alone cannot say,
    /// so each is a place to look at and to read, and no more than that.
    pub fn kept_places(&self) -> Vec<Vec<u8>> {
        let own = self.keeper_own.clone();
        self.item.keeper_bytes().into_iter().chain(own).collect()
    }

    /// The same for the place of the empty twins of a folder a merge left.
    pub fn twin_places(&self) -> Vec<Vec<u8>> {
        let at = self.item.twins_at.as_ref();
        let at = at.and_then(|t| hex::decode(t).ok());
        at.into_iter().chain(self.twins_own.clone()).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    pub id: String,
    pub created: i64,
    pub by: String,
    pub plan: String,
    pub root_dev: i64,
    pub items: BTreeMap<u32, ItemState>,
    /// Lines that could not be read: a torn last line after a power cut, or damage.
    pub bad_lines: usize,
    pub closed: bool,
    /// The length of the renames file when the batch was made (`Line::Batch`).
    pub renames_at: Option<u64>,
}

/// Which renames were read already, so that one written down twice (before a stop, and again at
/// the start after it) counts once. What a place holds is known by where it went and came from.
#[derive(Default)]
struct Followed {
    /// Where the thing that was at a place went, and where the thing now at a place came from.
    went: BTreeMap<Vec<u8>, Vec<u8>>,
    came: BTreeMap<Vec<u8>, Vec<u8>>,
}

impl Followed {
    /// False for the same rename again, with nothing written in between that could make it true
    /// a second time: the thing is still at `to`, and nothing came to `from`.
    fn new_one(&mut self, from: &[u8], to: &[u8]) -> bool {
        if self.went.get(from).is_some_and(|t| t == to)
            && self.came.get(to).is_some_and(|f| f == from)
        {
            return false;
        }
        let drop_below = |map: &mut BTreeMap<Vec<u8>, Vec<u8>>, at: &[u8]| {
            map.remove(at);
            let first = [at, b"/"].concat();
            let gone: Vec<Vec<u8>> = (map.range(first.clone()..))
                .map(|(k, _)| k.clone())
                .take_while(|k| k.starts_with(&first))
                .collect();
            for k in gone {
                map.remove(&k);
            }
        };
        drop_below(&mut self.came, from);
        drop_below(&mut self.went, to);
        self.went.insert(from.to_vec(), to.to_vec());
        self.came.insert(to.to_vec(), from.to_vec());
        true
    }
}

/// Where an item's own place `at` is after `from` became `to`. `there`: the place at or above it
/// where another folder is now, if any; `set` keeps the new one. `stands`: the thing is at its
/// place, so it can be what was renamed itself (a kept copy; an item is in the Safe Bin).
fn own_place(
    at: &[u8],
    there: Option<Vec<u8>>,
    from: &[u8],
    to: &[u8],
    stands: bool,
    set: impl FnOnce(Option<Vec<u8>>),
) -> Vec<u8> {
    // The other folder, or something in it, was renamed: that is not where the item was.
    if let Some(t) = &there
        && at_or_below(from, t)
    {
        if from == t.as_slice() {
            set(None);
        }
        return at.to_vec();
    }
    if (stands || at != from)
        && let Some(now) = rename_path(at, from, to)
    {
        // A folder above both: the item goes with it, and so does what is at its name.
        if let Some(t) = there.and_then(|t| rename_path(&t, from, to)) {
            set(Some(t));
        }
        return now;
    }
    if at_or_below(at, to) && !there.is_some_and(|t| at_or_below(to, &t)) {
        set(Some(to.to_vec()));
    }
    at.to_vec()
}

/// A kept copy's place (`kept`, hex) after one rename: by name, as before, and by the rule of an
/// item's own place, which stays in `own` while it is another one. `there` as in `follow_renames`.
fn follow_kept(
    n: u32,
    kept: &mut Option<String>,
    own: &mut Option<Vec<u8>>,
    there: &mut BTreeMap<u32, Vec<u8>>,
    (from, to, new_one): (&[u8], &[u8], bool),
) {
    let Some(by_name) = kept.as_ref().and_then(|k| hex::decode(k).ok()) else {
        return;
    };
    let mut at = own.take().unwrap_or_else(|| by_name.clone());
    if new_one {
        let was = there.get(&n).cloned();
        at = own_place(&at, was, from, to, true, |t| {
            match t {
                Some(t) => there.insert(n, t),
                None => there.remove(&n),
            };
        });
    }
    let by_name = match rename_path(&by_name, from, to) {
        Some(now) => {
            *kept = Some(hex::encode(&now));
            now
        }
        None => by_name,
    };
    *own = (at != by_name).then_some(at);
}

impl Batch {
    /// Kept copies, and each item's own place, follow the folders renamed after this batch was
    /// made, in order. An item's place follows only the folder it was in: once a rename put
    /// another folder at that name (a merged folder that took the other folder's name), the item
    /// does not follow that one, which never held it, until it has left the name. A kept copy can
    /// have been put into that folder (a merge does), so both its places are known (`kept_places`).
    pub fn follow_renames(&mut self, renames: &[Rename]) {
        let mut followed = Followed::default();
        // Item number -> the place at or above its own where another folder is now.
        let mut other_there: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
        // The same for its kept copy and for the place of its empty twins.
        let mut other_kept: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
        let mut other_twins: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
        for r in renames {
            let before = match self.renames_at {
                Some(at) => r.pos < at,
                None => r.at < self.created,
            };
            let (Ok(from), Ok(to)) = (hex::decode(&r.from), hex::decode(&r.to)) else {
                continue;
            };
            // Also of a line from before the batch: a stop can repeat that one after it.
            let new_one = followed.new_one(&from, &to);
            if before {
                continue;
            }
            for (n, s) in self.items.iter_mut() {
                // The item's own place follows a folder renamed or moved above it, so Put back
                // lands at the new place and never makes the old folder again (06 #12).
                let at = s.item.path_bytes();
                if s.path_before.is_some() || at_or_below(&at, &from) || at_or_below(&at, &to) {
                    let old = s.path_before.take().unwrap_or_else(|| at.clone());
                    let old =
                        (rename_path(&old, &from, &to).filter(|_| old != from)).unwrap_or(old);
                    let there = other_there.get(n).cloned();
                    let now = if new_one {
                        own_place(&at, there, &from, &to, false, |t| {
                            match t {
                                Some(t) => other_there.insert(*n, t),
                                None => other_there.remove(n),
                            };
                        })
                    } else {
                        at.clone()
                    };
                    s.path_before = (old != now).then_some(old);
                    if now != at {
                        s.item.path = hex::encode(now);
                    }
                }
                let step = (from.as_slice(), to.as_slice(), new_one);
                let (kept, own) = (&mut s.item.keeper, &mut s.keeper_own);
                follow_kept(*n, kept, own, &mut other_kept, step);
                let (twins, own) = (&mut s.item.twins_at, &mut s.twins_own);
                follow_kept(*n, twins, own, &mut other_twins, step);
                if let Some(t) = &s.putting_to
                    && let Some(n) = rename_path(t, &from, &to)
                {
                    s.putting_to = Some(n);
                }
            }
        }
    }

    /// Replays the manifest. A line that cannot be read is counted, not trusted.
    pub fn read(text: &[u8]) -> Option<Batch> {
        let mut batch: Option<Batch> = None;
        let mut bad = 0;
        for raw in text.split(|b| *b == b'\n') {
            if raw.iter().all(|b| b.is_ascii_whitespace()) {
                continue;
            }
            let Ok(line) = serde_json::from_slice::<Line>(raw) else {
                bad += 1;
                continue;
            };
            match (&mut batch, line) {
                (
                    None,
                    Line::Batch {
                        batch: id,
                        created,
                        by,
                        plan,
                        root_dev,
                        renames_at,
                        ..
                    },
                ) => {
                    batch = Some(Batch {
                        id,
                        created,
                        by,
                        plan,
                        root_dev,
                        items: BTreeMap::new(),
                        bad_lines: 0,
                        closed: false,
                        renames_at,
                    })
                }
                (Some(b), line) => b.apply(&line),
                (None, _) => bad += 1,
            }
        }
        batch.map(|mut b| {
            b.bad_lines = bad;
            b
        })
    }

    pub fn apply(&mut self, line: &Line) {
        match line {
            Line::Batch { .. } => {}
            Line::Item(item) => {
                self.items.insert(
                    item.n,
                    ItemState {
                        item: item.clone(),
                        state: State::Planned,
                        moved_at: None,
                        bin_ino: None,
                        bin_ctime: None,
                        purge_after: None,
                        announced_at: None,
                        put_back_at: None,
                        putting_to: None,
                        put_back_to: None,
                        purged_at: None,
                        held: None,
                        changed_in_bin: false,
                        not_moved_why: None,
                        moving_at: None,
                        held_at: None,
                        removal_begun: false,
                        purging_at: None,
                        not_found: false,
                        told: None,
                        path_before: None,
                        keeper_own: None,
                        twins_own: None,
                    },
                );
            }
            Line::Moving { n, at } => self.with(*n, |s| {
                s.state = State::Moving;
                s.moving_at = Some(*at);
            }),
            Line::Moved {
                n,
                at,
                ino,
                purge_after,
                ctime,
            } => self.with(*n, |s| {
                s.state = State::Moved;
                s.not_found = false;
                s.moved_at = Some(*at);
                s.bin_ino = Some(*ino);
                s.bin_ctime = *ctime;
                s.purge_after = *purge_after;
            }),
            Line::NotMoved { n, why, .. } => self.with(*n, |s| {
                s.state = State::NotMoved;
                s.not_moved_why = Some(why.clone());
            }),
            Line::PuttingBack { n, to, .. } => self.with(*n, |s| {
                s.putting_to = hex::decode(to).ok();
                s.state = State::PuttingBack;
                s.put_back_to = Some(to.clone());
            }),
            Line::PutBack {
                n,
                at,
                to,
                by,
                changed,
                told,
            } => self.with(*n, |s| {
                s.told = told.map(|t| (by.clone(), t));
                s.state = State::PutBack;
                s.not_found = false;
                s.put_back_at = Some(*at);
                s.put_back_to = Some(to.clone());
                s.changed_in_bin |= *changed;
                s.held = None;
            }),
            Line::Announced { n, at } => self.with(*n, |s| s.announced_at = Some(*at)),
            Line::Purging { n, at } => self.with(*n, |s| {
                s.state = State::Purging;
                s.removal_begun = true;
                s.purging_at = Some(*at);
            }),
            Line::Purged {
                n,
                at,
                by,
                not_found,
                told,
            } => self.with(*n, |s| {
                s.told = told.map(|t| (by.clone(), t));
                s.state = State::Purged;
                s.not_found = *not_found;
                s.purged_at = Some(*at);
            }),
            Line::Closed { .. } => self.closed = true,
            Line::Held { n, why, at } => self.with(*n, |s| {
                s.held_at = Some(*at);
                if why == "released" {
                    s.held = None;
                } else {
                    s.held = Some(why.clone());
                    if why.contains("changed while in the Safe Bin") {
                        s.changed_in_bin = true;
                    }
                }
            }),
        }
    }

    fn with(&mut self, n: u32, f: impl FnOnce(&mut ItemState)) {
        if let Some(s) = self.items.get_mut(&n) {
            f(s);
        }
    }
}

pub fn encode(line: &Line) -> Vec<u8> {
    serde_json::to_vec(line).expect("a manifest line always turns into JSON")
}

/// The name a batch folder gets: when it was made, and a few random letters.
pub fn batch_name(now: i64) -> String {
    let when = chrono::DateTime::from_timestamp(now, 0)
        .unwrap_or_default()
        .format("%Y%m%d-%H%M%S");
    let tail: u32 = rand::random();
    format!("{when}-{:06x}", tail & 0xff_ffff)
}

pub fn valid_batch_name(name: &[u8]) -> bool {
    name.len() == 22
        && name.iter().enumerate().all(|(i, b)| match i {
            8 | 15 => *b == b'-',
            0..=14 => b.is_ascii_digit(),
            _ => b.is_ascii_hexdigit(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(n: u32) -> Item {
        Item {
            n,
            kind: "file".into(),
            path: hex::encode(b"a/b"),
            parents: vec![],
            size: 1,
            mtime_ns: 2,
            mode: 0o644,
            uid: 0,
            gid: 0,
            dev: 1,
            ino: 9,
            hash: "00".into(),
            files: 1,
            bytes: 1,
            group: 1,
            keeper: None,
            keeper_ino: None,
            only_copy: false,
            retention_days: 30,
            twins_at: None,
        }
    }

    #[test]
    fn replay_and_torn_line() {
        let mut text = Vec::new();
        for line in [
            Line::Batch {
                batch: "x".into(),
                version: VERSION,
                created: 1,
                by: "owner".into(),
                plan: "p".into(),
                root_dev: 1,
                renames_at: None,
                fs_kind: None,
                place: None,
            },
            Line::Item(item(0)),
            Line::Moving { n: 0, at: 5 },
            Line::Moved {
                n: 0,
                at: 6,
                ino: 9,
                purge_after: Some(100),
                ctime: None,
            },
        ] {
            text.extend(encode(&line));
            text.push(b'\n');
        }
        text.extend(b"{\"t\":\"put_ba");
        let batch = Batch::read(&text).unwrap();
        assert_eq!(batch.bad_lines, 1);
        assert_eq!(batch.items[&0].state, State::Moved);
        assert_eq!(batch.items[&0].purge_after, Some(100));
    }

    /// Where an item at `path` is after these renames, by today's rule and by the one before it.
    fn after(path: &str, renames: &[(&str, &str)]) -> (String, String) {
        let mut b = Batch::read(&encode(&Line::Batch {
            batch: "x".into(),
            version: VERSION,
            created: 1,
            by: "owner".into(),
            plan: "p".into(),
            root_dev: 1,
            renames_at: Some(0),
            fs_kind: None,
            place: None,
        }))
        .unwrap();
        b.apply(&Line::Item(Item {
            path: hex::encode(path),
            ..item(0)
        }));
        let list: Vec<Rename> = (renames.iter().enumerate())
            .map(|(k, (f, t))| Rename {
                at: 5,
                from: hex::encode(f),
                to: hex::encode(t),
                pos: k as u64,
            })
            .collect();
        b.follow_renames(&list);
        let s = &b.items[&0];
        let now = s.item.path_bytes();
        let before = s.path_before.clone().unwrap_or_else(|| now.clone());
        let word = |p: Vec<u8>| String::from_utf8(p).unwrap();
        (word(now), word(before))
    }

    /// MERGE-2: an item follows the folder it was in, never another one that took its name.
    #[test]
    fn an_items_place_follows_only_the_folder_it_was_in() {
        let one = |path, renames: &[(&str, &str)], want| {
            assert_eq!(after(path, renames).0, want, "{path} {renames:?}");
        };
        one("Other/f", &[("Other", "Old")], "Old/f");
        one("Other/f", &[("Other", "Old"), ("Old", "Other")], "Other/f");
        // Keep takes the name Other, and leaves it again: an Undo merge, or a rename by hand.
        one("Other/f", &[("Keep", "Other")], "Other/f");
        one(
            "Other/f",
            &[("Keep", "Other"), ("Other", "Keep")],
            "Other/f",
        );
        one(
            "Other/f",
            &[("Keep", "Other"), ("Other/f", "Other/g")],
            "Other/f",
        );
        one("Other", &[("Keep", "Other"), ("Other", "Keep")], "Other");
        // Written twice by a stop: once more is not one more time.
        let undo = ("Other", "Keep");
        one("Other/f", &[("Keep", "Other"), undo, undo], "Other/f");
        one(
            "Other/f",
            &[("Keep", "Other"), ("Keep", "Other"), undo],
            "Other/f",
        );
        let there = ("Other", "Old");
        one("Other/f", &[there, there, ("Old", "New")], "New/f");
        // Away and back and away again is no repeat.
        one("Other/f", &[there, ("Old", "Other"), there], "Old/f");
        // Something else was at the name and left it: the folder above still takes the item along.
        let above = ("Kids", "Work");
        one(
            "Kids/Other/f",
            &[("Keep", "Kids/Other"), above],
            "Work/Other/f",
        );
        let left = ("Work/Other", "Keep");
        one(
            "Kids/Other/f",
            &[("Keep", "Kids/Other"), above, left],
            "Work/Other/f",
        );
        let inside = ("Trip", "Other/f");
        one(
            "Other/f/g",
            &[("Keep", "Other"), inside, ("Other", "Keep")],
            "Other/f/g",
        );
        // The place of the rule before is known as long as it is another one.
        let (now, before) = after("Other/f", &[("Keep", "Other"), undo]);
        assert_eq!((now.as_str(), before.as_str()), ("Other/f", "Keep/f"));
    }

    /// N-1 of the review of P6: a rename from before the batch that a stop wrote once more after
    /// it is no new one, so the item is in the renamed folder and goes with it.
    #[test]
    fn a_repeat_of_a_rename_from_before_the_batch_is_no_new_one() {
        let (took, left) = (("Keep", "Other"), ("Other", "Keep"));
        for (renames_at, at, want) in [
            (Some(1), [5, 5, 5], "Keep/f"),
            (None, [0, 5, 5], "Keep/f"),
            // All of them after it: the item was in the folder before.
            (Some(0), [5, 5, 5], "Other/f"),
        ] {
            let mut b = Batch::read(&encode(&Line::Batch {
                batch: "x".into(),
                version: VERSION,
                created: 1,
                by: "owner".into(),
                plan: "p".into(),
                root_dev: 1,
                renames_at,
                fs_kind: None,
                place: None,
            }))
            .unwrap();
            b.apply(&Line::Item(Item {
                path: hex::encode("Other/f"),
                ..item(0)
            }));
            let list: Vec<Rename> = ([took, took, left].iter().zip(at).enumerate())
                .map(|(k, ((f, t), at))| Rename {
                    at,
                    from: hex::encode(f),
                    to: hex::encode(t),
                    pos: k as u64,
                })
                .collect();
            b.follow_renames(&list);
            assert_eq!(b.items[&0].item.path_bytes(), want.as_bytes());
        }
    }

    /// S-2 of the review of P6: a kept copy is looked for where the renames take its name, as
    /// ever, and where the folder it was in is, when that is another place.
    #[test]
    fn a_kept_copy_is_looked_for_in_the_folder_it_was_in_too() {
        let one = |kept: &str, renames: &[(&str, &str)], want: &[&str]| {
            for twins in [false, true] {
                let mut b = Batch::read(&encode(&Line::Batch {
                    batch: "x".into(),
                    version: VERSION,
                    created: 1,
                    by: "owner".into(),
                    plan: "p".into(),
                    root_dev: 1,
                    renames_at: Some(0),
                    fs_kind: None,
                    place: None,
                }))
                .unwrap();
                let (keeper, twins_at) = match twins {
                    false => (Some(hex::encode(kept)), None),
                    true => (None, Some(hex::encode(kept))),
                };
                b.apply(&Line::Item(Item {
                    keeper,
                    twins_at,
                    ..item(0)
                }));
                let list: Vec<Rename> = (renames.iter().enumerate())
                    .map(|(k, (f, t))| Rename {
                        at: 5,
                        from: hex::encode(f),
                        to: hex::encode(t),
                        pos: k as u64,
                    })
                    .collect();
                b.follow_renames(&list);
                let s = &b.items[&0];
                let (got, none) = match twins {
                    false => (s.kept_places(), s.twin_places()),
                    true => (s.twin_places(), s.kept_places()),
                };
                let got: Vec<&str> = (got.iter())
                    .map(|p| std::str::from_utf8(p).unwrap())
                    .collect();
                assert_eq!(got, want, "{kept} {renames:?}");
                assert!(none.is_empty());
            }
        };
        one("Other/f", &[], &["Other/f"]);
        // Plain renames: one place, also for a copy that was renamed itself.
        one("Other/f", &[("Other", "Old")], &["Old/f"]);
        one("Other/f", &[("Other/f", "Other/g")], &["Other/g"]);
        one(
            "Other",
            &[("Other", "Old"), ("Old", "Other/Old")],
            &["Other/Old"],
        );
        // Keep took the name Other: in either of the two. Then it left the name again (an Undo
        // merge), or got one more name.
        let took = ("Keep", "Other");
        one("Other/f", &[took], &["Other/f"]);
        let undo = ("Other", "Keep");
        one("Other/f", &[took, undo], &["Keep/f", "Other/f"]);
        one("Other/f", &[took, undo, undo], &["Keep/f", "Other/f"]);
        one("Other/f", &[took, ("Other", "Old")], &["Old/f", "Other/f"]);
        // Each place goes on by its own rule, and one place is named once.
        one(
            "Other/f",
            &[took, undo, ("Other", "Old"), ("Keep", "Work")],
            &["Work/f", "Old/f"],
        );
        one("Other/f", &[took, undo, took], &["Other/f"]);
        // One in the folder that stayed goes with it.
        one("Keep/f", &[took, undo], &["Keep/f"]);
        one("Keep/f", &[took, ("Other", "Old")], &["Old/f"]);
    }

    #[test]
    fn batch_names() {
        let name = batch_name(1_765_000_000);
        assert!(valid_batch_name(name.as_bytes()), "{name}");
        assert!(!valid_batch_name(b"../etc"));
    }
}
