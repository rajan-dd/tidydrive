//! The trust test: the suggestion is hidden, the owner picks which copy stays, and twenty of
//! twenty right answers make a rule trusted. Once for each rule and confidence. Nothing is
//! unlocked by it yet; it is kept for the version that moves files.

use crate::beside;
use crate::config::Config;
use crate::db;
use crate::findings::View;
use crate::homes;
use crate::keeper::{Confidence, Rule, TESTED};
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const PICKS: usize = 20;
/// Only findings a person can take in at a glance.
const MOST_COPIES: i64 = 6;

/// Raise it when the rules themselves change, so that every rule is asked again.
const RULES_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedPick {
    kind: String,
    content: String,
    keep: String,
    picked: Option<String>,
    right: bool,
    at: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    rule: String,
    confidence: String,
    inputs: String,
    state: String,
    started: i64,
    finished: i64,
    seed: i64,
    picks: Vec<SavedPick>,
}

const NOTE: &str = "Trust tests that were taken; paths are in hex.";

// ---- The file beside the index ----

pub fn start(tx: &Connection, config: &Config) -> Result<()> {
    let have: i64 = tx.query_row("SELECT count(*) FROM trust_tests", [], |r| r.get(0))?;
    let path = config.trust_path();
    let read = beside::read_list::<Saved>(&path).and_then(|list| {
        for s in &list {
            if !matches!(s.state.as_str(), "trusted" | "locked") {
                bail!("it holds a test that this TidyDrive does not know");
            }
            for p in &s.picks {
                hex::decode(&p.content)?;
                hex::decode(&p.keep)?;
                p.picked.as_ref().map(hex::decode).transpose()?;
            }
        }
        Ok(list)
    });
    for s in beside::take(&path, read, have > 0)? {
        let there: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM trust_tests WHERE rule=?1 AND confidence=?2 AND started=?3 AND seed=?4)",
            params![s.rule, s.confidence, s.started, s.seed],
            |r| r.get(0),
        )?;
        if there {
            continue;
        }
        tx.execute(
            "INSERT INTO trust_tests(rule,confidence,inputs,state,started,finished,seed) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![s.rule, s.confidence, s.inputs, s.state, s.started, s.finished, s.seed],
        )?;
        let id = tx.last_insert_rowid();
        for (place, p) in s.picks.iter().enumerate() {
            tx.execute(
                "INSERT INTO trust_picks(test_id,place,kind,key_hash,keep,picked,ok,at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    id,
                    place as i64,
                    p.kind,
                    hex::decode(&p.content)?,
                    hex::decode(&p.keep)?,
                    p.picked.as_ref().map(hex::decode).transpose()?,
                    p.right,
                    p.at
                ],
            )?;
        }
    }
    save(tx, config)
}

fn save(tx: &Connection, config: &Config) -> Result<()> {
    let mut list: Vec<(i64, Saved)> = tx
        .prepare(
            "SELECT id,rule,confidence,inputs,state,started,finished,seed FROM trust_tests
              WHERE state<>'running' ORDER BY id",
        )?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                Saved {
                    rule: r.get(1)?,
                    confidence: r.get(2)?,
                    inputs: r.get(3)?,
                    state: r.get(4)?,
                    started: r.get(5)?,
                    finished: r.get(6)?,
                    seed: r.get(7)?,
                    picks: Vec::new(),
                },
            ))
        })?
        .collect::<Result<_, _>>()?;
    for (id, saved) in &mut list {
        saved.picks = tx
            .prepare_cached(
                "SELECT kind,key_hash,keep,picked,ok,at FROM trust_picks WHERE test_id=?1 AND ok IS NOT NULL ORDER BY place",
            )?
            .query_map([*id], |r| {
                Ok(SavedPick {
                    kind: r.get(0)?,
                    content: hex::encode(r.get::<_, Vec<u8>>(1)?),
                    keep: hex::encode(r.get::<_, Vec<u8>>(2)?),
                    picked: r.get::<_, Option<Vec<u8>>>(3)?.map(hex::encode),
                    right: r.get(4)?,
                    at: r.get(5)?,
                })
            })?
            .collect::<Result<_, _>>()?;
    }
    beside::write_list(
        &config.trust_path(),
        NOTE,
        list.into_iter().map(|l| l.1).collect(),
    )
}

