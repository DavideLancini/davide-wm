//! How the notes folder travels to other machines. The folder is the source
//! of truth and plain files, so the baseline needs no code of ours: a sync
//! client (Syncthing, a git repository, the Nextcloud client) keeps it, and
//! the window finds out by looking at the folder. `Remote` is where a sync
//! that is ours (IMAP, Nextcloud Notes, Drive) would plug in, if one is
//! chosen: it gets the folder, brings in the remote's changes and sends the
//! folder's, and the window's rescan shows the result.

use std::path::Path;

pub trait Remote: Send {
    fn name(&self) -> &str;
    /// Syncs the folder; gives a line to tell the person, or an empty one.
    fn sync(&mut self, root: &Path) -> Result<String, String>;
}

/// The folder is kept by something else: nothing to do but look again.
pub struct External;

impl Remote for External {
    fn name(&self) -> &str {
        "folder"
    }

    fn sync(&mut self, _: &Path) -> Result<String, String> {
        Ok(String::new())
    }
}
