//! The notes folder: reading it (with a cache, so that a scan only reads what
//! changed), and the writes, each one a temporary file, an fsync and a rename:
//! a crash or a full disk leaves the old file, never half of a new one.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use crate::model::{clean_notebook, hash, slug, stem, Note};

/// Where deleted notes go, inside the folder so that a synced folder shares
/// the trash too.
pub const TRASH: &str = ".trash";
const EXTENSIONS: [&str; 3] = ["md", "markdown", "txt"];
/// Files bigger than this are not notes.
const MAX_SIZE: u64 = 4 << 20;
const MAX_DEPTH: usize = 8;

/// What a scan found.
#[derive(Default)]
pub struct Scan {
    /// Pinned first, then the most recently changed.
    pub notes: Vec<Arc<Note>>,
    /// The trash's notes, paths relative to the trash.
    pub trash: Vec<Arc<Note>>,
    /// Every folder, empty ones too.
    pub books: Vec<String>,
}

pub struct Store {
    root: PathBuf,
    /// (mtime seconds, nanoseconds, size) of each file as last read.
    cache: HashMap<PathBuf, ((i64, i64, u64), Arc<Note>)>,
}

impl Store {
    pub fn open(root: PathBuf) -> io::Result<Store> {
        fs::create_dir_all(&root)?;
        Ok(Store { root, cache: HashMap::new() })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn scan(&mut self) -> Scan {
        let mut seen = HashMap::new();
        let mut scan = Scan::default();
        let root = self.root.clone();
        self.walk(&root, "", false, 0, &mut seen, &mut scan.notes, Some(&mut scan.books));
        self.walk(&root.join(TRASH), "", true, 0, &mut seen, &mut scan.trash, None);
        self.cache = seen;
        scan.notes.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.modified.cmp(&a.modified)).then(a.path.cmp(&b.path)));
        scan.trash.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.path.cmp(&b.path)));
        scan.books.sort();
        scan
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(&self, dir: &Path, rel: &str, trash: bool, depth: usize, seen: &mut HashMap<PathBuf, ((i64, i64, u64), Arc<Note>)>, notes: &mut Vec<Arc<Note>>, mut books: Option<&mut Vec<String>>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let path = e.path();
            let Ok(md) = fs::metadata(&path) else { continue };
            let rel = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if md.is_dir() {
                if depth < MAX_DEPTH {
                    if let Some(b) = books.as_deref_mut() {
                        b.push(rel.clone());
                    }
                    self.walk(&path, &rel, trash, depth + 1, seen, notes, books.as_deref_mut());
                }
                continue;
            }
            let ext = path.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
            if !md.is_file() || md.len() > MAX_SIZE || !EXTENSIONS.contains(&ext.as_str()) {
                continue;
            }
            let stamp = (md.mtime(), md.mtime_nsec(), md.len());
            let note = match self.cache.get(&path) {
                Some((s, n)) if *s == stamp && n.path == rel => n.clone(),
                _ => {
                    let Some(raw) = fs::read(&path).ok().and_then(|b| String::from_utf8(b).ok()) else { continue };
                    let created = md.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(md.mtime(), |d| d.as_secs() as i64);
                    Arc::new(Note::parse(&rel, &raw, created.min(md.mtime()), md.mtime()))
                }
            };
            seen.insert(path, (stamp, note.clone()));
            notes.push(note);
        }
    }
}

/// A relative path that stays inside the folder and out of hidden places.
fn safe(rel: &str) -> bool {
    !rel.is_empty() && rel.split('/').all(|p| !p.is_empty() && !p.starts_with('.') && p != "..")
}

fn counter() -> u32 {
    static N: AtomicU32 = AtomicU32::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

/// Writes `data` to `path` through a temporary file in the same folder.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let tmp = dir.join(format!(".notes-{}-{}.tmp", std::process::id(), counter()));
    let result = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        if let Ok(md) = fs::metadata(path) {
            fs::set_permissions(&tmp, md.permissions())?;
        }
        fs::rename(&tmp, path)?;
        fs::File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// `dir/stem.ext`, or `dir/stem 2.ext` and so on while the name is taken
/// (by a file other than `except`).
fn unique(dir: &Path, stem: &str, ext: &str, except: Option<&Path>) -> PathBuf {
    let mut n = 1;
    loop {
        let name = if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} {n}.{ext}") };
        let p = dir.join(name);
        if !p.exists() || except == Some(p.as_path()) {
            return p;
        }
        n += 1;
    }
}