// ---- The rules ----

/// What a rule looks at apart from the files. When it changes, the rule is asked again.
fn inputs(conn: &Connection, rule: Rule) -> Result<String> {
    Ok(match rule {
        Rule::Home | Rule::Old | Rule::Kept => format!("{RULES_VERSION} {}", homes::stamp(conn)?),
        _ => RULES_VERSION.to_string(),
    })
}

fn rule_named(word: &str) -> Option<Rule> {
    TESTED.into_iter().find(|r| r.word() == word)
}

/// Findings of one rule that the test can ask about.
const ASKABLE: &str = "g.hidden=0 AND g.nested=0 AND g.rule=?1 AND g.confidence=?2 AND g.members<=?3
   AND EXISTS(SELECT 1 FROM group_members m WHERE m.group_id=g.id AND m.role='keep')
   AND EXISTS(SELECT 1 FROM group_members m WHERE m.group_id=g.id AND m.role='extra')
   AND NOT EXISTS(SELECT 1 FROM group_members m WHERE m.group_id=g.id AND m.role NOT IN ('keep','extra','in_extra'))";

#[derive(PartialEq)]
struct Latest {
    id: i64,
    state: String,
    inputs: String,
    finished: Option<i64>,
}

fn latest(conn: &Connection, rule: Rule, confidence: &str) -> Result<Option<Latest>> {
    Ok(conn
        .query_row(
            "SELECT id,state,inputs,finished FROM trust_tests WHERE rule=?1 AND confidence=?2 ORDER BY id DESC LIMIT 1",
            params![rule.word(), confidence],
            |r| {
                Ok(Latest {
                    id: r.get(0)?,
                    state: r.get(1)?,
                    inputs: r.get(2)?,
                    finished: r.get(3)?,
                })
            },
        )
        .optional()?)
}

/// "none", "running", "trusted", "locked" after a miss, or "again" when its inputs changed.
fn state_of(conn: &Connection, rule: Rule, confidence: &str) -> Result<(String, Option<Latest>)> {
    let now = inputs(conn, rule)?;
    let last = latest(conn, rule, confidence)?;
    let state = match &last {
        None => "none",
        Some(l) if l.state == "locked" => "locked",
        Some(l) if l.inputs != now => "again",
        Some(l) if l.state == "trusted" => "trusted",
        Some(_) => "running",
    };
    Ok((state.into(), last))
}

pub fn is_trusted(conn: &Connection, rule: Rule, confidence: Confidence) -> Result<bool> {
    Ok(state_of(conn, rule, confidence.word())?.0 == "trusted")
}

pub fn list(conn: &Connection) -> Result<Value> {
    let mut rows = Vec::new();
    for confidence in [Confidence::Sure, Confidence::Probably] {
        for rule in TESTED {
            let askable: i64 = conn.query_row(
                &format!("SELECT count(*) FROM groups g WHERE {ASKABLE}"),
                params![rule.word(), confidence.word(), MOST_COPIES],
                |r| r.get(0),
            )?;
            let (state, last) = state_of(conn, rule, confidence.word())?;
            if askable == 0 && last.is_none() {
                continue;
            }
            let right: i64 = match &last {
                Some(l) => conn.query_row(
                    "SELECT count(*) FROM trust_picks WHERE test_id=?1 AND ok=1",
                    [l.id],
                    |r| r.get(0),
                )?,
                None => 0,
            };
            rows.push(json!({
                "rule": rule.word(), "name": rule.name(), "confidence": confidence.word(), "findings": askable,
                "enough": askable >= PICKS as i64, "state": state, "right": right, "of": PICKS,
                "test": last.as_ref().map(|l| l.id), "finished": last.and_then(|l| l.finished),
            }));
        }
    }
    Ok(json!({"rows": rows}))
}

pub enum Begin {
    Test(i64),
    Trusted,
    TooFew,
    NoSuchRule,
}

