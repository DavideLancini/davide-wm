//! Sync with a source of tasks (Google Tasks, a CalDAV server, Todoist...),
//! behind `Remote`: a source only lists, reads, writes and deletes; the
//! rules of the merge are here, once, and tested with a source in memory.
//!
//! Each task keeps, per source, its id there and the etag it had when last
//! synced (`Task::links`). A task is changed here if it was modified after the
//! last sync, changed there if its etag is not the one kept. Changed on one
//! side only: the change goes to the other. On both: the later modification
//! wins (the source's own time against ours), and the sync counts a
//! conflict. Deleted here (in the trash): deleted there. Deleted there: goes
//! to the trash here, unless it was changed here since. A new task goes over,
//! in the list of the same name (made if it is missing).
//!
//! What a source cannot hold (`lossy`) is kept from the local task when the
//! remote one is taken, so that a Google Task edited on a phone keeps its
//! priority here.

use std::collections::HashSet;

use crate::model::{Link, Task};
use crate::store::{slug, List};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Priority,
    Tags,
    Repeat,
    Remind,
    /// The time of day of the due date (Google Tasks keeps only the day).
    DueTime,
}

pub struct RemoteList {
    pub id: String,
    pub name: String,
}

/// A task as the source has it.
pub struct Pulled {
    pub link: Link,
    /// The remote id of its parent task.
    pub parent: Option<String>,
    pub task: Task,
}

pub trait Remote: Send {
    /// "google", "caldav": what `Link::source` holds.
    fn source(&self) -> &str;
    fn lossy(&self) -> &[Field];
    fn lists(&mut self) -> Result<Vec<RemoteList>, String>;
    fn create_list(&mut self, name: &str) -> Result<RemoteList, String>;
    /// Every task of the list, done ones too.
    fn pull(&mut self, list: &str) -> Result<Vec<Pulled>, String>;
    /// Makes the task there (`link` is `None`) or replaces it; gives its new
    /// link. `parent` is the link of its parent task there.
    fn push(&mut self, list: &str, task: &Task, parent: Option<&Link>, link: Option<&Link>) -> Result<Link, String>;
    /// Deletes it there; one that is gone already is not an error.
    fn remove(&mut self, list: &str, link: &Link) -> Result<(), String>;
}

#[derive(Default)]
pub struct Data {
    pub lists: Vec<List>,
    pub tasks: Vec<Task>,
    pub trash: Vec<Task>,
}

/// What a sync did, for the caller to write down.
#[derive(Default, Debug, PartialEq)]
pub struct Report {
    pub pulled: usize,
    pub pushed: usize,
    pub conflicts: usize,
    /// Uids of tasks to write again, and of trashed ones to write again.
    pub touched: Vec<String>,
    pub touched_trash: Vec<String>,
    /// Tasks that went to the trash here.
    pub trashed: Vec<String>,
    pub lists_changed: bool,
}

fn keep_lossy(mut new: Task, old: &Task, lossy: &[Field]) -> Task {
    for f in lossy {
        match f {
            Field::Priority => new.priority = old.priority,
            Field::Tags => new.tags = old.tags.clone(),
            Field::Repeat => new.repeat = old.repeat,
            Field::Remind => new.remind = old.remind,
            Field::DueTime => {
                if let (Some(n), Some(o)) = (new.due.as_mut(), old.due) {
                    if n.date == o.date {
                        n.time = o.time;
                    }
                }
            }
        }
    }
    new
}