/// `Foo 2` as `Foo`.
fn strip_number(stem: &str) -> &str {
    match stem.rsplit_once(' ') {
        Some((head, n)) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => head,
        _ => stem,
    }
}

fn rel_of(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().into_owned()
}

fn ext_of(p: &Path) -> String {
    p.extension().map_or_else(|| "md".into(), |e| e.to_string_lossy().into_owned())
}

/// What a save did.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    /// Where the text is now (the file may have been renamed after its title).
    pub path: String,
    /// Of the text written: the base of the next save.
    pub hash: u64,
    /// The file had changed under the editor: the text went to a file of its
    /// own at `path`, next to the other, which stays as it is.
    pub conflict: bool,
}

/// Saves `text` as the note at `path`, or as a new note in `notebook`.
/// `base` is the hash of the file the text was made from; if the file is not
/// that any more, both versions are kept. A note whose file name followed its
/// title follows it again.
pub fn save(root: &Path, path: Option<&str>, notebook: &str, text: &str, base: Option<u64>) -> io::Result<Saved> {
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidInput, m.to_string());
    let new_hash = hash(text.as_bytes());
    let title = Note::parse("", text, 0, 0).title;
    let wanted = slug(&title);
    let create = |notebook: &str| -> io::Result<Saved> {
        let nb = clean_notebook(notebook).ok_or_else(|| bad("bad notebook"))?;
        let dir = root.join(&nb);
        fs::create_dir_all(&dir)?;
        let target = unique(&dir, &wanted, "md", None);
        write_atomic(&target, text.as_bytes())?;
        Ok(Saved { path: rel_of(root, &target), hash: new_hash, conflict: false })
    };
    let Some(path) = path else { return create(notebook) };
    if !safe(path) {
        return Err(bad("bad path"));
    }
    let full = root.join(path);
    let disk = match fs::read(&full) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return create(path.rsplit_once('/').map_or("", |(d, _)| d)),
        Err(e) => return Err(e),
    };
    let dir = full.parent().unwrap_or(root);
    let disk_hash = hash(&disk);
    if disk_hash == new_hash {
        return Ok(Saved { path: path.to_string(), hash: new_hash, conflict: false });
    }
    if base.is_some_and(|b| b != disk_hash) {
        let name = format!("{} (conflitto)", stem(path));
        let target = unique(dir, &name, "md", None);
        write_atomic(&target, text.as_bytes())?;
        return Ok(Saved { path: rel_of(root, &target), hash: new_hash, conflict: true });
    }
    write_atomic(&full, text.as_bytes())?;
    let cur = stem(path);
    let old_title = Note::parse(path, &String::from_utf8_lossy(&disk), 0, 0).title;
    let followed = cur == slug(&old_title) || strip_number(&cur) == slug(&old_title);
    let mut now = full.clone();
    if followed && strip_number(&cur) != wanted {
        let target = unique(dir, &wanted, &ext_of(&full), Some(&full));
        if target != full {
            fs::rename(&full, &target)?;
            fs::File::open(dir)?.sync_all()?;
            now = target;
        }
    }
    Ok(Saved { path: rel_of(root, &now), hash: new_hash, conflict: false })
}

fn move_to(from: &Path, dir: &Path, stem: &str, ext: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let to = unique(dir, stem, ext, None);
    fs::rename(from, &to)?;
    fs::File::open(dir)?.sync_all()?;
    Ok(to)
}

/// Removes the empty folders from `dir` up to `stop`.
fn prune(mut dir: &Path, stop: &Path) {
    while dir != stop && dir.starts_with(stop) && fs::remove_dir(dir).is_ok() {
        match dir.parent() {
            Some(p) => dir = p,
            None => break,
        }
    }
}

