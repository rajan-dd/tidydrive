//! Copy and Merge, the Plans: what a gather or a merge would copy, and the words for it.

use super::*;
use crate::access::Seen;
use crate::scan::owed::Asked;

/// How many folders one refused Plan has looked at again; the next one asks for the rest.
const LOOK_AT: usize = 100;

impl Engine {
    /// Some files are not checked, so this Plan cannot be made: their folders are looked at
    /// again now, without a whole scan (backlog 18, Part E), and the person is told to come back.
    fn look_again<T>(
        &self,
        conn: &Connection,
        who: &Who,
        files: &[Vec<u8>],
        folder: &[u8],
        cannot: &str,
    ) -> Result<T> {
        let dirs: std::collections::BTreeSet<Vec<u8>> =
            files.iter().map(|f| parent_of(f)).collect();
        // Each by itself, never all that is below: so much at once would owe a whole scan.
        let list: Vec<(&[u8], bool)> = (dirs.iter().take(LOOK_AT))
            .map(|d| (d.as_slice(), false))
            .collect();
        let one = files.len() == 1;
        let what_now = match self.ask_check(conn, &who.key(), &list)? {
            Asked::Scan => "A scan is running. Open this again when it has ended.".into(),
            Asked::TooOften => "Open this again in half a minute.".into(),
            _ => format!(
                "TidyDrive checks {} now. Close this and open it again in a minute. {} changed just now can take {} minutes. If this stays, open the folder: the {} listed as not checked yet.",
                if one { "it" } else { "them" },
                if one {
                    "A file that was"
                } else {
                    "Files that were"
                },
                self.config.scan.fresh_minutes + 1,
                if one { "file is" } else { "files are" },
            ),
        };
        refuse(format!(
            "{} in {} {} not checked yet, so {cannot} safely. {what_now}",
            count(files.len() as i64, "file", "files"),
            shown(folder),
            if one { "is" } else { "are" },
        ))
    }

    /// Copies what is not in a Main folder yet, from `dir` into a new folder inside `main_dir`.
    pub fn plan_gather(
        &self,
        conn: &Connection,
        who: &Who,
        dir: i64,
        main_dir: i64,
    ) -> Result<(i64, CopyPlan)> {
        let plan = self.make_gather(conn, who, dir, main_dir)?;
        let id = self.store_copy(conn, who, &plan)?;
        Ok((id, plan))
    }

