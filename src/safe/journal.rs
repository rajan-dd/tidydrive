//! The journal of a Copy or Merge job: `copies/<id>.log` in the data folder, one JSON line for
//! each step, each on the disk (fsynced) before the step it tells of. After a stop it says how
//! far the job got and which part-files are its own.

use super::disk::{self, Folder};
use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub struct Journal {
    dir: PathBuf,
}

impl Journal {
    /// The journals of Copy and Merge jobs.
    pub fn copies(data_dir: &Path) -> Journal {
        Journal {
            dir: data_dir.join("copies"),
        }
    }

    /// The journals of file jobs (`safe::ops`).
    pub fn jobs(data_dir: &Path) -> Journal {
        Journal {
            dir: data_dir.join("jobs"),
        }
    }

    fn path(&self, id: i64) -> PathBuf {
        self.dir.join(format!("{id}.log"))
    }

    /// Adds `line` with the time `at`, on the disk before this returns.
    pub fn add(&self, id: i64, line: Value, at: i64) -> Result<()> {
        std::fs::create_dir_all(&self.dir).context("cannot make the copy journal folder")?;
        let folder = Folder::open_path(&self.dir)
            .map_err(|e| anyhow!("cannot open the copy journal: {e}"))?;
        let mut line = line;
        line["at"] = json!(at);
        disk::append_line(
            &folder,
            format!("{id}.log").as_bytes(),
            &serde_json::to_vec(&line)?,
        )
        .map_err(|e| anyhow!("cannot write the copy journal: {e}"))
    }

    /// The last line, when it can be read.
    pub fn last(&self, id: i64) -> Option<Value> {
        let text = std::fs::read_to_string(self.path(id)).ok()?;
        serde_json::from_str(text.lines().last()?).ok()
    }

    /// Every line that can be read, in order. A journal that cannot be read gives none.
    pub fn lines(&self, id: i64) -> Vec<Value> {
        let Ok(text) = std::fs::read_to_string(self.path(id)) else {
            return Vec::new();
        };
        text.lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect()
    }
}
