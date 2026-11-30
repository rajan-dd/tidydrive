//! The one admin: password, sessions, and slowing down guesses.

use crate::config::LoginConfig;
use crate::db;
use anyhow::{Result, anyhow};
use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;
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
    drop_old(conn, login)?;
    let mut secret = [0u8; 32];
    rand::fill(&mut secret);
    let token = hex::encode(secret);
    let now = db::now();
    conn.execute(
        "INSERT INTO sessions(token_hash,created,last_seen) VALUES(?1,?2,?2)",
        params![token_hash(&token), now],
    )?;
    Ok(token)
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
    let now = db::now();
    let hash = token_hash(token);
    let last_seen: Option<i64> = conn
        .query_row(
            "SELECT last_seen FROM sessions WHERE token_hash=?1 AND last_seen>?2 AND created>?3",
            params![
                hash,
                now - login.idle_minutes * 60,
                now - login.max_hours * 3600
            ],
            |r| r.get(0),
        )
        .optional()?;
    let Some(last_seen) = last_seen else {
        return Ok(false);
    };
    if touch && now - last_seen >= 30 {
        // A busy index must not log anybody out, so a missed note of "last seen" is fine.
        let _ = conn.execute(
            "UPDATE sessions SET last_seen=?2 WHERE token_hash=?1",
            params![hash, now],
        );
    }
    Ok(true)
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

/// Counts wrong passwords per address, and for everybody together.
pub struct Guard {
    max_failures: u32,
    lockout: Duration,
    by_peer: Mutex<HashMap<IpAddr, Tries>>,
}

impl Guard {
    pub fn new(login: &LoginConfig) -> Guard {
        Guard {
            max_failures: login.max_failures,
            lockout: Duration::from_secs(login.lockout_minutes * 60),
            by_peer: Mutex::new(HashMap::new()),
        }
    }

    /// None when this address, or everybody, has guessed wrong too often. Counts the try as
    /// failed at once, so that many tries at the same moment cannot slip through.
    /// The answer is how many tries failed before this one.
    pub fn start_try(&self, peer: IpAddr) -> Option<u32> {
        let mut map = self.by_peer.lock().unwrap();
        map.retain(|_, t| t.last.elapsed() < self.lockout);
        let everybody: u32 = map.values().map(|t| t.failures).sum();
        let own = map.get(&peer).map_or(0, |t| t.failures);
        if own >= self.max_failures || everybody >= self.max_failures * 6 {
            return None;
        }
        let tries = map.entry(peer).or_insert(Tries {
            failures: 0,
            last: Instant::now(),
        });
        tries.failures += 1;
        tries.last = Instant::now();
        Some(own)
    }

    pub fn succeeded(&self, peer: IpAddr) {
        self.by_peer.lock().unwrap().remove(&peer);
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
            assert_eq!(guard.start_try(peer), Some(n));
        }
        assert_eq!(guard.start_try(peer), None);
        let other: IpAddr = "192.0.2.6".parse().unwrap();
        assert_eq!(guard.start_try(other), Some(0));
        guard.succeeded(other);
        assert_eq!(guard.start_try(other), Some(0));
    }

    #[test]
    fn many_addresses_lock_everybody() {
        let guard = Guard::new(&LoginConfig::default());
        for i in 0..30u8 {
            let peer: IpAddr = format!("192.0.2.{i}").parse().unwrap();
            assert!(guard.start_try(peer).is_some());
        }
        assert!(guard.start_try("192.0.2.99".parse().unwrap()).is_none());
    }
}
