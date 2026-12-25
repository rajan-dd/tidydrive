//! One page of a copy job's lists (11 A: every file and what became of it), read from its
//! journal as a stream with bounded memory (planning AS MUST 3): the journal is never held
//! whole, nor its `counted` line, which holds the whole work list. Only the lines of the page
//! and the work items they name are kept.
//!
//! The journal is read in up to three passes, each a stream:
//! 1. the totals, and the page of `made` and `there` lines;
//! 2. only when the page reaches them, the `left` lines of the page;
//! 3. the `counted` lines, keeping only the work items the page names and the page of what was
//!    left out while counting; the LAST `counted` line counts, as in `Replay::of` (a count run
//!    again after a stop writes another).
//!
//! The lists are the same as `Replay::of` gives them (`made` in order; skipped: `there` and
//! `unsaved` as they came, then `left`, then what counting left out). A line that cannot be read ends the stream: only the
//! last line can be torn (each is fsynced before the next is written).

use super::copy_list::{LeftOut, Work};
use super::refs::said;
use super::view::{ListPage, MOST_LINES};
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{BufReader, Read};

/// One journal line, as the first two passes need it: the small lines whole, the `counted`
/// line skipped without being kept.
#[derive(Deserialize)]
struct Lite {
    #[serde(default)]
    made: Option<Value>,
    #[serde(default)]
    there: Option<Value>,
    #[serde(default)]
    unsaved: Option<Value>,
    #[serde(default)]
    left: Option<Value>,
    #[serde(default)]
    counted: Option<IgnoredAny>,
}

fn n_of(v: &Value) -> Option<usize> {
    v.get("n")?.as_u64().map(|n| n as usize)
}

fn hex_field(v: &Value, k: &str) -> Option<Vec<u8>> {
    hex::decode(v.get(k)?.as_str()?).ok()
}

/// Every line of the journal through `each`, as a stream, until the end, a line that cannot be
/// read, or `each` says to stop.
fn stream<T: for<'de> Deserialize<'de>>(
    open: &dyn Fn() -> Option<Box<dyn Read>>,
    mut each: impl FnMut(T) -> bool,
) {
    let Some(r) = open() else { return };
    let reader = BufReader::with_capacity(1 << 16, r);
    for item in serde_json::Deserializer::from_reader(reader).into_iter::<T>() {
        let Ok(item) = item else { return };
        if !each(item) {
            return;
        }
    }
}

/// The work items the page names, and the page of what counting left out.
struct CountedPage {
    work: HashMap<usize, (String, i64)>,
    left: Vec<LeftOut>,
    left_total: usize,
    /// The `counted` lines read so far.
    seen: usize,
}

/// The `counted` line, read with a seed: only the wanted work items are kept.
struct LineSeed<'a> {
    want: &'a HashSet<usize>,
    range: (usize, usize),
    out: &'a mut CountedPage,
}

impl<'de> DeserializeSeed<'de> for LineSeed<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for LineSeed<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a journal line")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            if key == "counted" {
                // A count run again after a stop writes a new line: the last one counts, as
                // in `Replay::of`.
                self.out.seen += 1;
                self.out.work.clear();
                self.out.left.clear();
                self.out.left_total = 0;
                map.next_value_seed(CountedSeed {
                    want: self.want,
                    range: self.range,
                    out: self.out,
                })?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

struct CountedSeed<'a> {
    want: &'a HashSet<usize>,
    range: (usize, usize),
    out: &'a mut CountedPage,
}

impl<'de> DeserializeSeed<'de> for CountedSeed<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for CountedSeed<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("the counted line")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "work" => map.next_value_seed(WorkSeed {
                    want: self.want,
                    out: &mut self.out.work,
                })?,
                "left" => map.next_value_seed(LeftSeed {
                    range: self.range,
                    out: &mut self.out.left,
                    total: &mut self.out.left_total,
                })?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

struct WorkSeed<'a> {
    want: &'a HashSet<usize>,
    out: &'a mut HashMap<usize, (String, i64)>,
}

impl<'de> DeserializeSeed<'de> for WorkSeed<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for WorkSeed<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("the work list")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while let Some(w) = seq.next_element::<Work>()? {
            if self.want.contains(&w.n) {
                self.out.insert(w.n, (w.from, w.size));
            }
        }
        Ok(())
    }
}

struct LeftSeed<'a> {
    range: (usize, usize),
    out: &'a mut Vec<LeftOut>,
    total: &'a mut usize,
}

impl<'de> DeserializeSeed<'de> for LeftSeed<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for LeftSeed<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("what was left out")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let mut i = 0usize;
        while let Some(l) = seq.next_element::<LeftOut>()? {
            if i >= self.range.0 && i < self.range.1 {
                self.out.push(l);
            }
            i += 1;
        }
        *self.total = i;
        Ok(())
    }
}