/// Starts a test, or goes on with the one that is running.
pub fn begin(conn: &Connection, view: &mut View, rule: &str, confidence: &str) -> Result<Begin> {
    let Some(rule) = rule_named(rule) else {
        return Ok(Begin::NoSuchRule);
    };
    if !matches!(confidence, "sure" | "probably") {
        return Ok(Begin::NoSuchRule);
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let (state, last) = state_of(&tx, rule, confidence)?;
    match (state.as_str(), last) {
        ("trusted", _) => return Ok(Begin::Trusted),
        ("running", Some(l)) => return Ok(Begin::Test(l.id)),
        // A running test of inputs that changed is of no use.
        ("again", Some(l)) if l.state == "running" => drop_test(&tx, l.id)?,
        _ => {}
    }
    // In the order of the folders, so that even steps spread the twenty over all of them.
    let all: Vec<(i64, String, Vec<u8>)> = tx
        .prepare(&format!(
            "SELECT g.id,g.kind,g.key_hash FROM groups g WHERE {ASKABLE} ORDER BY
               (SELECT min(CASE WHEN g.kind='file' THEN (SELECT dir_id FROM files WHERE id=m.item_id) ELSE m.item_id END)
                  FROM group_members m WHERE m.group_id=g.id AND m.role='extra'), g.key_hash"
        ))?
        .query_map(params![rule.word(), confidence, MOST_COPIES], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    if all.len() < PICKS {
        return Ok(Begin::TooFew);
    }
    let mut bytes = [0u8; 4];
    rand::fill(&mut bytes);
    let seed = i64::from(u32::from_le_bytes(bytes));
    tx.execute(
        "INSERT INTO trust_tests(rule,confidence,inputs,state,started,seed) VALUES(?1,?2,?3,'running',?4,?5)",
        params![rule.word(), confidence, inputs(&tx, rule)?, db::now(), seed],
    )?;
    let id = tx.last_insert_rowid();
    // One out of each twentieth, so no two are the same and all parts are asked about.
    for (place, (group, kind, hash)) in spread(all.len(), seed)
        .into_iter()
        .map(|i| &all[i])
        .enumerate()
    {
        let keep = view
            .members(*group, kind, MOST_COPIES)?
            .into_iter()
            .find(|m| m.role == "keep")
            .map(|m| m.path)
            .unwrap_or_default();
        tx.execute(
            "INSERT INTO trust_picks(test_id,place,kind,key_hash,keep) VALUES(?1,?2,?3,?4,?5)",
            params![id, place as i64, kind, hash, keep],
        )?;
    }
    tx.commit()?;
    Ok(Begin::Test(id))
}

fn spread(len: usize, seed: i64) -> Vec<usize> {
    (0..PICKS)
        .map(|i| {
            let (from, to) = (i * len / PICKS, (i + 1) * len / PICKS);
            from + mix(seed, i as i64) as usize % (to - from)
        })
        .collect()
}

fn mix(seed: i64, n: i64) -> u64 {
    let hash = blake3::hash(format!("{seed} {n}").as_bytes());
    u64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap())
}

fn drop_test(tx: &Connection, id: i64) -> Result<()> {
    tx.execute("DELETE FROM trust_picks WHERE test_id=?1", [id])?;
    tx.execute(
        "DELETE FROM trust_tests WHERE id=?1 AND state='running'",
        [id],
    )?;
    Ok(())
}

struct Asked {
    place: i64,
    kind: String,
    group: i64,
    keep: Vec<u8>,
    rule: String,
    confidence: String,
    reason: String,
    seed: i64,
}

/// The next question of a running test. None when the findings behind it changed.
fn next(conn: &Connection, test: i64) -> Result<Option<Asked>> {
    let Some((rule, confidence, stamp, seed)) = conn
        .query_row(
            "SELECT rule,confidence,inputs,seed FROM trust_tests WHERE id=?1 AND state='running'",
            [test],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(None);
    };
    match rule_named(&rule) {
        Some(known) if inputs(conn, known)? == stamp => {}
        _ => return Ok(None),
    }
    Ok(conn
        .query_row(
            "SELECT p.place,p.kind,g.id,p.keep,g.keeper_reason FROM trust_picks p
               JOIN groups g ON g.kind=p.kind AND g.key_hash=p.key_hash AND g.hidden=0
                AND g.rule=?2 AND g.confidence=?3
              WHERE p.test_id=?1 AND p.ok IS NULL
                AND p.place=(SELECT min(place) FROM trust_picks WHERE test_id=?1 AND ok IS NULL)",
            params![test, rule, confidence],
            |r| {
                Ok(Asked {
                    place: r.get(0)?,
                    kind: r.get(1)?,
                    group: r.get(2)?,
                    keep: r.get(3)?,
                    reason: r.get(4)?,
                    rule: rule.clone(),
                    confidence: confidence.clone(),
                    seed,
                })
            },
        )
        .optional()?)
}

pub enum Question {
    Ask(Value),
    /// The findings changed, so the test cannot go on and was dropped.
    Changed,
    /// No such running test.
    Over,
}

/// The question, without anything that tells what is suggested.
pub fn question(conn: &Connection, view: &mut View, test: i64) -> Result<Question> {
    let running: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM trust_tests WHERE id=?1 AND state='running')",
        [test],
        |r| r.get(0),
    )?;
    if !running {
        return Ok(Question::Over);
    }
    let asked = next(conn, test)?;
    let copies = match &asked {
        Some(a) => view.members(a.group, &a.kind, MOST_COPIES + 1)?,
        None => Vec::new(),
    };
    let Some(asked) = asked.filter(|a| copies.iter().any(|m| m.role == "keep" && m.path == a.keep))
    else {
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        drop_test(&tx, test)?;
        tx.commit()?;
        return Ok(Question::Changed);
    };
    let mut list: Vec<(u64, Value)> = copies
        .iter()
        .map(|m| {
            (
                mix(asked.seed + asked.place, m.item),
                json!({
                    "item": m.item, "path": db::lossy(&m.path), "size": m.size, "files": m.files,
                    "modified": m.mtime_ns.div_euclid(1_000_000_000),
                }),
            )
        })
        .collect();
    list.sort_by_key(|l| l.0);
    let name = rule_named(&asked.rule).map_or("", Rule::name);
    Ok(Question::Ask(json!({
        "test": test, "place": asked.place + 1, "of": PICKS, "kind": asked.kind,
        "rule": name, "confidence": asked.confidence,
        "copies": list.into_iter().map(|l| l.1).collect::<Vec<_>>(),
    })))
}