    /// The Plan of a gather, not kept: `plan_gather` keeps it, and a queued copy is planned
    /// again with it at its turn.
    pub(super) fn make_gather(
        &self,
        conn: &Connection,
        who: &Who,
        dir: i64,
        main_dir: i64,
    ) -> Result<CopyPlan> {
        let root_id = crate::scan::root_id(conn, &self.config)?;
        let mut paths = Paths::default();
        let source = self.folder_path(conn, root_id, dir, &mut paths)?;
        let target = self.folder_path(conn, root_id, main_dir, &mut paths)?;
        // The person's own view, before any words that name a folder (planning AZ): copying
        // reads the folder it copies from (what they are shown, nothing hidden), and writes into
        // the Main folder (`may_write_into`). The web route checks too; the engine does not rely
        // on it.
        let seen = self.seen_of(conn, who)?;
        self.may_read(&seen, &source)?;
        self.may_write_into(&seen, &target)?;
        // A copy the person may not see says nothing and counts for nothing: it is copied, as if
        // it were nowhere else, and the Plan's words say what was looked at.
        let known = |p: &[u8]| seen.inside(p) && !seen.hidden_for_me(p);
        if within(&target, &source) || within(&source, &target) {
            return refuse(
                "One folder is inside the other. Choose a Main folder outside the folder you copy from.",
            );
        }
        let mains = rollup::main_paths(conn)?;
        if !mains.iter().any(|m| within(&target, m)) {
            return refuse(format!(
                "{} is not a Main folder. Copy into a Main folder.",
                shown(&target)
            ));
        }
        if mains
            .iter()
            .filter(|m| !within(m, &source) || known(m))
            .any(|m| within(m, &source) || within(&source, m))
        {
            return refuse(format!(
                "{} is or holds a Main folder, so its files are kept already.",
                shown(&source)
            ));
        }
        let roll = rollup::get(conn, root_id, &mains, &Scope(None))?;
        let done = done_generation(conn, root_id)?;
        let root = self.root()?;
        let source_name = lossy(last_name(&source));
        // The new folder: "From <name>", or "From <name> 2" when that is taken.
        let mut dest = Vec::new();
        for n in 0..100 {
            let name = if n == 0 {
                format!("From {source_name}")
            } else {
                format!("From {source_name} {}", n + 1)
            };
            let p = join(&target, name.as_bytes());
            if !on_disk(&root, &p) && db::dir_at(conn, root_id, &p)?.is_none() {
                dest = p;
                break;
            }
        }
        if dest.is_empty() {
            return refuse("There are too many folders called From … already.");
        }
        let files = files_below(conn, &mut paths, dir, done, &seen)?;
        let in_bin = crate::safe::mirror::in_bin_paths(conn, &self.config.root.path)?;
        let now_ns = self.now().saturating_mul(1_000_000_000);
        let mut plan = CopyPlan {
            kind: "gather".into(),
            source: hex::encode(&source),
            target: hex::encode(&target),
            dest: hex::encode(&dest),
            source_name: source_name.clone(),
            target_name: lossy(last_name(&target)),
            ..Default::default()
        };
        plan.source_sig = signature(&files, &in_bin);
        let mut unread = Vec::new();
        let mut covered: HashMap<i64, bool> = HashMap::new();
        let mut taken: HashSet<i64> = HashSet::new();
        for f in &files {
            if in_bin.contains(&f.path) {
                continue;
            }
            plan.source_files += 1;
            if f.size == 0 {
                plan.empty += 1;
                continue;
            }
            if !f.ok {
                unread.push(f.path.clone());
                continue;
            }
            // Another name of this very file in a Main folder: it is there already (file 15 F9).
            if other_names(conn, &mut paths, f.id)?.iter().any(|(d, p)| {
                roll.main_index(*d).is_some()
                    && !within(p, &source)
                    && !in_bin.contains(p)
                    && known(p)
            }) {
                plan.already += 1;
                continue;
            }
            if let Some(g) = f.group {
                let have = match covered.get(&g) {
                    Some(c) => *c,
                    None => {
                        let mut c = false;
                        for (mdir, m) in members(conn, &mut paths, g, f.id)? {
                            if within(&m, &source) || in_bin.contains(&m) || !known(&m) {
                                continue;
                            }
                            if roll.main_index(mdir).is_some() {
                                c = true;
                                break;
                            }
                        }
                        covered.insert(g, c);
                        c
                    }
                };
                if have {
                    plan.already += 1;
                    continue;
                }
                // The same content twice in this folder: one copy is enough.
                if !taken.insert(g) {
                    plan.already += 1;
                    continue;
                }
            }
            let rel = &f.path[source.len() + 1..];
            if last_name(&f.path).starts_with(b".") {
                plan.hidden += 1;
            }
            if f.mtime_ns > now_ns - RECENT_NS {
                plan.recent.push(lossy(&f.path));
            }
            plan.bytes += f.size;
            plan.items.push(Item {
                from: hex::encode(&f.path),
                to: hex::encode(join(&dest, rel)),
                size: f.size,
                mtime_ns: f.mtime_ns,
                hash: f.hash.as_ref().map(hex::encode),
                renamed: false,
            });
        }
        if !unread.is_empty() {
            let cannot = match unread.len() {
                1 => "it cannot be copied",
                _ => "they cannot be copied",
            };
            return self.look_again(conn, who, &unread, &source, cannot);
        }
        if plan.items.is_empty() {
            return refuse(format!(
                "Every file in {} is in a Main folder already. Nothing needs copying: it can go to the Safe Bin as a whole copy.",
                shown(&source)
            ));
        }
        plan.free = disk::free_bytes(
            &root
                .open_names(&split(&join(&target, b"x")).0)
                .map_err(|e| anyhow!("cannot open {}: {e}", shown(&target)))?,
        )
        .unwrap_or(0);
        let n = plan.items.len() as i64;
        plan.button = format!(
            "Copy {} into {}",
            count(n, "file", "files"),
            plan.target_name
        );
        plan.lines = vec![
            format!(
                "{} ({}) from {} {} no copy in a Main folder {}. {} copied into {}, in the same {} as now.",
                count(n, "file", "files"),
                size_words(plan.bytes),
                shown(&source),
                if n == 1 { "has" } else { "have" },
                if seen.sees_everything() {
                    "yet"
                } else {
                    "that you can see"
                },
                if n == 1 { "It is" } else { "They are" },
                shown(&dest),
                if n == 1 { "folder" } else { "folders" }
            ),
            format!(
                "{} in a Main folder already and {} not copied again.",
                count(plan.already, "file is", "files are"),
                if plan.already == 1 { "is" } else { "are" }
            ),
            "Nothing is moved or deleted. Each copy is read back and checked against the original before the next one starts.".into(),
            "Modified dates, owner and permissions are kept. Hidden files are copied like any other.".into(),
        ];
        if plan.empty > 0 {
            plan.lines.push(format!(
                "{} where {}: {} nothing.",
                count(plan.empty, "empty file stays", "empty files stay"),
                if plan.empty == 1 { "it is" } else { "they are" },
                if plan.empty == 1 {
                    "it holds"
                } else {
                    "they hold"
                }
            ));
        }
        // Ruling S(ii) (security review of group 2, SHOULD 6): copies out of a hidden folder are
        // in sight of family and viewers where they arrive, and the Plan says so; a folder that
        // is or holds a hidden one never goes to the Safe Bin in one step (HIDDEN_HELD_BIN), so
        // that is not promised.
        if copy_out_of_hidden(conn, &source, &target)? {
            plan.lines.push(
                "Family and viewers will see the copies there: they leave a folder hidden by a setting."
                    .into(),
            );
            plan.lines.push(format!(
                "Afterwards TidyDrive scans again. {} itself stays where it is: a folder hidden by a setting, or one that holds such a folder, does not go to the Safe Bin.",
                shown(&source)
            ));
        } else {
            plan.lines.push(format!(
                "Afterwards TidyDrive scans again. Then {} is a whole copy and can go to the Safe Bin in one step, through its own Plan.",
                shown(&source)
            ));
        }
        self.space_line(&mut plan);
        Ok(plan)
    }

