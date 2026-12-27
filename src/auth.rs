//! The owner and family members: passwords, sessions, and slowing down guesses.

use crate::config::LoginConfig;
use crate::db;
use anyhow::{Result, anyhow};
use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const MIN_PASSWORD: usize = 10;
const MAX_PASSWORD: usize = 256;

pub fn set_password(conn: &Connection, password: &str) -> Result<()> {
    if password.chars().count() < MIN_PASSWORD || password.len() > MAX_PASSWORD {
        return Err(anyhow!(
            "the password must have {MIN_PASSWORD} to {MAX_PASSWORD} letters"
        ));
    }
    let hash = Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|e| anyhow!("cannot hash the password: {e}"))?
        .to_string();
    conn.execute(
        "INSERT INTO users(id,password,changed) VALUES(1,?1,?2)
         ON CONFLICT(id) DO UPDATE SET password=?1, changed=?2",
        params![hash, db::now()],
    )?;
    // A new password ends every open session.
    conn.execute("DELETE FROM sessions", [])?;
    Ok(())
}

pub fn has_password(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM users)", [], |r| r.get(0))?)
}

pub fn password_is_right(conn: &Connection, password: &str) -> Result<bool> {
    if password.len() > MAX_PASSWORD {
        return Ok(false);
    }
    let stored: Option<String> = conn
        .query_row("SELECT password FROM users WHERE id=1", [], |r| r.get(0))
        .optional()?;
    let Some(stored) = stored else {
        return Ok(false);
    };
    let hash = PasswordHash::new(&stored).map_err(|e| anyhow!("stored password: {e}"))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &hash)
        .is_ok())
}

/// Only a hash of the cookie is kept, so the index alone lets nobody in.
fn token_hash(token: &str) -> Vec<u8> {
    blake3::hash(token.as_bytes()).as_bytes().to_vec()
}

pub fn new_session(conn: &Connection, login: &LoginConfig) -> Result<String> {
    new_session_for(conn, login, 0)
}

/// A session for the owner (0) or for one family member (their id).
pub fn new_session_for(conn: &Connection, login: &LoginConfig, who: i64) -> Result<String> {
    drop_old(conn, login)?;
    let mut secret = [0u8; 32];
    rand::fill(&mut secret);
    let token = hex::encode(secret);
    let now = db::now();
    conn.execute(
        "INSERT INTO sessions(token_hash,created,last_seen,who) VALUES(?1,?2,?2,?3)",
        params![token_hash(&token), now, who],
    )?;
    Ok(token)
}

// ---- Family members: a name, a password and the folders they were given ----

fn hash_password(password: &str) -> Result<String> {
    if password.chars().count() < MIN_PASSWORD || password.len() > MAX_PASSWORD {
        return Err(anyhow!(
            "the password must have {MIN_PASSWORD} to {MAX_PASSWORD} letters"
        ));
    }
    Ok(Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|e| anyhow!("cannot hash the password: {e}"))?
        .to_string())
}

/// What a person other than the owner may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Tidies copies in their own folders, with Put back.
    Family,
    /// Sees, and changes nothing.
    Viewer,
}

impl Role {
    pub fn word(self) -> &'static str {
        match self {
            Role::Family => "family",
            Role::Viewer => "viewer",
        }
    }
    pub fn from_word(word: &str) -> Option<Role> {
        match word {
            "family" => Some(Role::Family),
            "viewer" => Some(Role::Viewer),
            _ => None,
        }
    }
}

/// Adds a family member, or gives one a new password and folders (which ends their sessions).
pub fn set_family(
    conn: &Connection,
    name: &str,
    folders: &[String],
    password: &str,
) -> Result<i64> {
    set_person(conn, name, Role::Family, folders, Some(password))
}

/// Adds a person or changes one. Without a password the person gets none yet (they choose
/// it with a one-time link); a new password, role or folders ends their sessions.
pub fn set_person(
    conn: &Connection,
    name: &str,
    role: Role,
    folders: &[String],
    password: Option<&str>,
) -> Result<i64> {
    let hash = match password {
        Some(p) => hash_password(p)?,
        None => String::new(),
    };
    let folders = serde_json::to_string(folders)?;
    conn.execute(
        "INSERT INTO people(name,password,folders,created,role) VALUES(?1,?2,?3,?4,?5)
         ON CONFLICT(name) DO UPDATE SET password=CASE WHEN ?2='' THEN password ELSE ?2 END, folders=?3, role=?5",
        params![name, hash, folders, db::now(), role.word()],
    )?;
    let id: i64 = conn.query_row("SELECT id FROM people WHERE name=?1", [name], |r| r.get(0))?;
    conn.execute("DELETE FROM sessions WHERE who=?1", [id])?;
    Ok(id)
}