/// Moves a note to the trash, keeping its folder; gives its path there.
pub fn trash(root: &Path, path: &str) -> io::Result<String> {
    if !safe(path) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad path"));
    }
    let bin = root.join(TRASH);
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let to = move_to(&root.join(path), &bin.join(dir), &stem(name), &ext_of(Path::new(name)))?;
    Ok(rel_of(&bin, &to))
}

/// Moves a note out of the trash, to where it was (or next to it if the name
/// is taken); gives its path.
pub fn restore(root: &Path, path: &str) -> io::Result<String> {
    if !safe(path) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad path"));
    }
    let bin = root.join(TRASH);
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let to = move_to(&bin.join(path), &root.join(dir), &stem(name), &ext_of(Path::new(name)))?;
    prune(&bin.join(dir), &bin);
    Ok(rel_of(root, &to))
}

/// Deletes a note from the trash for good.
pub fn purge(root: &Path, path: &str) -> io::Result<()> {
    if !safe(path) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad path"));
    }
    let bin = root.join(TRASH);
    fs::remove_file(bin.join(path))?;
    prune(bin.join(path).parent().unwrap_or(&bin), &bin);
    Ok(())
}

/// Moves a note to another notebook (made if it is new); gives its path.
pub fn relocate(root: &Path, path: &str, notebook: &str) -> io::Result<String> {
    let nb = clean_notebook(notebook).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bad notebook"))?;
    if !safe(path) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad path"));
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    if path.rsplit_once('/').map_or("", |(d, _)| d) == nb {
        return Ok(path.to_string());
    }
    let to = move_to(&root.join(path), &root.join(&nb), &stem(name), &ext_of(Path::new(name)))?;
    Ok(rel_of(root, &to))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub struct Dir(pub PathBuf);

    impl Dir {
        pub fn new(name: &str) -> Dir {
            let p = std::env::temp_dir().join(format!("notes-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Dir(p)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn read(root: &Path, rel: &str) -> String {
        fs::read_to_string(root.join(rel)).unwrap()
    }

    #[test]
    fn a_new_note_is_named_after_its_title_and_never_overwrites() {
        let d = Dir::new("new");
        let a = save(&d.0, None, "Lavoro/Clienti", "# Idee: per/oggi\ncorpo\n", None).unwrap();
        assert_eq!(a.path, "Lavoro/Clienti/Idee per oggi.md");
        let b = save(&d.0, None, "Lavoro/Clienti", "# Idee: per/oggi\naltro\n", None).unwrap();
        assert_eq!(b.path, "Lavoro/Clienti/Idee per oggi 2.md");
        assert_eq!(read(&d.0, &a.path), "# Idee: per/oggi\ncorpo\n");
        assert!(save(&d.0, None, "../fuori", "x", None).is_err());
        assert!(save(&d.0, Some("../fuori.md"), "", "x", None).is_err());
        let leftovers: Vec<_> = fs::read_dir(d.0.join("Lavoro/Clienti")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with('.')).collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn the_file_follows_its_title_only_if_it_did_before() {
        let d = Dir::new("follow");
        let a = save(&d.0, None, "", "# Spesa\n", None).unwrap();
        let b = save(&d.0, Some(&a.path), "", "# Spesa di sabato\n", Some(a.hash)).unwrap();
        assert_eq!(b.path, "Spesa di sabato.md");
        assert!(!d.0.join("Spesa.md").exists());
        fs::write(d.0.join("mio.md"), "# Altro nome\n").unwrap();
        let c = save(&d.0, Some("mio.md"), "", "# Cambiato\n", None).unwrap();
        assert_eq!(c.path, "mio.md");
    }

    #[test]
    fn a_file_changed_outside_keeps_both_versions() {
        let d = Dir::new("conflict");
        let a = save(&d.0, None, "", "# Nota\nuno\n", None).unwrap();
        fs::write(d.0.join(&a.path), "# Nota\nuno e due da fuori\n").unwrap();
        let b = save(&d.0, Some(&a.path), "", "# Nota\nuno e tre da qui\n", Some(a.hash)).unwrap();
        assert!(b.conflict);
        assert_eq!(b.path, "Nota (conflitto).md");
        assert_eq!(read(&d.0, "Nota.md"), "# Nota\nuno e due da fuori\n");
        assert_eq!(read(&d.0, "Nota (conflitto).md"), "# Nota\nuno e tre da qui\n");
        // The same text on both sides is no conflict.
        fs::write(d.0.join("Nota.md"), "# Nota\nuguale\n").unwrap();
        let c = save(&d.0, Some("Nota.md"), "", "# Nota\nuguale\n", Some(1)).unwrap();
        assert!(!c.conflict);
    }

    #[test]
    fn a_note_deleted_outside_is_written_again() {
        let d = Dir::new("gone");
        let a = save(&d.0, None, "Lavoro", "# Nota\nuno\n", None).unwrap();
        fs::remove_file(d.0.join(&a.path)).unwrap();
        let b = save(&d.0, Some(&a.path), "", "# Nota\ndue\n", Some(a.hash)).unwrap();
        assert_eq!(read(&d.0, &b.path), "# Nota\ndue\n");
        assert_eq!(b.path, "Lavoro/Nota.md");
    }

    #[test]
    fn trash_restore_purge_and_move() {
        let d = Dir::new("trash");
        let a = save(&d.0, None, "Lavoro", "# Nota\n", None).unwrap();
        let t = trash(&d.0, &a.path).unwrap();
        assert_eq!(t, "Lavoro/Nota.md");
        assert!(!d.0.join("Lavoro/Nota.md").exists() && d.0.join(".trash/Lavoro/Nota.md").exists());
        let again = save(&d.0, None, "Lavoro", "# Nota\n", None).unwrap();
        assert_eq!(restore(&d.0, &t).unwrap(), "Lavoro/Nota 2.md");
        assert!(!d.0.join(".trash/Lavoro").exists());
        let t2 = trash(&d.0, &again.path).unwrap();
        purge(&d.0, &t2).unwrap();
        assert!(!d.0.join(".trash/Lavoro/Nota.md").exists());
        let m = relocate(&d.0, "Lavoro/Nota 2.md", "Casa/Cucina").unwrap();
        assert_eq!(m, "Casa/Cucina/Nota 2.md");
        assert_eq!(relocate(&d.0, &m, "Casa/Cucina").unwrap(), m);
        assert_eq!(relocate(&d.0, &m, "").unwrap(), "Nota 2.md");
        assert!(relocate(&d.0, &m, "../x").is_err());
    }

    #[test]
    fn a_scan_reads_notes_skips_the_rest_and_reads_only_changes() {
        let d = Dir::new("scan");
        fs::create_dir_all(d.0.join("Vuoto")).unwrap();
        fs::create_dir_all(d.0.join(".git")).unwrap();
        fs::create_dir_all(d.0.join("Casa")).unwrap();
        fs::write(d.0.join("a.md"), "# A\n#uno\n").unwrap();
        fs::write(d.0.join("Casa/b.txt"), "b").unwrap();
        fs::write(d.0.join(".git/c.md"), "c").unwrap();
        fs::write(d.0.join("img.png"), "x").unwrap();
        fs::write(d.0.join("binary.md"), [0xff, 0xfe, 0x00]).unwrap();
        fs::write(d.0.join("pinned.md"), "---\npinned: true\n---\nP").unwrap();
        let mut s = Store::open(d.0.clone()).unwrap();
        let scan = s.scan();
        let paths: Vec<_> = scan.notes.iter().map(|n| n.path.as_str()).collect();
        assert_eq!(paths[0], "pinned.md");
        assert_eq!(scan.notes.len(), 3);
        assert_eq!(scan.books, vec!["Casa", "Vuoto"]);
        let t = trash(&d.0, "a.md").unwrap();
        let scan2 = s.scan();
        assert_eq!(scan2.notes.len(), 2);
        assert_eq!(scan2.trash.iter().map(|n| n.path.clone()).collect::<Vec<_>>(), vec![t]);
        let before = scan2.notes[0].clone();
        assert!(Arc::ptr_eq(&before, &s.scan().notes[0]));
    }
}