    pub(super) fn space_line(&self, plan: &mut CopyPlan) {
        if plan.free < plan.bytes + KEEP_FREE {
            plan.lines.push(format!(
                "Space: {} free, {} to copy. On ZFS the copies share the disk blocks of the originals when the pool allows it; if not, the copy stops before the disk fills, and nothing is lost.",
                size_words(plan.free),
                size_words(plan.bytes)
            ));
        } else {
            plan.lines.push(format!(
                "Space: {} to copy, {} free. Where ZFS allows it the copies share the disk blocks of the originals and take almost no space.",
                size_words(plan.bytes),
                size_words(plan.free)
            ));
        }
    }

    /// Joins `other_dir` into `keep_dir`: what the folder that stays lacks is copied in, then the
    /// other folder goes to the Safe Bin, then the folder that stays may get `new_name`.
    pub fn plan_merge(
        &self,
        conn: &Connection,
        who: &Who,
        keep_dir: i64,
        other_dir: i64,
        new_name: Option<&str>,
        retention_days: i64,
    ) -> Result<(i64, CopyPlan)> {
        let plan = self.make_merge(conn, who, keep_dir, other_dir, new_name, retention_days)?;
        let id = self.store_copy(conn, who, &plan)?;
        Ok((id, plan))
    }

    /// The Plan of a merge, not kept: `plan_merge` keeps it, and a queued merge is planned
    /// again with it at its turn.
    pub(super) fn make_merge(
        &self,
        conn: &Connection,
        who: &Who,
        keep_dir: i64,
        other_dir: i64,
        new_name: Option<&str>,
        retention_days: i64,
    ) -> Result<CopyPlan> {
        if !crate::safe::manifest::CHOICES.contains(&retention_days) {
            return refuse(
                "Keep in the Safe Bin for 30, 90, 180 or 365 days, or until you delete it.",
            );
        }
        let root_id = crate::scan::root_id(conn, &self.config)?;
        let mut paths = Paths::default();
        let keep = self.folder_path(conn, root_id, keep_dir, &mut paths)?;
        let other = self.folder_path(conn, root_id, other_dir, &mut paths)?;
        if keep_dir == other_dir {
            return refuse("Choose two different folders.");
        }
        // The person's own view, before any words that name a folder (planning AZ): the folder
        // that stays is written into (and renamed, with a new name); the other goes to the Safe
        // Bin, so it must be one they may change: never the top of their own folders, never
        // shared, nothing hidden in either.
        let seen = self.seen_of(conn, who)?;
        let keep_name = lossy(last_name(&keep));
        let final_name = renamed_to(new_name, &keep_name);
        let crossing = self.merge_crossing(conn, &seen, &keep, &other, final_name)?;
        if within(&keep, &other) || within(&other, &keep) {
            return refuse("One folder is inside the other, so they cannot be merged.");
        }
        let shield = Shield::load(conn, &self.config.root)?;
        for p in [&keep, &other] {
            if shield.whole_folder(p).stays() {
                return refuse(format!(
                    "{} is protected or left alone, so it is not merged.",
                    shown(p)
                ));
            }
        }
        let protected: Vec<Vec<u8>> = conn
            .prepare("SELECT path FROM protect_marks")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if let Some(p) = protected.iter().find(|p| within(p, &other)) {
            return refuse(format!(
                "{} inside {} is protected, so that folder cannot go to the Safe Bin. Keep it as the folder that stays, or take the protection away first.",
                shown(p),
                shown(&other)
            ));
        }
        let mains = rollup::main_paths(conn)?;
        if mains.iter().any(|m| within(m, &other) || within(&other, m)) {
            return refuse(format!(
                "{} is or holds a Main folder. Keep it as the folder that stays.",
                shown(&other)
            ));
        }
        let other_name = lossy(last_name(&other));
        let root = self.root()?;
        if let Some(n) = final_name {
            check_new_name(n)?;
            let place = join(&parent_of(&keep), n.as_bytes());
            // The other folder's own name is free once it is in the Safe Bin.
            if place != other && on_disk(&root, &place) {
                return refuse(format!(
                    "{} is there already. Choose another name.",
                    shown(&place)
                ));
            }
            self.name_not_in_settings(conn, who, &place, &other)?;
        }
        let done = done_generation(conn, root_id)?;
        let in_bin = crate::safe::mirror::in_bin_paths(conn, &self.config.root.path)?;
        let keep_files = files_below(conn, &mut paths, keep_dir, done, &seen)?;
        let other_files = files_below(conn, &mut paths, other_dir, done, &seen)?;
        let mut plan = CopyPlan {
            kind: "merge".into(),
            source: hex::encode(&other),
            target: hex::encode(&keep),
            dest: hex::encode(&keep),
            new_name: final_name.map(str::to_string),
            retention_days,
            source_name: other_name.clone(),
            target_name: keep_name.clone(),
            ..Default::default()
        };
        plan.source_sig = signature(&other_files, &in_bin);
        plan.names = vec![keep_name.clone()];
        // The other folder's name is offered only when it may be taken.
        let offered = join(&parent_of(&keep), last_name(&other));
        match self.name_not_in_settings(conn, who, &offered, &other) {
            Ok(()) => plan.names.push(other_name.clone()),
            Err(e) if e.is::<Refusal>() => {}
            Err(e) => return Err(e),
        }
        if let Some(c) = combined_name(&keep_name, &other_name) {
            plan.names.push(c);
        }
        let mut unread = Vec::new();
        let mut in_keep: HashMap<i64, bool> = HashMap::new();
        let mut taken: HashSet<i64> = HashSet::new();
        let mut planned: HashSet<Vec<u8>> = HashSet::new();
        let now_ns = self.now().saturating_mul(1_000_000_000);
        for f in &keep_files {
            if !in_bin.contains(&f.path) {
                plan.target_files += 1;
                if f.mtime_ns > now_ns - RECENT_NS {
                    plan.recent.push(lossy(&f.path));
                }
            }
        }
        for f in &other_files {
            if in_bin.contains(&f.path) {
                continue;
            }
            plan.source_files += 1;
            if f.mtime_ns > now_ns - RECENT_NS {
                plan.recent.push(lossy(&f.path));
            }
            if f.mtime_ns > now_ns - DAY_NS {
                plan.fresh += 1;
            }
            if f.size > 0 && !f.ok {
                unread.push(f.path.clone());
                continue;
            }
            let rel = &f.path[other.len() + 1..];
            if f.size == 0 {
                // An empty file keeps its name in the folder that stays, when the name is free.
                plan.empty += 1;
                let to = join(&keep, rel);
                if !on_disk(&root, &to) && planned.insert(to.clone()) {
                    plan.items.push(Item {
                        from: hex::encode(&f.path),
                        to: hex::encode(&to),
                        size: 0,
                        mtime_ns: f.mtime_ns,
                        hash: None,
                        renamed: false,
                    });
                }
                continue;
            }
            // Another name of this very file in the folder that stays: it is there already, so
            // nothing is copied for it; its name goes to the Safe Bin with the folder (file 15 F5).
            if other_names(conn, &mut paths, f.id)?
                .iter()
                .any(|(_, p)| within(p, &keep) && !in_bin.contains(p))
            {
                plan.already += 1;
                continue;
            }
            if let Some(g) = f.group {
                let have = match in_keep.get(&g) {
                    Some(c) => *c,
                    None => {
                        let c = members(conn, &mut paths, g, f.id)?
                            .iter()
                            .any(|(_, m)| within(m, &keep) && !in_bin.contains(m));
                        in_keep.insert(g, c);
                        c
                    }
                };
                if have || !taken.insert(g) {
                    plan.already += 1;
                    plan.twins += i64::from(!have);
                    continue;
                }
            }
            let mut to = join(&keep, rel);
            let mut renamed = false;
            let mut n = 0;
            while on_disk(&root, &to) || planned.contains(&to) {
                renamed = true;
                to = join(&parent_of(&to), &other_name_for(rel, &other_name, n));
                n += 1;
                if n > 50 {
                    return refuse(format!(
                        "No free name for {} in {}.",
                        lossy(rel),
                        shown(&keep)
                    ));
                }
            }
            planned.insert(to.clone());
            if renamed {
                plan.renamed
                    .push(format!("{} → {}", lossy(&f.path), lossy(&to)));
            }
            if last_name(&f.path).starts_with(b".") {
                plan.hidden += 1;
            }
            plan.bytes += f.size;
            plan.items.push(Item {
                from: hex::encode(&f.path),
                to: hex::encode(&to),
                size: f.size,
                mtime_ns: f.mtime_ns,
                hash: f.hash.as_ref().map(hex::encode),
                renamed,
            });
        }
        if !unread.is_empty() {
            return self.look_again(conn, who, &unread, &other, "the folders cannot be merged");
        }
        if plan.source_files == 0 {
            return refuse(format!(
                "{} holds no files. There is nothing to merge.",
                shown(&other)
            ));
        }
        let stay_why;
        (plan.stay, stay_why) = self.files_that_stay(
            conn,
            &seen,
            &mut paths,
            &shield,
            &in_bin,
            &keep,
            &other_files,
        )?;
        plan.free = disk::free_bytes(
            &root
                .open_names(&split(&join(&keep, b"x")).0)
                .map_err(|e| anyhow!("cannot open {}: {e}", shown(&keep)))?,
        )
        .unwrap_or(0);
        let copied = plan.items.iter().filter(|i| i.size > 0).count() as i64;
        let after = plan.target_files + plan.items.len() as i64;
        plan.lines.push(format!(
            "{} stays. {} it lacks ({}) {} copied into it, in the same {} as in {}.",
            shown(&keep),
            count(copied, "file", "files"),
            size_words(plan.bytes),
            if copied == 1 { "is" } else { "are" },
            if copied == 1 { "folder" } else { "folders" },
            other_name
        ));
        if plan.already > plan.twins {
            plan.lines.push(format!(
                "{} in both already, matched by content wherever {}; {} is kept, in {}.",
                count(plan.already - plan.twins, "file is", "files are"),
                if plan.already - plan.twins == 1 {
                    "it is"
                } else {
                    "they are"
                },
                if plan.already - plan.twins == 1 {
                    "one"
                } else {
                    "one of each"
                },
                keep_name
            ));
        }
        if plan.twins > 0 {
            plan.lines.push(format!(
                "{} the same content as another file in {other_name}, so that content is copied once.",
                count(plan.twins, "file has", "files have"),
            ));
        }
        if !plan.renamed.is_empty() {
            plan.lines.push(format!(
                "{} the same name as a different file in {}, so both are kept; the copy gets \"(from {other_name})\" in its name.",
                count(plan.renamed.len() as i64, "file has", "files have"),
                keep_name
            ));
        }
        plan.lines.push(format!(
            "Then {} goes to the Safe Bin {}, with its own folder layout: the layout of {} wins.",
            shown(&other),
            crate::safe::manifest::retention_word(retention_days),
            keep_name
        ));
        if let Some(why) = stay_why {
            plan.lines.push(format!(
                "{} of {other_name} {} there and {} not go to the Safe Bin; the content is in {} too. The first reason: {why}",
                count(plan.stay, "file", "files"),
                if plan.stay == 1 { "stays" } else { "stay" },
                if plan.stay == 1 { "does" } else { "do" },
                final_name.unwrap_or(&keep_name)
            ));
        }
        plan.lines.push(format!(
            "Empty folders and empty files left in {other_name} go to the Safe Bin too, with the rest of it, so Undo merge and Put back bring them back."
        ));
        plan.lines.push(format!(
            "Before: {} {} and {} {}. After: {} {}, none missing.",
            keep_name,
            count(plan.target_files, "file", "files"),
            other_name,
            count(plan.source_files, "file", "files"),
            final_name.unwrap_or(&keep_name),
            count(after, "file", "files")
        ));
        if let Some(n) = final_name {
            plan.lines.push(format!(
                "Last, {keep_name} is renamed to {n}. Marks, protection and History follow the new name. Apps, shortcuts, sync and backup jobs that use the old name must be pointed at the new one."
            ));
            // The owner's new name into or out of a hidden folder: the lines of a plain rename.
            if crossing.leaves_hidden {
                plan.lines
                    .push(crate::safe::ops::guard::LEAVES_HIDDEN.into());
            }
            if crossing.enters_hidden {
                plan.lines
                    .push(crate::safe::ops::guard::ENTERS_HIDDEN.into());
            }
        }
        plan.lines.push("Each copy is checked against the original by content. Modified dates, owner and permissions are kept. Hidden files count like any other; empty folders are not copied.".into());
        self.space_line(&mut plan);
        let shared: Vec<Vec<u8>> = rollup::shared_folders(conn)?
            .into_iter()
            .map(|s| s.trim_matches('/').as_bytes().to_vec())
            .collect();
        let earlier: i64 = conn.query_row(
            "SELECT count(*) FROM history WHERE kind IN ('moved','merged') AND who=?1 AND coalesce(json_extract(detail,'$.undo'),0)=0",
            [who.name(self.owner())],
            |r| r.get(0),
        )?;
        let (first, many, in_shared) = (
            earlier < 3,
            plan.source_files > crate::safe::folder::TYPED_FILES,
            shared.iter().any(|s| within(&other, s) || within(&keep, s)),
        );
        plan.typed = first || many || in_shared;
        plan.typed_why = crate::safe::folder::typed_why(first, many, in_shared);
        plan.button = format!(
            "Merge {other_name} into {}",
            final_name.unwrap_or(&keep_name)
        );
        Ok(plan)
    }