/// A one-time link for a person to choose their own password: the token, valid for a day.
/// Only its hash is kept.
pub fn new_invite(conn: &Connection, id: i64) -> Result<String> {
    let mut secret = [0u8; 24];
    rand::fill(&mut secret);
    let token = hex::encode(secret);
    let until = db::now() + 86_400;
    let mut stored = token_hash(&token);
    stored.extend_from_slice(&until.to_le_bytes());
    conn.execute(
        "UPDATE people SET invite=?2 WHERE id=?1",
        params![id, stored],
    )?;
    Ok(token)
}

/// Uses a one-time link: sets the password and ends the link. The person's name when it worked.
pub fn use_invite(conn: &Connection, token: &str, password: &str) -> Result<Option<(i64, String)>> {
    let hash = hash_password(password)?;
    let want = token_hash(token);
    let rows: Vec<(i64, String, Vec<u8>)> = conn
        .prepare("SELECT id,name,invite FROM people WHERE invite IS NOT NULL")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (id, name, stored) in rows {
        if stored.len() == 40 && stored[..32] == want[..] {
            let until = i64::from_le_bytes(stored[32..].try_into().unwrap());
            if until < db::now() {
                return Ok(None);
            }
            conn.execute(
                "UPDATE people SET password=?2, invite=NULL WHERE id=?1",
                params![id, hash],
            )?;
            conn.execute("DELETE FROM sessions WHERE who=?1", [id])?;
            return Ok(Some((id, name)));
        }
    }
    Ok(None)
}

/// The name a one-time link is for, while it can be used.
pub fn invite_name(conn: &Connection, token: &str) -> Result<Option<String>> {
    let want = token_hash(token);
    let rows: Vec<(String, Vec<u8>)> = conn
        .prepare("SELECT name,invite FROM people WHERE invite IS NOT NULL")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    Ok(rows.into_iter().find_map(|(name, stored)| {
        (stored.len() == 40
            && stored[..32] == want[..]
            && i64::from_le_bytes(stored[32..].try_into().unwrap()) >= db::now())
        .then_some(name)
    }))
}

/// Removes a person: their sessions end at once. What they moved stays in the Safe Bin.
pub fn remove_person(conn: &Connection, id: i64) -> Result<bool> {
    conn.execute("DELETE FROM sessions WHERE who=?1", [id])?;
    Ok(conn.execute("DELETE FROM people WHERE id=?1", [id])? > 0)
}

/// The family member's id when the name and password are right.
pub fn family_login(conn: &Connection, name: &str, password: &str) -> Result<Option<i64>> {
    if password.len() > MAX_PASSWORD {
        return Ok(None);
    }
    let row: Option<(i64, String)> = conn
        .query_row(
            "SELECT id,password FROM people WHERE name=?1",
            [name.trim()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((id, stored)) = row else {
        return Ok(None);
    };
    if stored.is_empty() {
        return Ok(None);
    }
    let hash = PasswordHash::new(&stored).map_err(|e| anyhow!("stored password: {e}"))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &hash)
        .is_ok()
        .then_some(id))
}

/// A family member's name and folders.
pub fn family(conn: &Connection, id: i64) -> Result<Option<(String, Vec<String>)>> {
    Ok(person(conn, id)?.map(|(name, folders, _)| (name, folders)))
}

/// A person's name, folders and role.
pub fn person(conn: &Connection, id: i64) -> Result<Option<(String, Vec<String>, Role)>> {
    let row: Option<(String, String, String)> = conn
        .query_row(
            "SELECT name,folders,role FROM people WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(match row {
        Some((name, folders, role)) => Some((
            name,
            serde_json::from_str(&folders)?,
            Role::from_word(&role).unwrap_or(Role::Viewer),
        )),
        None => None,
    })
}

fn drop_old(conn: &Connection, login: &LoginConfig) -> Result<()> {
    let now = db::now();
    conn.execute(
        "DELETE FROM sessions WHERE last_seen<=?1 OR created<=?2",
        params![now - login.idle_minutes * 60, now - login.max_hours * 3600],
    )?;
    Ok(())
}

