//! The manifest beside each batch in the Safe Bin: one line per event, written and on the disk
//! before the step it announces. It is the truth about the Safe Bin. The index only keeps a
//! copy of it for the pages, so a Put back works with the manifest alone.

use crate::paths::rename_path;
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

impl Batch {
    /// Kept copies, and each item's own place, follow the folders renamed after this batch was
    /// made, in order.
    pub fn follow_renames(&mut self, renames: &[Rename]) {
        for r in renames {
            let before = match self.renames_at {
                Some(at) => r.pos < at,
                None => r.at < self.created,
            };
            if before {
                continue;
            }
            let (Ok(from), Ok(to)) = (hex::decode(&r.from), hex::decode(&r.to)) else {
                continue;
            };
            for s in self.items.values_mut() {
                // The item's own place follows a folder renamed or moved above it, so Put back
                // lands at the new place and never makes the old folder again (06 #12).
                let at = s.item.path_bytes();
                if at != from
                    && let Some(n) = rename_path(&at, &from, &to)
                {
                    s.item.path = hex::encode(n);
                }
                if let Some(k) = s.item.keeper_bytes()
                    && let Some(n) = rename_path(&k, &from, &to)
                {
                    s.item.keeper = Some(hex::encode(n));
                }
                if let Some(t) = s.item.twins_at.as_ref().and_then(|t| hex::decode(t).ok())
                    && let Some(n) = rename_path(&t, &from, &to)
                {
                    s.item.twins_at = Some(hex::encode(n));
                }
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
                n, at, to, changed, ..
            } => self.with(*n, |s| {
                s.state = State::PutBack;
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
            Line::Purged { n, at, .. } => self.with(*n, |s| {
                s.state = State::Purged;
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

    #[test]
    fn batch_names() {
        let name = batch_name(1_765_000_000);
        assert!(valid_batch_name(name.as_bytes()), "{name}");
        assert!(!valid_batch_name(b"../etc"));
    }
}
