//! The TOML config file: one root, rates, the pause window, and who may connect.

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Datelike, Local, NaiveTime, Timelike, Weekday};
use ipnet::IpNet;
use serde::Deserialize;
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Where the index, exports and sessions live (on SSD, mode 0700).
    pub data_dir: PathBuf,
    #[serde(default = "default_bind")]
    pub bind: Vec<SocketAddr>,
    #[serde(default = "default_cidrs")]
    pub allowed_cidrs: Vec<IpNet>,
    /// Extra names a browser may use for this server, e.g. "tidydrive.lan:8420".
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    /// For example "+00:00". When set, the program refuses to run on a machine whose clock
    /// is in another zone, because the pause window is in the machine's local time.
    pub expected_utc_offset: Option<String>,
    pub root: RootConfig,
    #[serde(default)]
    pub rates: Rates,
    #[serde(default)]
    pub pause: PauseWindow,
    #[serde(default)]
    pub scan: ScanConfig,
    #[serde(default)]
    pub login: LoginConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootConfig {
    pub name: String,
    pub path: PathBuf,
    /// Folders (relative to the root) whose findings are never shown or exported.
    #[serde(default = "default_hidden")]
    pub hidden_prefixes: Vec<String>,
    /// Refuse to scan unless the root is on a read-only mount.
    #[serde(default = "yes")]
    pub require_read_only: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Rates {
    pub office_mb_per_s: f64,
    pub other_mb_per_s: f64,
    pub stats_per_s: f64,
    pub office_start: String,
    pub office_end: String,
    /// Mon, Tue, Wed ...
    pub office_days: Vec<String>,
}

impl Default for Rates {
    fn default() -> Self {
        Rates {
            office_mb_per_s: 20.0,
            other_mb_per_s: 60.0,
            stats_per_s: 2000.0,
            office_start: "09:00".into(),
            office_end: "19:00".into(),
            office_days: ["Mon", "Tue", "Wed", "Thu", "Fri"]
                .map(String::from)
                .to_vec(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PauseWindow {
    pub start: String,
    pub end: String,
}

impl Default for PauseWindow {
    fn default() -> Self {
        PauseWindow {
            start: "00:15".into(),
            end: "07:00".into(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ScanConfig {
    /// Files modified this recently are left for the next scan.
    pub fresh_minutes: u64,
    pub batch_rows: usize,
    pub batch_seconds: f64,
}

impl Default for ScanConfig {
    fn default() -> Self {
        ScanConfig {
            fresh_minutes: 10,
            batch_rows: 1000,
            batch_seconds: 2.0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LoginConfig {
    pub idle_minutes: i64,
    pub max_hours: i64,
    pub max_failures: u32,
    pub lockout_minutes: u64,
}

impl Default for LoginConfig {
    fn default() -> Self {
        LoginConfig {
            idle_minutes: 30,
            max_hours: 12,
            max_failures: 5,
            lockout_minutes: 15,
        }
    }
}

fn yes() -> bool {
    true
}
fn default_bind() -> Vec<SocketAddr> {
    vec!["127.0.0.1:8420".parse().unwrap()]
}
fn default_cidrs() -> Vec<IpNet> {
    ["127.0.0.0/8", "::1/128"]
        .iter()
        .map(|s| s.parse().unwrap())
        .collect()
}
fn default_hidden() -> Vec<String> {
    vec!["Private-configs".into()]
}

fn clock_time(text: &str) -> Result<NaiveTime> {
    NaiveTime::parse_from_str(text, "%H:%M")
        .with_context(|| format!("\"{text}\" is not a time like 09:00"))
}

/// The config with its times and days already understood.
#[derive(Debug, Clone)]
pub struct Schedule {
    pub office_start: NaiveTime,
    pub office_end: NaiveTime,
    pub office_days: Vec<Weekday>,
    pub office_bytes_per_s: f64,
    pub other_bytes_per_s: f64,
    pub stats_per_s: f64,
    pub pause_start: NaiveTime,
    pub pause_end: NaiveTime,
}

fn within(t: NaiveTime, start: NaiveTime, end: NaiveTime) -> bool {
    if start <= end {
        t >= start && t < end
    } else {
        t >= start || t < end
    }
}

impl Schedule {
    pub fn in_pause(&self, now: DateTime<Local>) -> bool {
        within(now.time(), self.pause_start, self.pause_end)
    }

    /// Whole seconds until the pause window ends (0 when not in it).
    pub fn seconds_to_pause_end(&self, now: DateTime<Local>) -> i64 {
        if !self.in_pause(now) {
            return 0;
        }
        let gap = self.pause_end.num_seconds_from_midnight() as i64
            - now.time().num_seconds_from_midnight() as i64;
        if gap >= 0 { gap } else { gap + 86_400 }
    }

    pub fn bytes_per_s(&self, now: DateTime<Local>) -> f64 {
        let office = self.office_days.contains(&now.weekday())
            && within(now.time(), self.office_start, self.office_end);
        if office {
            self.office_bytes_per_s
        } else {
            self.other_bytes_per_s
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read the config file {}", path.display()))?;
        let config: Config = toml::from_str(&text).context("the config file has a mistake")?;
        config.check()?;
        Ok(config)
    }

    fn check(&self) -> Result<()> {
        self.schedule()?;
        if !self.root.path.is_absolute() || !self.data_dir.is_absolute() {
            bail!("root.path and data_dir must be full paths starting with /");
        }
        if self.data_dir.starts_with(&self.root.path) {
            bail!("data_dir must not be inside the scanned root");
        }
        if self.bind.is_empty() {
            bail!("bind needs at least one address");
        }
        for addr in &self.bind {
            let open_to_all = match addr.ip() {
                IpAddr::V4(ip) => ip.is_unspecified(),
                IpAddr::V6(ip) => ip.is_unspecified(),
            };
            if open_to_all {
                bail!("bind must name exact addresses, not 0.0.0.0 or [::]");
            }
        }
        if self.scan.batch_rows == 0 {
            bail!("scan.batch_rows must be at least 1");
        }
        Ok(())
    }

    pub fn schedule(&self) -> Result<Schedule> {
        let rates = &self.rates;
        for rate in [
            rates.office_mb_per_s,
            rates.other_mb_per_s,
            rates.stats_per_s,
        ] {
            if !rate.is_finite() || rate <= 0.0 {
                bail!("every rate must be above zero");
            }
        }
        let mut office_days = Vec::new();
        for day in &rates.office_days {
            office_days.push(
                day.parse::<Weekday>()
                    .map_err(|_| anyhow::anyhow!("\"{day}\" is not a day like Mon"))?,
            );
        }
        Ok(Schedule {
            office_start: clock_time(&rates.office_start)?,
            office_end: clock_time(&rates.office_end)?,
            office_days,
            office_bytes_per_s: rates.office_mb_per_s * 1e6,
            other_bytes_per_s: rates.other_mb_per_s * 1e6,
            stats_per_s: rates.stats_per_s,
            pause_start: clock_time(&self.pause.start)?,
            pause_end: clock_time(&self.pause.end)?,
        })
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("tidydrive.db")
    }

    pub fn export_dir(&self) -> PathBuf {
        self.data_dir.join("exports")
    }

    /// Err with a plain sentence when the machine's clock zone is not the expected one.
    pub fn check_clock_zone(&self) -> Result<()> {
        if let Some(want) = &self.expected_utc_offset {
            let have = Local::now().offset().to_string();
            if &have != want {
                bail!(
                    "the machine's clock is at UTC{have} but the config expects UTC{want}; the pause window would be wrong"
                );
            }
        }
        Ok(())
    }

    /// Makes the data folders, for this user only.
    pub fn prepare_data_dir(&self) -> Result<()> {
        for dir in [self.data_dir.clone(), self.export_dir()] {
            std::fs::create_dir_all(&dir).context("cannot make the data folder")?;
            let mode = std::fs::metadata(&dir)?.permissions().mode() & 0o777;
            if mode != 0o700 {
                std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                    .context("cannot make the data folder private (0700)")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn schedule() -> Schedule {
        let text = "data_dir='/tmp/d'\n[root]\nname='A'\npath='/srv/a'\n";
        toml::from_str::<Config>(text).unwrap().schedule().unwrap()
    }
    fn at(d: u32, h: u32, m: u32, s: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 11, d, h, m, s).unwrap()
    }

    #[test]
    fn pause_window_edges() {
        let s = schedule();
        assert!(!s.in_pause(at(30, 0, 14, 59)));
        assert!(s.in_pause(at(30, 0, 15, 0)));
        assert!(s.in_pause(at(30, 6, 59, 59)));
        assert!(!s.in_pause(at(30, 7, 0, 0)));
        assert_eq!(s.seconds_to_pause_end(at(30, 6, 59, 0)), 60);
    }

    #[test]
    fn pause_window_over_midnight() {
        let mut s = schedule();
        s.pause_start = clock_time("22:00").unwrap();
        s.pause_end = clock_time("06:00").unwrap();
        assert!(s.in_pause(at(30, 23, 0, 0)) && s.in_pause(at(30, 5, 0, 0)));
        assert!(!s.in_pause(at(30, 12, 0, 0)));
        assert_eq!(s.seconds_to_pause_end(at(30, 23, 0, 0)), 7 * 3600);
    }

    #[test]
    fn office_rate_only_on_office_days_and_hours() {
        let s = schedule();
        // 30 Nov 2026 is a Monday, 29 Nov a Sunday, 25 Nov a Wednesday.
        assert_eq!(s.bytes_per_s(at(30, 9, 0, 0)), 20e6);
        assert_eq!(s.bytes_per_s(at(30, 19, 0, 0)), 60e6);
        assert_eq!(s.bytes_per_s(at(29, 12, 0, 0)), 60e6);
        assert_eq!(s.bytes_per_s(at(25, 12, 0, 0)), 20e6);
    }

    #[test]
    fn refuses_open_bind_and_data_inside_root() {
        for extra in ["bind=['0.0.0.0:1']", "bind=['[::]:1']"] {
            let c: Config = toml::from_str(&format!(
                "data_dir='/tmp/d'\n{extra}\n[root]\nname='A'\npath='/srv/a'\n"
            ))
            .unwrap();
            assert!(c.check().is_err());
        }
        let c: Config =
            toml::from_str("data_dir='/srv/a/d'\n[root]\nname='A'\npath='/srv/a'\n").unwrap();
        assert!(c.check().is_err());
    }
}