/// One page of the lists of the job whose journal `open` reads; `open` gives a fresh reader
/// for each pass.
pub(super) fn page(open: &dyn Fn() -> Option<Box<dyn Read>>, page: ListPage) -> Value {
    let limit = page.limit.clamp(1, MOST_LINES);
    let (from, to) = (page.offset, page.offset.saturating_add(limit));
    // Pass 1: the totals, the page of made files, the page of those that were there.
    let (mut made_total, mut there_total, mut left_total) = (0usize, 0usize, 0usize);
    let mut counted = 0usize;
    let mut made: Vec<(usize, Vec<u8>, i64, String)> = Vec::new();
    let mut there: Vec<(usize, Vec<u8>, bool)> = Vec::new();
    stream::<Lite>(open, |l| {
        counted += usize::from(l.counted.is_some());
        if let Some(m) = &l.made
            && let (Some(n), Some(to_path)) = (n_of(m), hex_field(m, "to"))
        {
            if made_total >= from && made_total < to {
                made.push((
                    n,
                    to_path,
                    m.get("size").and_then(Value::as_i64).unwrap_or(0),
                    m.get("hash")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                ));
            }
            made_total += 1;
        }
        if let Some(t) = l.there.as_ref().or(l.unsaved.as_ref())
            && let Some(n) = n_of(t)
        {
            if there_total >= from && there_total < to {
                there.push((
                    n,
                    hex_field(t, "to").unwrap_or_default(),
                    l.unsaved.is_some(),
                ));
            }
            there_total += 1;
        }
        if let Some(t) = l.left.as_ref().filter(|_| l.unsaved.is_none())
            && n_of(t).is_some()
        {
            left_total += 1;
        }
        true
    });
    if counted == 0 {
        return json!({"copied": [], "skipped": [], "offset": page.offset, "limit": limit,
                      "total": {"copied": 0, "skipped": 0}});
    }
    // Pass 2: the left lines of the page, only when the page reaches them.
    let mut left: Vec<(usize, String)> = Vec::new();
    let (l_from, l_to) = (
        from.saturating_sub(there_total),
        to.saturating_sub(there_total),
    );
    if left_total > 0 && l_to > 0 && l_from < left_total {
        let mut i = 0usize;
        stream::<Lite>(open, |l| {
            if let Some(t) = l.left.as_ref().filter(|_| l.unsaved.is_none())
                && let Some(n) = n_of(t)
            {
                if i >= l_from && i < l_to {
                    let why = t.get("why").and_then(Value::as_str).unwrap_or_default();
                    left.push((n, why.to_string()));
                }
                i += 1;
            }
            i < l_to
        });
    }
    // Pass 3: the counted line, keeping only what the page names.
    let want: HashSet<usize> = made
        .iter()
        .map(|m| m.0)
        .chain(there.iter().map(|t| t.0))
        .chain(left.iter().map(|l| l.0))
        .collect();
    let c_range = (
        from.saturating_sub(there_total + left_total),
        to.saturating_sub(there_total + left_total),
    );
    let mut c = CountedPage {
        work: HashMap::new(),
        left: Vec::new(),
        left_total: 0,
        seen: 0,
    };
    if let Some(r) = open() {
        let reader = BufReader::with_capacity(1 << 16, r);
        let mut de = serde_json::Deserializer::from_reader(reader);
        // A journal can hold more than one `counted` line, and the last counts: read on until
        // the last of those pass 1 saw, then stop.
        while c.seen < counted {
            let seed = LineSeed {
                want: &want,
                range: c_range,
                out: &mut c,
            };
            if seed.deserialize(&mut de).is_err() {
                break;
            }
        }
    }
    let shown = |hex: &str| said(&hex::decode(hex).unwrap_or_default());
    let from_of = |n: &usize| c.work.get(n).map(|(f, _)| shown(f)).unwrap_or_default();
    let size_of = |n: &usize| c.work.get(n).map_or(0, |(_, s)| *s);
    let copied: Vec<Value> = made
        .iter()
        .map(|(n, to_path, size, hash)| {
            json!({"from": from_of(n), "to": said(to_path), "size": size, "hash": hash})
        })
        .collect();
    let mut skipped: Vec<Value> = Vec::new();
    for (n, to_path, unsaved) in &there {
        let (result, why) = if *unsaved {
            (
                "unsaved",
                "it was copied, but it may not be saved on the disk",
            )
        } else {
            ("there", "the same file is there already")
        };
        skipped.push(json!({
            "from": from_of(n), "to": said(to_path), "size": size_of(n), "result": result,
            "why": why,
        }));
    }
    for (n, why) in &left {
        skipped.push(json!({
            "from": from_of(n), "to": "", "size": size_of(n), "result": "left", "why": why,
        }));
    }
    for l in &c.left {
        skipped.push(json!({
            "from": shown(&l.from), "to": "", "size": 0, "result": "left", "why": l.why,
        }));
    }
    let total = json!({"copied": made_total, "skipped": there_total + left_total + c.left_total});
    json!({"copied": copied, "skipped": skipped, "offset": page.offset, "limit": limit,
           "total": total})
}
