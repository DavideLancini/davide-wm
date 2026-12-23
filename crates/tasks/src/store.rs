//! The files. In the data directory:
//!
//! - `lists`: one line per list, `id<TAB>name`, in the order shown;
//! - `<id>/<uid>.ics`: a task of the list `id`, a VTODO (see `ics`);
//! - `trash/<uid>.ics`: a deleted task, with the list it was in;
//! - `changes`: what was done to which task (no texts), one line each, for
//!   settling conflicts with a sync source;
//! - `log`: what the app did (no texts).
//!
//! Every file is written whole to a temporary name, synced and renamed, so a
//! crash leaves the old file or the new one. A file that cannot be read is
//! renamed `*.bad`, never deleted. Folders are 0700, files 0600.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::date;
use crate::ics;
use crate::model::Task;

const TRASH: &str = "trash";
/// The `changes` journal is moved aside when it passes this size.
const CHANGES_MAX: u64 = 256 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct List {
    pub id: String,
    pub name: String,
}

#[derive(Default)]
pub struct Loaded {
    pub lists: Vec<List>,
    pub tasks: Vec<Task>,
    pub trash: Vec<Task>,
    /// Files that could not be read, now `*.bad`.
    pub bad: Vec<String>,
}

pub struct Store {
    root: PathBuf,
}

fn mkdir(p: &Path) -> io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(p)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let tmp = dir.join(format!(".{}.tmp", path.file_name().map_or_else(|| "x".into(), |n| n.to_string_lossy().into_owned())));
    let mut f = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(&tmp, path)?;
    File::open(dir)?.sync_all()
}

/// A file name for a uid: what a remote gives may hold slashes.
pub fn file_name(uid: &str) -> String {
    let mut s: String = uid.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_@".contains(&b) || b == b'.' { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    if s.starts_with('.') {
        s = format!("%2E{}", &s[1..]);
    }
    format!("{s}.ics")
}

fn append(path: &Path, line: &str) {
    if fs::metadata(path).is_ok_and(|m| m.len() > CHANGES_MAX) {
        if let Err(e) = fs::rename(path, path.with_extension("1")) {
            log::warn!(target: "tasks", "change journal not rotated: {e} ({e:?})");
        }
    }
    match OpenOptions::new().append(true).create(true).mode(0o600).open(path) {
        Ok(mut f) => {
            if let Err(e) = f.write_all(line.as_bytes()) {
                log::warn!(target: "tasks", "change journal write failed: {e} ({e:?})");
            }
        }
        Err(e) => log::warn!(target: "tasks", "change journal not opened: {e} ({e:?})"),
    }
}

/// A leftover file that should be gone; a failure other than "not there" is
/// worth a line (the task would come back at the next start).
fn remove_leftover(path: &Path, what: &str) {
    if let Err(e) = fs::remove_file(path) {
        if e.kind() != io::ErrorKind::NotFound {
            log::warn!(target: "tasks", "{what}: {} not removed: {e} ({e:?})", path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()));
        }
    }
}

