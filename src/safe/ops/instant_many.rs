//! Rename many, an instant action (moved out of instant.rs unchanged; code review of group 2,
//! SHOULD 7: files past about 800 lines; group 3 T7).

use super::instant::{
    Done, Rec, after_rename, just_before, names_in, plain, quoted, refused, step_of,
};
use super::plan::Plan;
use super::refs::{self, Found, ToChange, said};
use crate::paths::join;
use crate::paths::last_name;
use crate::places::{Ctx, Open};
use crate::safe::disk::{self};
use crate::safe::{Engine, count, reindex};
use crate::shield::{Shield, parent};
use anyhow::Result;
use rusqlite::Connection;

impl Engine {
    /// Rename many (file 17 section 7): things of one folder, each to its new name, as one
    /// action. Everything is checked again whole under the lock before the first rename
    /// (`many::check`): each thing as the person may change it, every new name free but for
    /// the names of things in the list, a ring refused. Then each is renamed in an order that
    /// never needs a name still taken, never replacing (`disk::rename_new`), no temporary name.
    /// A failure in the middle stops there; what was renamed is written down (`Rec`), so it can
    /// be undone.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn rename_many(
        &self,
        conn: &Connection,
        cx: &Ctx,
        plan: &Plan,
        found: &Found,
        who_name: &str,
        shield: &Shield,
        rec: &mut Rec,
    ) -> Result<(String, String)> {
        if plan.names.len() != found.things.len() || found.things.is_empty() {
            return Err(refused("Each thing needs one name."));
        }
        let news: Vec<Vec<u8>> = plan
            .names
            .iter()
            .map(|h| hex::decode(h).map_err(|_| refused("That name cannot be read.")))
            .collect::<Result<_>>()?;
        let mut checked: Vec<(&Open, ToChange)> = Vec::new();
        for thing in &found.things {
            let tc = refs::open_to_change(self, thing)?;
            self.may_take(conn, cx, shield, thing, &tc)?;
            checked.push((thing, tc));
        }
        let above = parent(&found.things[0].path).to_vec();
        if found
            .things
            .iter()
            .any(|t| parent(&t.path) != above.as_slice())
        {
            return Err(refused(super::plan::MANY_ONE_FOLDER));
        }
        let olds: Vec<Vec<u8>> = checked.iter().map(|(_, tc)| tc.name.clone()).collect();
        let there = names_in(&checked[0].1.parent)?;
        let order = match super::many::check(&there, &olds, &news)? {
            super::many::Order::Go(order) => order,
            super::many::Order::Ring(words) => return Err(refused(words)),
        };
        if found
            .things
            .first()
            .is_some_and(|t| t.place == crate::places::Place::Archive)
        {
            reindex::want(conn, &[(&above, false)])?;
        }
        let mut stopped: Option<String> = None;
        for &i in &order {
            let (thing, tc) = &checked[i];
            let new = &news[i];
            let to = join(&above, new);
            // A test build can play this rename failing (TIDYDRIVE_FAILSTEP=files_rename_many:n).
            if crate::safe::failpoint::fails("files_rename_many") {
                stopped = Some(format!(
                    "{} could not be renamed: a test made it fail",
                    quoted(&tc.name)
                ));
                break;
            }
            crate::safe::failpoint::slow("files_next_thing");
            rec.doing(step_of(&thing.path, &to, &tc.stat))?;
            let hidden = self.hide_first(conn, &thing.place, &thing.path, &to)?;
            let before = just_before(tc);
            let how = disk::rename_new_told(
                &tc.parent,
                &tc.name,
                &tc.parent,
                new,
                "files_rename_many",
                (tc.stat.dev, tc.stat.ino),
            );
            if let Ok(how) = how {
                let (dir, was) = (&tc.parent, &thing.path);
                crate::safe::unsaved::renamed(conn, &thing.place, how, (dir, was), (dir, &to));
            }
            if let Err(e) = how {
                let still = tc.parent.holds(&tc.name, (tc.stat.dev, tc.stat.ino));
                reindex::hide_undone(conn, hidden, still);
                stopped = Some(format!(
                    "{} could not be renamed: {}",
                    quoted(&tc.name),
                    plain(e)
                ));
                break;
            }
            let (st, ctime) = after_rename(&tc.parent, new, &before.unwrap_or(tc.stat));
            // As for a rename: the records follow each one done, then a journal failure is
            // handed on.
            let written = rec.did(Done {
                from: Some(thing.path.clone()),
                to: to.clone(),
                stat: st,
                mount: None,
            });
            self.follows_in(
                conn,
                &thing.place,
                &thing.path,
                &to,
                before.as_ref(),
                ctime,
                rec.step(),
            )?;
            written?;
        }
        if let Some(why) = stopped {
            return Err(refused(why));
        }
        let n = rec.done.len() as i64;
        let pairs: Vec<String> = rec
            .done
            .iter()
            .take(5)
            .map(|d| {
                format!(
                    "{} → {}",
                    quoted(d.from.as_deref().map(last_name).unwrap_or_default()),
                    quoted(last_name(&d.to))
                )
            })
            .collect();
        let more = if n > 5 {
            format!(" and {} more", n - 5)
        } else {
            String::new()
        };
        Ok(match plan.undo_of {
            None => (
                format!(
                    "{who_name} renamed {} in {}: {}{more}.",
                    count(n, "thing", "things"),
                    said(&above),
                    pairs.join(", ")
                ),
                format!("Renamed {}.", count(n, "thing", "things")),
            ),
            Some(_) => (
                format!(
                    "{who_name} undid a rename of {} in {}: {}{more}.",
                    count(n, "thing", "things"),
                    said(&above),
                    pairs.join(", ")
                ),
                format!("{} have their names again.", count(n, "thing", "things")),
            ),
        })
    }
}