/// One sync with `remote`; `last` is when the previous one ended (0 for
/// none), `now` is the clock.
pub fn run(remote: &mut dyn Remote, data: &mut Data, last: i64, now: i64) -> Result<Report, String> {
    let src = remote.source().to_string();
    let lossy = remote.lossy().to_vec();
    let mut rep = Report::default();
    let mut rlists = remote.lists()?;
    for l in &data.lists {
        if !rlists.iter().any(|r| r.name == l.name) {
            rlists.push(remote.create_list(&l.name)?);
        }
    }
    for r in &rlists {
        if !data.lists.iter().any(|l| l.name == r.name) {
            data.lists.push(List { id: slug(&r.name, &data.lists), name: r.name.clone() });
            rep.lists_changed = true;
        }
    }
    for rl in rlists {
        let list = data.lists.iter().find(|l| l.name == rl.name).map(|l| l.id.clone()).unwrap_or_default();
        let mut pulled = remote.pull(&rl.id)?;

        let mut removed: HashSet<String> = HashSet::new();
        for t in data.trash.iter_mut().filter(|t| t.list == list) {
            if let Some(l) = t.link(&src).cloned() {
                remote.remove(&rl.id, &l)?;
                removed.insert(l.id);
                t.links.retain(|x| x.source != src);
                rep.touched_trash.push(t.uid.clone());
                rep.pushed += 1;
            }
        }

        pulled.retain(|p| !removed.contains(&p.link.id));
        let seen: HashSet<String> = pulled.iter().map(|p| p.link.id.clone()).collect();
        let mut to_push: HashSet<String> = HashSet::new();
        for p in &pulled {
            let at = data.tasks.iter().position(|t| t.link(&src).is_some_and(|l| l.id == p.link.id));
            let Some(i) = at else {
                let mut t = p.task.clone();
                (t.list, t.links, t.parent) = (list.clone(), vec![p.link.clone()], None);
                rep.touched.push(t.uid.clone());
                data.tasks.push(t);
                rep.pulled += 1;
                continue;
            };
            let old = data.tasks[i].clone();
            let kept = old.link(&src).cloned().unwrap_or_else(|| p.link.clone());
            let (theirs_new, ours_new) = (kept.etag != p.link.etag, old.modified > last);
            if theirs_new && ours_new {
                rep.conflicts += 1;
            }
            if theirs_new && (!ours_new || p.task.modified >= old.modified) {
                let mut t = keep_lossy(p.task.clone(), &old, &lossy);
                (t.uid, t.list, t.order, t.created, t.extra, t.parent) = (old.uid.clone(), list.clone(), old.order, old.created, old.extra.clone(), old.parent.clone());
                t.links = old.links.iter().filter(|l| l.source != src).cloned().chain([p.link.clone()]).collect();
                rep.touched.push(t.uid.clone());
                data.tasks[i] = t;
                rep.pulled += 1;
            } else if ours_new {
                if let Some(l) = data.tasks[i].links.iter_mut().find(|l| l.source == src) {
                    l.etag = p.link.etag.clone();
                }
                to_push.insert(old.uid);
            }
        }
        for p in &pulled {
            if let Some(parent) = p.parent.as_deref().and_then(|rid| data.tasks.iter().find(|t| t.link(&src).is_some_and(|l| l.id == rid)).map(|t| t.uid.clone())) {
                if let Some(t) = data.tasks.iter_mut().find(|t| t.link(&src).is_some_and(|l| l.id == p.link.id)) {
                    if t.parent.as_deref() != Some(parent.as_str()) && rep.touched.contains(&t.uid) {
                        t.parent = Some(parent);
                    }
                }
            }
        }

        // Parents first: a subtask needs its parent's link.
        let mut order: Vec<usize> = (0..data.tasks.len()).filter(|&i| data.tasks[i].list == list).collect();
        order.sort_by_key(|&i| data.tasks[i].parent.is_some());
        for i in order {
            let t = data.tasks[i].clone();
            let link = t.link(&src).cloned();
            let gone = link.as_ref().is_some_and(|l| !seen.contains(l.id.as_str()));
            let push = match (&link, gone) {
                (None, _) => true,
                (Some(_), true) if t.modified <= last => {
                    let task = &mut data.tasks[i];
                    task.deleted = Some(now);
                    task.links.retain(|l| l.source != src);
                    rep.trashed.push(t.uid);
                    continue;
                }
                (Some(_), true) => true,
                (Some(_), false) => to_push.contains(&t.uid),
            };
            if !push {
                continue;
            }
            let parent = t.parent.as_ref().and_then(|p| data.tasks.iter().find(|x| &x.uid == p)).and_then(|p| p.link(&src)).cloned();
            let new = remote.push(&rl.id, &t, parent.as_ref(), link.as_ref().filter(|_| !gone))?;
            let task = &mut data.tasks[i];
            task.links.retain(|l| l.source != src);
            task.links.push(new);
            rep.touched.push(task.uid.clone());
            rep.pushed += 1;
        }
    }
    let gone: Vec<Task> = data.tasks.iter().filter(|t| t.deleted.is_some()).cloned().collect();
    data.tasks.retain(|t| t.deleted.is_none());
    data.trash.extend(gone);
    rep.touched.sort();
    rep.touched.dedup();
    rep.touched.retain(|u| !rep.trashed.contains(u));
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Priority;
    use crate::store::tests::task;

    /// A source in memory: etags count up with each write.
    #[derive(Default)]
    struct Fake {
        lists: Vec<(String, String)>,
        /// (list, id, etag, parent id, task)
        items: Vec<(String, String, u32, Option<String>, Task)>,
        writes: usize,
        next: u32,
        lossy: Vec<Field>,
    }

    impl Fake {
        fn edit(&mut self, id: &str, f: impl Fn(&mut Task), at: i64) {
            let it = self.items.iter_mut().find(|i| i.1 == id).unwrap();
            f(&mut it.4);
            it.4.modified = at;
            it.2 += 1;
        }
    }

    impl Remote for Fake {
        fn source(&self) -> &str {
            "fake"
        }
        fn lossy(&self) -> &[Field] {
            &self.lossy
        }
        fn lists(&mut self) -> Result<Vec<RemoteList>, String> {
            Ok(self.lists.iter().map(|(id, name)| RemoteList { id: id.clone(), name: name.clone() }).collect())
        }
        fn create_list(&mut self, name: &str) -> Result<RemoteList, String> {
            self.lists.push((format!("L{}", self.lists.len()), name.to_string()));
            let (id, name) = self.lists.last().unwrap().clone();
            Ok(RemoteList { id, name })
        }
        fn pull(&mut self, list: &str) -> Result<Vec<Pulled>, String> {
            Ok(self.items.iter().filter(|i| i.0 == list).map(|(_, id, etag, parent, t)| Pulled { link: Link { source: "fake".into(), id: id.clone(), etag: etag.to_string() }, parent: parent.clone(), task: Task { uid: format!("r-{id}"), ..t.clone() } }).collect())
        }
        fn push(&mut self, list: &str, task: &Task, parent: Option<&Link>, link: Option<&Link>) -> Result<Link, String> {
            self.writes += 1;
            self.next += 1;
            let id = link.map_or_else(|| format!("id{}", self.next), |l| l.id.clone());
            self.items.retain(|i| i.1 != id);
            self.items.push((list.into(), id.clone(), self.next, parent.map(|p| p.id.clone()), task.clone()));
            Ok(Link { source: "fake".into(), id, etag: self.next.to_string() })
        }
        fn remove(&mut self, _: &str, link: &Link) -> Result<(), String> {
            self.writes += 1;
            self.items.retain(|i| i.1 != link.id);
            Ok(())
        }
    }

    fn data() -> Data {
        Data { lists: vec![List { id: "attivita".into(), name: "Attività".into() }], ..Default::default() }
    }

    fn at(t: &mut Task, n: i64) {
        t.modified = n;
    }

    /// A task the source has had since long before the syncs.
    fn old(title: &str) -> Task {
        Task { modified: 50, ..task("x", "", title) }
    }

    #[test]
    fn the_first_sync_brings_both_sides_together() {
        let mut d = data();
        let mut a = task("a", "attivita", "Locale");
        at(&mut a, 100);
        d.tasks.push(a);
        let mut f = Fake { lists: vec![("L0".into(), "Attività".into()), ("L1".into(), "Casa".into())], ..Default::default() };
        f.items.push(("L0".into(), "r1".into(), 1, None, old("Remota")));
        f.items.push(("L1".into(), "r2".into(), 1, None, old("In casa")));
        let rep = run(&mut f, &mut d, 0, 1000).unwrap();
        assert_eq!((rep.pulled, rep.pushed, rep.lists_changed), (2, 1, true));
        assert_eq!(d.tasks.len(), 3);
        assert!(d.lists.iter().any(|l| l.id == "casa"));
        assert_eq!(d.tasks.iter().find(|t| t.title == "In casa").unwrap().list, "casa");
        assert!(d.tasks.iter().all(|t| t.link("fake").is_some()));
        assert_eq!(f.items.len(), 3);
        let again = run(&mut f, &mut d, 1000, 2000).unwrap();
        assert_eq!((again.pulled, again.pushed, again.conflicts, f.writes), (0, 0, 0, 1), "nothing changed: nothing moves");
    }

    #[test]
    fn a_change_on_one_side_goes_to_the_other() {
        let mut d = data();
        let mut f = Fake { lists: vec![("L0".into(), "Attività".into())], lossy: vec![Field::Priority], ..Default::default() };
        let mut a = task("a", "attivita", "Uno");
        a.priority = Priority::High;
        at(&mut a, 100);
        d.tasks.push(a);
        run(&mut f, &mut d, 0, 1000).unwrap();
        let writes = f.writes;
        // Edited here.
        d.tasks[0].title = "Uno bis".into();
        d.tasks[0].modified = 1500;
        let rep = run(&mut f, &mut d, 1000, 2000).unwrap();
        assert_eq!((rep.pushed, rep.pulled, f.writes), (1, 0, writes + 1));
        assert_eq!(f.items[0].4.title, "Uno bis");
        // Edited there: taken, but the priority the source cannot hold stays.
        f.edit("id1", |t| t.title = "Uno ter".into(), 2500);
        f.items[0].4.priority = Priority::None;
        let rep = run(&mut f, &mut d, 2000, 3000).unwrap();
        assert_eq!((rep.pulled, rep.pushed), (1, 0));
        assert_eq!((d.tasks[0].title.as_str(), d.tasks[0].priority, d.tasks[0].uid.as_str()), ("Uno ter", Priority::High, "a"));
        assert_eq!(d.tasks[0].link("fake").unwrap().etag, f.items[0].2.to_string());
    }

    #[test]
    fn on_both_sides_the_later_edit_wins() {
        for (ours, theirs, winner) in [(3500, 3200, "ours"), (3200, 3500, "theirs")] {
            let mut d = data();
            let mut f = Fake { lists: vec![("L0".into(), "Attività".into())], ..Default::default() };
            let mut a = task("a", "attivita", "base");
            at(&mut a, 100);
            d.tasks.push(a);
            run(&mut f, &mut d, 0, 1000).unwrap();
            d.tasks[0].title = "ours".into();
            d.tasks[0].modified = ours;
            f.edit("id1", |t| t.title = "theirs".into(), theirs);
            let rep = run(&mut f, &mut d, 3000, 4000).unwrap();
            assert_eq!(rep.conflicts, 1);
            assert_eq!(d.tasks[0].title, winner);
            assert_eq!(f.items[0].4.title, if winner == "ours" { "ours" } else { "theirs" }, "both sides end alike");
        }
    }

    #[test]
    fn deletions_go_both_ways_and_a_changed_task_is_not_lost() {
        let mut d = data();
        let mut f = Fake { lists: vec![("L0".into(), "Attività".into())], ..Default::default() };
        for (u, n) in [("a", "A"), ("b", "B"), ("c", "C")] {
            let mut t = task(u, "attivita", n);
            at(&mut t, 100);
            d.tasks.push(t);
        }
        run(&mut f, &mut d, 0, 1000).unwrap();
        // A is deleted here, B there; C is deleted there but changed here.
        let mut a = d.tasks.remove(0);
        a.deleted = Some(1500);
        d.trash.push(a);
        f.items.retain(|i| i.4.title != "B" && i.4.title != "C");
        d.tasks.iter_mut().find(|t| t.title == "C").unwrap().modified = 1600;
        let rep = run(&mut f, &mut d, 1000, 2000).unwrap();
        assert_eq!(f.items.iter().map(|i| i.4.title.as_str()).collect::<Vec<_>>(), vec!["C"], "A went, C came back as a new task");
        assert_eq!(rep.trashed.len(), 1);
        assert_eq!(d.tasks.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), vec!["C"]);
        assert_eq!(d.trash.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), vec!["A", "B"]);
        assert!(d.trash.iter().all(|t| t.link("fake").is_none()));
    }

    #[test]
    fn subtasks_follow_their_parents_both_ways() {
        let mut d = data();
        let mut f = Fake { lists: vec![("L0".into(), "Attività".into())], ..Default::default() };
        let mut p = task("p", "attivita", "Padre");
        let mut c = task("c", "attivita", "Figlio");
        c.parent = Some("p".into());
        (p.order, c.order) = (2, 1);
        d.tasks.push(c);
        d.tasks.push(p);
        run(&mut f, &mut d, 0, 1000).unwrap();
        let parent_id = f.items.iter().find(|i| i.4.title == "Padre").unwrap().1.clone();
        assert_eq!(f.items.iter().find(|i| i.4.title == "Figlio").unwrap().3.as_deref(), Some(parent_id.as_str()), "pushed after its parent, with its link");
        let mut other = data();
        run(&mut f, &mut other, 0, 1000).unwrap();
        let child = other.tasks.iter().find(|t| t.title == "Figlio").unwrap();
        let father = other.tasks.iter().find(|t| t.title == "Padre").unwrap();
        assert_eq!(child.parent.as_deref(), Some(father.uid.as_str()));
    }
}