    /// The files of the folder that goes which the Safe Bin step will leave where they are, by its
    /// own rules (`whole_copy`): how many, and why the first one stays (MERGE-6).
    #[allow(clippy::too_many_arguments)]
    fn files_that_stay(
        &self,
        conn: &Connection,
        seen: &Seen,
        paths: &mut Paths,
        shield: &Shield,
        in_bin: &HashSet<Vec<u8>>,
        keep: &[u8],
        files: &[FileRow],
    ) -> Result<(i64, Option<String>)> {
        let held = |f: &FileRow| shield.file(&f.path, f.hash.as_deref()).stays();
        let here = |f: &&FileRow| f.size > 0 && !in_bin.contains(&f.path);
        let chosen: HashSet<String> = (files.iter().filter(here))
            .filter(|f| !held(f))
            .map(|f| hex::encode(&f.path))
            .collect();
        let (mut stay, mut first) = (0, None);
        for f in files.iter().filter(here) {
            let why = if held(f) {
                Some(format!("{} is protected, so it stays.", lossy(&f.path)))
            } else if f.nlink > 1
                // A name in the folder that stays: this one goes (file 15 F5).
                && !(other_names(conn, paths, f.id)?.iter())
                    .any(|(_, p)| within(p, keep) && !in_bin.contains(p))
            {
                let thing = crate::safe::plan::Thing {
                    path: hex::encode(&f.path),
                    kind: "file".into(),
                    size: f.size,
                    mtime_ns: f.mtime_ns,
                    dev: f.dev,
                    ino: f.ino,
                    files: 1,
                    bytes: f.size,
                    role: "extra".into(),
                };
                let none = HashSet::new();
                crate::safe::plan::stays_whole(conn, paths, seen, in_bin, &none, &chosen, &thing)?
            } else {
                None
            };
            if why.is_some() {
                stay += 1;
                first = first.or(why);
            }
        }
        Ok((stay, first))
    }