/// `touch` is false for the page's own timer, so an open page left alone still logs out.
pub fn session_is_live(
    conn: &Connection,
    login: &LoginConfig,
    token: &str,
    touch: bool,
) -> Result<bool> {
    Ok(session_who(conn, login, token, touch)?.is_some())
}

/// Whose session this is: 0 for the owner, a family member's id, or None when it is not live.
pub fn session_who(
    conn: &Connection,
    login: &LoginConfig,
    token: &str,
    touch: bool,
) -> Result<Option<i64>> {
    let now = db::now();
    let hash = token_hash(token);
    let row: Option<(i64, i64)> = conn
        .query_row(
            "SELECT last_seen,who FROM sessions WHERE token_hash=?1 AND last_seen>?2 AND created>?3",
            params![
                hash,
                now - login.idle_minutes * 60,
                now - login.max_hours * 3600
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((last_seen, who)) = row else {
        return Ok(None);
    };
    if touch && now - last_seen >= 30 {
        // A busy index must not log anybody out, so a missed note of "last seen" is fine.
        let _ = conn.execute(
            "UPDATE sessions SET last_seen=?2 WHERE token_hash=?1",
            params![hash, now],
        );
    }
    Ok(Some(who))
}

/// When a login was last seen and when it was made; None when it has ended.
pub fn session_times(conn: &Connection, token: &str) -> Result<Option<(i64, i64)>> {
    Ok(conn
        .query_row(
            "SELECT last_seen,created FROM sessions WHERE token_hash=?1",
            [token_hash(token)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

pub fn end_session(conn: &Connection, token: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM sessions WHERE token_hash=?1",
        [token_hash(token)],
    )?;
    Ok(())
}

struct Tries {
    failures: u32,
    last: Instant,
}

/// One name (the owner's is "") stops after this many times `max_failures` wrong tries from
/// all addresses together; everybody together after `EVERYBODY` times. Both are far above what
/// a family types, so a few machines guessing cannot lock the owner out (security finding 8).
const ONE_NAME: u32 = 20;
const EVERYBODY: u32 = 60;
/// Address and name pairs that logged in, remembered at most this many.
const KNOWN: usize = 1024;

/// The key of a name, the same however it is typed; an invite link has its own.
pub const INVITE: &str = "\u{1}invite";

#[derive(Default)]
struct Counts {
    /// Wrong tries per address and name.
    tries: HashMap<(IpAddr, String), Tries>,
    /// An address where this name logged in: others guessing that name do not lock it here.
    known: HashSet<(IpAddr, String)>,
}

/// Counts wrong passwords per address, per name, and for everybody together.
pub struct Guard {
    max_failures: u32,
    lockout: Duration,
    counts: Mutex<Counts>,
}

fn name_key(name: &str) -> String {
    name.trim().to_lowercase().chars().take(64).collect()
}

impl Guard {
    pub fn new(login: &LoginConfig) -> Guard {
        Guard {
            max_failures: login.max_failures,
            lockout: Duration::from_secs(login.lockout_minutes * 60),
            counts: Mutex::new(Counts::default()),
        }
    }

    /// None when this address has guessed wrong too often, or this name or everybody far too
    /// often. Counts the try as failed at once, so that many tries at the same moment cannot
    /// slip through. The answer is how many tries from this address failed before this one.
    pub fn start_try(&self, peer: IpAddr, name: &str) -> Option<u32> {
        let name = name_key(name);
        let mut counts = self.counts.lock().unwrap();
        counts.tries.retain(|_, t| t.last.elapsed() < self.lockout);
        let (mut own, mut by_name, mut everybody) = (0, 0, 0);
        for ((p, n), t) in &counts.tries {
            everybody += t.failures;
            if *p == peer {
                own += t.failures;
            }
            if *n == name {
                by_name += t.failures;
            }
        }
        let known = counts.known.contains(&(peer, name.clone()));
        if own >= self.max_failures
            || (!known
                && (by_name >= self.max_failures * ONE_NAME
                    || everybody >= self.max_failures * EVERYBODY))
        {
            return None;
        }
        let tries = counts.tries.entry((peer, name)).or_insert(Tries {
            failures: 0,
            last: Instant::now(),
        });
        tries.failures += 1;
        tries.last = Instant::now();
        Some(own)
    }

    pub fn succeeded(&self, peer: IpAddr, name: &str) {
        let key = (peer, name_key(name));
        let mut counts = self.counts.lock().unwrap();
        counts.tries.remove(&key);
        if counts.known.len() >= KNOWN {
            counts.known.clear();
        }
        counts.known.insert(key);
    }
}

/// How long a wrong password waits for its answer.
pub fn wrong_password_delay(earlier_failures: u32) -> Duration {
    Duration::from_millis(500 * (1u64 << earlier_failures.min(4)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::create(&dir.path().join("t.db")).unwrap();
        (dir, conn)
    }

    #[test]
    fn password_and_session() {
        let (_d, conn) = conn();
        let login = LoginConfig::default();
        assert!(!password_is_right(&conn, "").unwrap());
        assert!(set_password(&conn, "short").is_err());
        set_password(&conn, "a long password").unwrap();
        assert!(password_is_right(&conn, "a long password").unwrap());
        assert!(!password_is_right(&conn, "a long passwore").unwrap());
        let token = new_session(&conn, &login).unwrap();
        assert!(session_is_live(&conn, &login, &token, true).unwrap());
        assert!(!session_is_live(&conn, &login, "x", true).unwrap());
        conn.execute("UPDATE sessions SET last_seen=last_seen-1801", [])
            .unwrap();
        assert!(
            !session_is_live(&conn, &login, &token, true).unwrap(),
            "idle"
        );
        let token = new_session(&conn, &login).unwrap();
        conn.execute("UPDATE sessions SET created=created-43201", [])
            .unwrap();
        assert!(
            !session_is_live(&conn, &login, &token, true).unwrap(),
            "too old"
        );
        let token = new_session(&conn, &login).unwrap();
        set_password(&conn, "another password").unwrap();
        assert!(!session_is_live(&conn, &login, &token, true).unwrap());
    }

    #[test]
    fn lockout() {
        let guard = Guard::new(&LoginConfig::default());
        let peer: IpAddr = "192.0.2.5".parse().unwrap();
        for n in 0..5 {
            assert_eq!(guard.start_try(peer, ""), Some(n));
        }
        assert_eq!(guard.start_try(peer, ""), None);
        let other: IpAddr = "192.0.2.6".parse().unwrap();
        assert_eq!(guard.start_try(other, ""), Some(0));
        guard.succeeded(other, "");
        assert_eq!(guard.start_try(other, ""), Some(0));
    }

    #[test]
    fn wrong_tries_from_other_addresses_do_not_lock_out_the_owner() {
        let guard = Guard::new(&LoginConfig::default());
        for i in 30..36u8 {
            let peer: IpAddr = format!("127.0.0.{i}").parse().unwrap();
            for _ in 0..5 {
                assert!(guard.start_try(peer, "").is_some());
            }
        }
        assert!(guard.start_try("127.0.0.99".parse().unwrap(), "").is_some());
    }

    #[test]
    fn many_addresses_lock_a_name_and_then_everybody() {
        let guard = Guard::new(&LoginConfig::default());
        let home: IpAddr = "192.0.2.200".parse().unwrap();
        assert_eq!(guard.start_try(home, ""), Some(0));
        guard.succeeded(home, "");
        // 100 wrong tries at the owner's name, 5 from each of 20 addresses.
        for i in 0..100u32 {
            let peer: IpAddr = format!("192.0.2.{}", i / 5).parse().unwrap();
            assert!(guard.start_try(peer, "").is_some(), "try {i}");
        }
        assert!(guard.start_try("192.0.2.99".parse().unwrap(), "").is_none());
        assert!(
            guard
                .start_try("192.0.2.99".parse().unwrap(), "Asha")
                .is_some()
        );
        assert!(
            guard.start_try(home, "").is_some(),
            "where the owner logged in before"
        );
        // Everybody together: 300 wrong tries over many names and addresses (102 so far).
        for i in 0..198u32 {
            let peer: IpAddr = format!("198.51.100.{}", i / 5).parse().unwrap();
            assert!(
                guard.start_try(peer, &format!("name {i}")).is_some(),
                "try {i}"
            );
        }
        assert!(
            guard
                .start_try("203.0.113.1".parse().unwrap(), "Neha")
                .is_none()
        );
    }
}
