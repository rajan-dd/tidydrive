//! The Safe Bin from the server's console, for the owner: list, put back (also without the
//! index), finish after a stop, remove what is due, and clean up with the same Plan and the
//! same confirm as the pages.

use super::back::{Target, all_batches};
use super::plan::Ask;
use super::{Engine, Refusal, Who, clock, count, lossy, manifest, size_words};
use crate::config::Config;
use anyhow::{Context, Result, bail};
use std::process::ExitCode;

pub const USAGE: &str = "Usage:
  tidydrive safebin list|line|check|recover|purge-due|put-back-all [--config FILE]
  tidydrive safebin put-back BATCH [ITEM] [--config FILE]
  tidydrive clean-up sure|probably|groups G,G|members G:I,G:I|only file:ID|only folder:ID
                     [--days 30|90|180|365|never] [--confirm \"Move N files to the Safe Bin\"] [--config FILE]
  tidydrive add-family NAME FOLDER [FOLDER...] [--config FILE]   (the password comes on standard input)
  tidydrive add-viewer NAME [FOLDER...] [--config FILE]   (looks only; no folder = sees everything; password on standard input)";

fn engine(config: &Config) -> Engine {
    Engine::new(config, clock::from_env())
}

fn say_refusal(e: anyhow::Error) -> Result<ExitCode> {
    match e.downcast::<Refusal>() {
        Ok(r) => {
            println!("REFUSED: {}", r.text);
            Ok(ExitCode::from(3))
        }
        Err(e) => Err(e),
    }
}

pub fn safebin(config: &Config, args: &[String]) -> Result<ExitCode> {
    config.prepare_data_dir()?;
    let engine = engine(config);
    let verb = args.first().map(String::as_str).unwrap_or("");
    let result: Result<()> = (|| {
        match verb {
            "recover" => {
                for line in engine.recover()? {
                    println!("{line}");
                }
                println!("recover: done");
            }
            "line" => {
                let l = engine.safety_line()?;
                println!("{}", l.text);
                println!(
                    "items {} files {} bytes {} only-copies {} held {} counted-on-disk {} {}",
                    l.items,
                    l.files,
                    l.bytes,
                    l.only_copies,
                    l.held,
                    l.on_disk_items,
                    l.on_disk_files
                );
            }
            "list" => {
                let root = engine.root()?;
                let Some(bin) = engine.bin(&root, false)? else {
                    println!("The Safe Bin is empty.");
                    return Ok(());
                };
                for bd in all_batches(&bin)? {
                    println!(
                        "batch {} ({})",
                        bd.batch.id,
                        super::back::batch_state(&bd.batch)
                    );
                    for s in bd.batch.items.values() {
                        println!(
                            "  {} {} {} {}{}",
                            s.item.n,
                            s.state.word(),
                            s.item.kind,
                            lossy(&s.item.path_bytes()).escape_default(),
                            s.held
                                .as_ref()
                                .map(|h| format!(" HELD: {h}"))
                                .unwrap_or_default()
                        );
                    }
                }
            }
            "put-back" => {
                let batch = args.get(1).context(USAGE)?;
                let out = match args.get(2) {
                    Some(n) => engine.put_back(
                        &Who::Owner,
                        Target::Item(batch, n.parse().context("the item is a number")?),
                    )?,
                    None => engine.put_back(&Who::Owner, Target::Batch(batch))?,
                };
                println!("{}", out.text);
                for line in &out.not_back {
                    println!("  {line}");
                }
            }
            "put-back-all" => {
                engine.recover()?;
                let root = engine.root()?;
                let Some(bin) = engine.bin(&root, false)? else {
                    println!("The Safe Bin is empty.");
                    return Ok(());
                };
                let mut files = 0;
                let mut left = 0;
                for bd in all_batches(&bin)? {
                    if bd
                        .batch
                        .items
                        .values()
                        .all(|s| s.state != manifest::State::Moved)
                    {
                        continue;
                    }
                    let out = engine.put_back(&Who::Owner, Target::Batch(&bd.batch.id))?;
                    files += out.files;
                    for line in &out.not_back {
                        if !line.contains("already")
                            && !line.contains("never moved")
                            && !line.contains("for good")
                        {
                            left += 1;
                            println!("  {line}");
                        }
                    }
                }
                println!(
                    "Put back {}; {} stayed in the Safe Bin.",
                    count(files, "file", "files"),
                    count(left, "item", "items")
                );
            }
            "check" => {
                // For the owner and the rehearsal: History unbroken, nothing half done, and the
                // records agree with a count on the disk.
                let mut bad = Vec::new();
                let (lines, check) = engine.history.read_all()?;
                bad.extend(check.problems);
                let root = engine.root()?;
                if let Some(bin) = engine.bin(&root, false)? {
                    for bd in all_batches(&bin)? {
                        for s in bd.batch.items.values() {
                            if matches!(
                                s.state,
                                manifest::State::Moving
                                    | manifest::State::PuttingBack
                                    | manifest::State::Purging
                                    | manifest::State::Planned
                            ) {
                                bad.push(format!(
                                    "{} item {} is half done ({})",
                                    bd.batch.id,
                                    s.item.n,
                                    s.state.word()
                                ));
                            }
                        }
                        if bd.batch.bad_lines > 0 {
                            bad.push(format!("{} has unreadable manifest lines", bd.batch.id));
                        }
                    }
                }
                let l = engine.safety_line()?;
                if l.items != l.on_disk_items || l.files != l.on_disk_files {
                    bad.push(format!(
                        "the records say {} items ({} files), the disk has {} ({})",
                        l.items, l.files, l.on_disk_items, l.on_disk_files
                    ));
                }
                println!(
                    "History: {} lines. Safe Bin: {} items, {} files.",
                    lines.len(),
                    l.items,
                    l.files
                );
                for b in &bad {
                    println!("PROBLEM: {b}");
                }
                if !bad.is_empty() {
                    return Err(Refusal::new(format!("{} problems", bad.len())).into());
                }
                println!("check: ok");
            }
            "purge-due" => {
                let out = engine.purge_due()?;
                println!(
                    "announced {} removed {} ({}) held {}{}",
                    out.announced,
                    out.purged,
                    size_words(out.bytes),
                    out.held,
                    match out.later {
                        0 => String::new(),
                        n => format!(", {n} due that cannot be checked now"),
                    }
                );
            }
            _ => bail!("{USAGE}"),
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(e) => say_refusal(e),
    }
}

pub fn clean_up(config: &Config, args: &[String]) -> Result<ExitCode> {
    config.prepare_data_dir()?;
    let engine = engine(config);
    let mut days = config.safety.default_retention_days;
    let mut confirm: Option<String> = None;
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--days" => {
                let d = it.next().context(USAGE)?;
                days = if d == "never" {
                    manifest::NEVER
                } else {
                    d.parse().context("--days is a number or never")?
                };
            }
            "--confirm" => confirm = Some(it.next().context(USAGE)?.clone()),
            _ => rest.push(a.clone()),
        }
    }
    let ask = match rest.first().map(String::as_str) {
        Some("sure") => Ask::Sure,
        Some("probably") => Ask::Probably,
        Some("members") => {
            let list = rest.get(1).context(USAGE)?;
            let mut members = Vec::new();
            for pair in list.split(',') {
                let (g, i) = pair.split_once(':').context("members look like 12:345")?;
                members.push((g.parse()?, i.parse()?));
            }
            Ask::Members { members }
        }
        Some("groups") => {
            let list = rest.get(1).context(USAGE)?;
            let groups = list
                .split(',')
                .map(str::parse)
                .collect::<Result<Vec<i64>, _>>()
                .context("groups look like 12,13,14")?;
            Ask::Groups { groups }
        }
        Some("only") => {
            let (kind, id) = rest
                .get(1)
                .context(USAGE)?
                .split_once(':')
                .context("only file:ID or only folder:ID")?;
            Ask::OnlyCopy {
                item_kind: kind.into(),
                item: id.parse()?,
            }
        }
        _ => bail!("{USAGE}"),
    };
    let conn = engine
        .healthy_db()
        .context("the index is damaged; nothing can be moved")?;
    let plan = match engine.plan(&conn, &Who::Owner, &ask, days) {
        Ok(p) => p,
        Err(e) => return say_refusal(e),
    };
    println!("{}", plan.text);
    for why in plan.body.left_out.iter().take(20) {
        println!("  left out: {why}");
    }
    for note in &plan.body.notes {
        println!("  {note}");
    }
    let Some(confirm) = confirm else {
        println!(
            "Nothing was moved. To move, run again with: --confirm \"{}\"",
            plan.body.button
        );
        return Ok(ExitCode::SUCCESS);
    };
    if confirm != plan.body.button {
        println!(
            "REFUSED: the confirm text must be exactly \"{}\". Nothing was moved.",
            plan.body.button
        );
        return Ok(ExitCode::from(3));
    }
    match engine.run(&conn, &Who::Owner, &plan.id, &confirm) {
        Ok(out) => {
            println!("{}", out.text);
            if let Some(b) = &out.batch {
                println!("batch {b}");
            }
            for why in out.skipped.iter().take(50) {
                println!("  {why}");
            }
            Ok(if out.stopped.is_some() {
                ExitCode::from(4)
            } else {
                ExitCode::SUCCESS
            })
        }
        Err(e) => say_refusal(e),
    }
}