    pub(super) fn store_copy(&self, conn: &Connection, who: &Who, plan: &CopyPlan) -> Result<i64> {
        conn.execute(
            "DELETE FROM copy_jobs WHERE state='planned' AND expires<?1",
            [self.now()],
        )?;
        conn.execute(
            "INSERT INTO copy_jobs(kind,who,state,plan,created,expires) VALUES(?1,?2,'planned',?3,?4,?5)",
            params![
                plan.kind,
                serde_json::to_string(&save_who(who, self.owner()))?,
                serde_json::to_string(plan)?,
                self.now(),
                self.now() + PLAN_LIFE
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }
}

/// The other names of the file `id` (the same device and inode) that the last scan read well:
/// their folders and paths. None for a file with one name.
fn other_names(conn: &Connection, paths: &mut Paths, id: i64) -> Result<Vec<(i64, Vec<u8>)>> {
    let rows: Vec<(i64, Vec<u8>)> = conn
        .prepare_cached(
            "SELECT o.dir_id,o.name FROM files f CROSS JOIN files o ON o.dev=f.dev AND o.ino=f.ino
              WHERE f.id=?1 AND f.nlink>1 AND o.id<>f.id AND o.status='ok'",
        )?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for (d, n) in rows {
        out.push((d, paths.bytes(conn, d, Some(&n))?));
    }
    Ok(out)
}