/// A list's id for its name: lowercase letters and digits, unique among `taken`.
pub fn slug(name: &str, taken: &[List]) -> String {
    let mut s = String::new();
    for c in name.to_lowercase().chars() {
        let c = match c {
            'à' | 'á' => 'a',
            'è' | 'é' => 'e',
            'ì' | 'í' => 'i',
            'ò' | 'ó' => 'o',
            'ù' | 'ú' => 'u',
            c => c,
        };
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else if !s.ends_with('-') {
            s.push('-');
        }
    }
    let base = s.trim_matches('-').to_string();
    let base = if base.is_empty() || base == TRASH { "lista".to_string() } else { base };
    let mut id = base.clone();
    let mut n = 2;
    while taken.iter().any(|l| l.id == id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

impl Store {
    pub fn open(root: &Path) -> io::Result<Store> {
        mkdir(root)?;
        mkdir(&root.join(TRASH))?;
        Ok(Store { root: root.to_path_buf() })
    }

    fn lists_path(&self) -> PathBuf {
        self.root.join("lists")
    }

    pub fn save_lists(&self, lists: &[List]) -> io::Result<()> {
        let text: String = lists.iter().map(|l| format!("{}\t{}\n", l.id, l.name.replace(['\t', '\n'], " "))).collect();
        write_atomic(&self.lists_path(), text.as_bytes())
    }

    fn read_dir(&self, dir: &Path, list: Option<&str>, out: &mut Vec<Task>, bad: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') && name.ends_with(".tmp") {
                let _ = fs::remove_file(&path);
                continue;
            }
            if !name.ends_with(".ics") || name.starts_with('.') {
                continue;
            }
            match fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| ics::parse(&t)) {
                Ok(mut t) => {
                    if let Some(l) = list {
                        t.list = l.to_string();
                    }
                    out.push(t);
                }
                Err(e) => {
                    if let Err(r) = fs::rename(&path, path.with_extension("ics.bad")) {
                        log::error!(target: "tasks", "unreadable file {name} not set aside: {r} ({r:?})");
                    }
                    log::warn!(target: "tasks", "unreadable task file {name}: {e}");
                    bad.push(format!("{name}: {e}"));
                }
            }
        }
    }

    /// Everything on disk; the lists file is made, with a first list, if it
    /// is not there, and folders that hold tasks but are not in it are added.
    pub fn load(&self) -> io::Result<Loaded> {
        let mut out = Loaded::default();
        if let Ok(text) = fs::read_to_string(self.lists_path()) {
            out.lists = text.lines().filter_map(|l| l.split_once('\t')).map(|(id, name)| List { id: id.to_string(), name: name.to_string() }).collect();
        }
        let mut dirs: Vec<String> = fs::read_dir(&self.root)?.flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| !n.starts_with('.') && n != TRASH).collect();
        dirs.sort();
        let mut changed = false;
        for d in dirs {
            if !out.lists.iter().any(|l| l.id == d) {
                out.lists.push(List { name: d.clone(), id: d });
                changed = true;
            }
        }
        if out.lists.is_empty() {
            out.lists.push(List { id: "attivita".into(), name: "Attività".into() });
            changed = true;
        }
        if changed {
            self.save_lists(&out.lists)?;
        }
        for l in &out.lists {
            self.read_dir(&self.root.join(&l.id), Some(&l.id), &mut out.tasks, &mut out.bad);
        }
        self.read_dir(&self.root.join(TRASH), None, &mut out.trash, &mut out.bad);
        for t in &mut out.trash {
            if !out.lists.iter().any(|l| l.id == t.list) {
                t.list = out.lists[0].id.clone();
            }
        }
        out.tasks.sort_by_key(|t| (t.order, t.created));
        Ok(out)
    }

    fn task_path(&self, list: &str, uid: &str) -> PathBuf {
        self.root.join(list).join(file_name(uid))
    }

    pub fn save_task(&self, t: &Task) -> io::Result<()> {
        mkdir(&self.root.join(&t.list))?;
        write_atomic(&self.task_path(&t.list, &t.uid), ics::write(t).as_bytes())
    }

    /// Writes the task in its list, then takes it from the list it was in.
    pub fn move_task(&self, t: &Task, from: &str) -> io::Result<()> {
        self.save_task(t)?;
        if from != t.list {
            remove_leftover(&self.task_path(from, &t.uid), "move");
        }
        Ok(())
    }

    /// The task goes to the trash (`t.deleted` is set) and leaves its list.
    pub fn trash_task(&self, t: &Task) -> io::Result<()> {
        write_atomic(&self.root.join(TRASH).join(file_name(&t.uid)), ics::write(t).as_bytes())?;
        remove_leftover(&self.task_path(&t.list, &t.uid), "trash");
        Ok(())
    }

    /// Writes the task back into its list and empties its place in the trash.
    pub fn restore_task(&self, t: &Task) -> io::Result<()> {
        self.save_task(t)?;
        remove_leftover(&self.root.join(TRASH).join(file_name(&t.uid)), "restore");
        Ok(())
    }

    pub fn purge_task(&self, uid: &str) -> io::Result<()> {
        match fs::remove_file(self.root.join(TRASH).join(file_name(uid))) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    pub fn remove_list(&self, id: &str) {
        let _ = fs::remove_dir(self.root.join(id));
    }

    /// `op` done to a task of `list`; the text of the task is not written.
    pub fn change(&self, op: &str, uid: &str, list: &str) {
        append(&self.root.join("changes"), &format!("{}\t{op}\t{uid}\t{list}\n", date::now()));
    }

    /// A line in the journal (`journalctl -t davide-tasks`); no texts.
    pub fn log(&self, line: &str) {
        log::info!(target: "tasks", "{line}");
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::date::{Date, Due};
    use std::os::unix::fs::PermissionsExt;

    /// A directory of a test's own, empty.
    pub fn temp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("tasks-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    pub fn task(uid: &str, list: &str, title: &str) -> Task {
        Task { uid: uid.into(), list: list.into(), title: title.into(), created: 1_780_000_000, modified: 1_780_000_000, ..Default::default() }
    }

    #[test]
    fn a_first_start_makes_a_list_and_private_folders() {
        let root = temp("first");
        let s = Store::open(&root).unwrap();
        let l = s.load().unwrap();
        assert_eq!(l.lists, vec![List { id: "attivita".into(), name: "Attività".into() }]);
        assert_eq!(fs::metadata(&root).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::read_to_string(root.join("lists")).unwrap(), "attivita\tAttività\n");
        assert_eq!(fs::metadata(root.join("lists")).unwrap().permissions().mode() & 0o777, 0o600);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tasks_are_files_in_the_folder_of_their_list_and_come_back() {
        let root = temp("files");
        let s = Store::open(&root).unwrap();
        s.load().unwrap();
        let mut t = task("u1", "attivita", "Pane");
        t.due = Some(Due { date: Date::ymd(2026, 12, 20).unwrap(), time: None });
        s.save_task(&t).unwrap();
        let path = root.join("attivita/u1.ics");
        assert!(fs::read_to_string(&path).unwrap().contains("SUMMARY:Pane"));
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let l = s.load().unwrap();
        assert_eq!(l.tasks, vec![t.clone()]);
        // A move to another list leaves one file.
        s.save_lists(&[l.lists[0].clone(), List { id: "casa".into(), name: "Casa".into() }]).unwrap();
        let mut moved = t.clone();
        moved.list = "casa".into();
        s.move_task(&moved, "attivita").unwrap();
        assert!(!path.exists() && root.join("casa/u1.ics").exists());
        assert_eq!(s.load().unwrap().tasks[0].list, "casa");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_trash_keeps_the_task_and_its_list() {
        let root = temp("trash");
        let s = Store::open(&root).unwrap();
        s.load().unwrap();
        let mut t = task("u1", "attivita", "Pane");
        s.save_task(&t).unwrap();
        t.deleted = Some(1_780_000_500);
        s.trash_task(&t).unwrap();
        let l = s.load().unwrap();
        assert!(l.tasks.is_empty() && l.trash.len() == 1);
        assert_eq!((l.trash[0].list.as_str(), l.trash[0].deleted), ("attivita", Some(1_780_000_500)));
        t.deleted = None;
        s.restore_task(&t).unwrap();
        let l = s.load().unwrap();
        assert!(l.trash.is_empty() && l.tasks.len() == 1);
        t.deleted = Some(5);
        s.trash_task(&t).unwrap();
        s.purge_task("u1").unwrap();
        s.purge_task("u1").unwrap();
        assert!(s.load().unwrap().trash.is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_unreadable_file_is_set_aside_not_lost() {
        let root = temp("bad");
        let s = Store::open(&root).unwrap();
        s.load().unwrap();
        s.save_task(&task("ok", "attivita", "Buona")).unwrap();
        fs::write(root.join("attivita/broken.ics"), "garbage that is not a calendar").unwrap();
        fs::write(root.join("attivita/.ok.ics.tmp"), "half a write").unwrap();
        let l = s.load().unwrap();
        assert_eq!(l.tasks.len(), 1);
        assert_eq!(l.bad.len(), 1);
        assert!(root.join("attivita/broken.ics.bad").exists() && !root.join("attivita/broken.ics").exists());
        assert!(!root.join("attivita/.ok.ics.tmp").exists(), "a temporary left by a crash is cleaned");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_folder_dropped_in_becomes_a_list() {
        let root = temp("dropped");
        let s = Store::open(&root).unwrap();
        s.load().unwrap();
        fs::create_dir(root.join("lavoro")).unwrap();
        fs::write(root.join("lavoro/x.ics"), ics::write(&task("x", "", "Da fuori"))).unwrap();
        let l = s.load().unwrap();
        assert_eq!(l.lists.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), vec!["attivita", "lavoro"]);
        assert_eq!(l.tasks[0].list, "lavoro");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn file_names_and_list_ids_are_safe() {
        assert_eq!(file_name("abc-1@x.y"), "abc-1@x.y.ics");
        assert_eq!(file_name("../etc/passwd"), "%2E.%2Fetc%2Fpasswd.ics");
        assert_eq!(file_name("a b"), "a%20b.ics");
        let taken = vec![List { id: "casa".into(), name: String::new() }];
        assert_eq!(slug("Casa", &taken), "casa-2");
        assert_eq!(slug("Più città!", &[]), "piu-citta");
        assert_eq!(slug("???", &[]), "lista");
        assert_eq!(slug("Trash", &[]), "lista");
    }

    #[test]
    fn the_change_journal_holds_no_texts_and_is_rotated() {
        let root = temp("journal");
        let s = Store::open(&root).unwrap();
        s.change("add", "u1", "attivita");
        assert!(fs::read_to_string(root.join("changes")).unwrap().ends_with("\tadd\tu1\tattivita\n"));
        fs::write(root.join("changes"), vec![b'x'; (CHANGES_MAX + 1) as usize]).unwrap();
        s.change("del", "u2", "attivita");
        assert!(root.join("changes.1").exists() && fs::read_to_string(root.join("changes")).unwrap().ends_with("\tdel\tu2\tattivita\n"));
        fs::remove_dir_all(root).unwrap();
    }
}