pub fn add_family(config: &Config, args: &[String]) -> Result<ExitCode> {
    add_person(config, args, crate::auth::Role::Family)
}

/// A person who can look at everything (or at the folders named) and change nothing.
pub fn add_viewer(config: &Config, args: &[String]) -> Result<ExitCode> {
    add_person(config, args, crate::auth::Role::Viewer)
}

fn add_person(config: &Config, args: &[String], role: crate::auth::Role) -> Result<ExitCode> {
    let (name, folders) = args.split_first().context(USAGE)?;
    let family = role == crate::auth::Role::Family;
    if (family && folders.is_empty()) || name.trim().is_empty() || name.chars().count() > 40 {
        bail!("{USAGE}");
    }
    for f in folders {
        if f.starts_with('/') || f.split('/').any(|p| p == "..") || f.trim_matches('/').is_empty() {
            bail!("each folder is a path below the root, like Kids/Asha");
        }
    }
    let mut password = String::new();
    std::io::stdin().read_line(&mut password)?;
    let password = password.trim_end_matches(['\r', '\n']);
    config.prepare_data_dir()?;
    let conn = crate::db::create(&config.db_path())?;
    crate::auth::set_person(&conn, name.trim(), role, folders, Some(password))?;
    let what = if folders.is_empty() {
        "everything".to_string()
    } else {
        folders.join(", ")
    };
    if family {
        println!("{} can log in now, for {what}.", name.trim());
    } else {
        println!(
            "{} can log in now and look at {what}. Nothing can be changed.",
            name.trim()
        );
    }
    Ok(ExitCode::SUCCESS)
}