/// Takes an answer; `item` is the copy that should stay, or None for "not sure".
pub fn pick(
    conn: &Connection,
    config: &Config,
    view: &mut View,
    test: i64,
    place: i64,
    item: Option<i64>,
) -> Result<Option<Value>> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let Some(asked) = next(&tx, test)?.filter(|a| a.place + 1 == place) else {
        return Ok(None);
    };
    let copies = view.members(asked.group, &asked.kind, MOST_COPIES + 1)?;
    let Some(kept) = copies
        .iter()
        .find(|m| m.role == "keep" && m.path == asked.keep)
    else {
        return Ok(None);
    };
    let picked = item.and_then(|item| copies.iter().find(|m| m.item == item));
    if item.is_some() && picked.is_none() {
        return Ok(None);
    }
    let right = picked.is_some_and(|m| m.item == kept.item);
    tx.execute(
        "UPDATE trust_picks SET picked=?3,ok=?4,at=?5 WHERE test_id=?1 AND place=?2",
        params![test, asked.place, picked.map(|m| &m.path), right, db::now()],
    )?;
    let last = asked.place + 1 == PICKS as i64;
    let state = match (right, last) {
        (false, _) => "locked",
        (true, true) => "trusted",
        (true, false) => "running",
    };
    if state != "running" {
        tx.execute(
            "UPDATE trust_tests SET state=?2,finished=?3 WHERE id=?1",
            params![test, state, db::now()],
        )?;
        save(&tx, config)?;
    }
    tx.commit()?;
    let mut out = json!({"right": right, "state": state, "place": place, "of": PICKS});
    if !right {
        // Only now is it shown what would have been suggested.
        out["keep"] = json!(db::lossy(&kept.path));
        out["reason"] = json!(asked.reason);
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_twenty_are_spread_and_never_twice() {
        for len in [20, 21, 57, 20_000] {
            for seed in 0..50 {
                let list = spread(len, seed);
                assert_eq!(list.len(), PICKS);
                for (i, n) in list.iter().enumerate() {
                    assert!(*n >= i * len / PICKS && *n < (i + 1) * len / PICKS);
                }
                assert!(list.windows(2).all(|w| w[0] < w[1]));
            }
        }
    }
}
