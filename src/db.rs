use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::UNIX_EPOCH,
};

use serde::{Deserialize, Serialize};

const SCHEMA_VERSION: u32 = 1;

/// Everything the gallery remembers about one image, keyed by its path
/// relative to the workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    #[serde(default)]
    pub likes: i64,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Database {
    #[serde(default = "schema_version")]
    pub version: u32,
    #[serde(default)]
    pub images: BTreeMap<String, Entry>,
}

fn schema_version() -> u32 {
    SCHEMA_VERSION
}

impl Default for Database {
    fn default() -> Self {
        Self {
            version: SCHEMA_VERSION,
            images: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    modified: u128,
    len: u64,
}

#[derive(Debug)]
struct Inner {
    data: Database,
    stamp: Option<Stamp>,
}

/// A tiny JSON-backed database. All access goes through a mutex, and every
/// mutation is persisted atomically (write a temp file, then rename).
///
/// The file is shared with other processes (the `find` CLI can move or delete
/// images), so the in-memory copy is reloaded whenever the file changes on
/// disk.
#[derive(Debug)]
pub struct Db {
    path: PathBuf,
    inner: Mutex<Inner>,
}

impl Db {
    pub fn open(path: PathBuf) -> io::Result<Self> {
        let stamp = stamp(&path);
        let data = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(db) => db,
                Err(err) => {
                    eprintln!(
                        "warning: {} is not valid JSON ({err}); starting with an empty database",
                        path.display()
                    );
                    Database::default()
                }
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => Database::default(),
            Err(err) => return Err(err),
        };
        Ok(Self {
            path,
            inner: Mutex::new(Inner { data, stamp }),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A point-in-time copy of the database, used to decorate overview pages.
    pub fn snapshot(&self) -> Database {
        self.lock().data.clone()
    }

    pub fn entry(&self, id: &str) -> Entry {
        self.lock()
            .data
            .images
            .get(id)
            .cloned()
            .unwrap_or_default()
    }

    /// Increment the like counter. Likes are a priority score, so a single
    /// image can be liked as many times as the user wants.
    pub fn like(&self, id: &str) -> io::Result<i64> {
        let mut inner = self.lock();
        let entry = inner.data.images.entry(id.to_string()).or_default();
        entry.likes = entry.likes.saturating_add(1);
        let likes = entry.likes;
        self.persist(&mut inner)?;
        Ok(likes)
    }

    /// Decrement the counter. It may go negative: a dislike is just a
    /// negative like count.
    pub fn unlike(&self, id: &str) -> io::Result<i64> {
        let mut inner = self.lock();
        let entry = inner.data.images.entry(id.to_string()).or_default();
        entry.likes = entry.likes.saturating_sub(1);
        let likes = entry.likes;
        self.persist(&mut inner)?;
        Ok(likes)
    }

    pub fn add_tag(&self, id: &str, tag: &str) -> io::Result<Vec<String>> {
        let tag = tag.trim();
        if tag.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty tag"));
        }
        let mut inner = self.lock();
        let entry = inner.data.images.entry(id.to_string()).or_default();
        if !entry.tags.iter().any(|existing| existing == tag) {
            entry.tags.push(tag.to_string());
            entry.tags.sort_by_key(|tag| tag.to_lowercase());
        }
        let tags = entry.tags.clone();
        self.persist(&mut inner)?;
        Ok(tags)
    }

    /// Add one tag to many images in a single write. Returns the number of
    /// distinct images touched.
    pub fn add_tags(&self, ids: &[String], tag: &str) -> io::Result<usize> {
        let tag = tag.trim();
        if tag.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty tag"));
        }
        let mut unique: Vec<&str> = ids.iter().map(String::as_str).collect();
        unique.sort_unstable();
        unique.dedup();

        let mut inner = self.lock();
        for id in &unique {
            let entry = inner.data.images.entry((*id).to_string()).or_default();
            if !entry.tags.iter().any(|existing| existing == tag) {
                entry.tags.push(tag.to_string());
                entry.tags.sort_by_key(|tag| tag.to_lowercase());
            }
        }
        self.persist(&mut inner)?;
        Ok(unique.len())
    }

    pub fn remove_tag(&self, id: &str, tag: &str) -> io::Result<Vec<String>> {
        let mut inner = self.lock();
        let entry = inner.data.images.entry(id.to_string()).or_default();
        entry.tags.retain(|existing| existing != tag);
        let tags = entry.tags.clone();
        self.persist(&mut inner)?;
        Ok(tags)
    }

    /// Forget everything about an image (used when the file is deleted or
    /// moved out of the workspace).
    pub fn remove(&self, id: &str) -> io::Result<()> {
        let mut inner = self.lock();
        if inner.data.images.remove(id).is_none() {
            return Ok(());
        }
        self.persist(&mut inner)
    }

    /// Move an entry to a new workspace-relative id after a file was moved or
    /// renamed. The destination entry is replaced, mirroring how a file move
    /// overwrites the destination file.
    pub fn move_entry(&self, from: &str, to: &str) -> io::Result<()> {
        if from == to {
            return Ok(());
        }
        let mut inner = self.lock();
        let entry = inner.data.images.remove(from);
        match entry {
            Some(entry) => {
                inner.data.images.insert(to.to_string(), entry);
            }
            None => {
                inner.data.images.remove(to);
            }
        }
        self.persist(&mut inner)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let current = stamp(&self.path);
        if current != inner.stamp {
            match current {
                Some(current) => {
                    let reloaded: Option<Database> = std::fs::read(&self.path)
                        .ok()
                        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
                    if let Some(data) = reloaded {
                        inner.data = data;
                    }
                    inner.stamp = Some(current);
                }
                None => inner.stamp = None,
            }
        }
        inner
    }

    fn persist(&self, inner: &mut Inner) -> io::Result<()> {
        let data = serde_json::to_vec_pretty(&inner.data).map_err(io::Error::other)?;
        let parent = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)?;
        let name = self
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "gallery.json".to_string());
        let tmp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
        std::fs::write(&tmp, data)?;
        std::fs::rename(&tmp, &self.path)?;
        inner.stamp = stamp(&self.path);
        Ok(())
    }
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    Some(Stamp {
        modified,
        len: meta.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn likes_accumulate_and_persist() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gallery.json");
        {
            let db = Db::open(path.clone()).unwrap();
            assert_eq!(db.like("a/b.png").unwrap(), 1);
            assert_eq!(db.like("a/b.png").unwrap(), 2);
            assert_eq!(db.like("a/b.png").unwrap(), 3);
            assert_eq!(db.unlike("a/b.png").unwrap(), 2);
            assert_eq!(db.unlike("a/b.png").unwrap(), 1);
            assert_eq!(db.unlike("a/b.png").unwrap(), 0);
            // Dislikes go below zero, even for an image never liked before.
            assert_eq!(db.unlike("a/b.png").unwrap(), -1);
            assert_eq!(db.unlike("never-liked.png").unwrap(), -1);
        }
        let reopened = Db::open(path).unwrap();
        assert_eq!(reopened.entry("a/b.png").likes, -1);
        assert_eq!(reopened.entry("never-liked.png").likes, -1);
        assert_eq!(reopened.entry("missing.png"), Entry::default());
    }

    #[test]
    fn tags_are_deduplicated_and_removable() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("gallery.json")).unwrap();
        assert_eq!(db.add_tag("x.png", "cat").unwrap(), vec!["cat"]);
        assert_eq!(db.add_tag("x.png", "cat").unwrap(), vec!["cat"]);
        assert_eq!(db.add_tag("x.png", "cute").unwrap(), vec!["cat", "cute"]);
        assert_eq!(db.remove_tag("x.png", "cat").unwrap(), vec!["cute"]);
        assert!(db.add_tag("x.png", "   ").is_err());

        let ids = vec![
            "a.png".to_string(),
            "a.png".to_string(),
            "b.png".to_string(),
        ];
        assert_eq!(db.add_tags(&ids, "bulk").unwrap(), 2);
        assert_eq!(db.entry("a.png").tags, vec!["bulk"]);
        assert_eq!(db.entry("b.png").tags, vec!["bulk"]);
    }

    #[test]
    fn entries_move_and_disappear_with_their_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gallery.json");
        {
            let db = Db::open(path.clone()).unwrap();
            db.like("old/a.jpg").unwrap();
            db.like("old/a.jpg").unwrap();
            db.add_tag("old/a.jpg", "keeper").unwrap();
            // A stale destination entry must not survive the move.
            db.like("new/b.jpg").unwrap();
            db.move_entry("old/a.jpg", "new/b.jpg").unwrap();
            assert_eq!(db.entry("new/b.jpg").likes, 2);
            assert_eq!(db.entry("new/b.jpg").tags, vec!["keeper"]);
            assert_eq!(db.entry("old/a.jpg"), Entry::default());
            db.remove("new/b.jpg").unwrap();
        }
        let reopened = Db::open(path).unwrap();
        assert!(reopened.snapshot().images.is_empty());
    }

    #[test]
    fn reloads_when_another_process_changes_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gallery.json");
        let db = Db::open(path.clone()).unwrap();
        db.like("a.png").unwrap();

        // Simulate the CLI (a second process) writing an update.
        let other = Db::open(path.clone()).unwrap();
        other.add_tag("a.png", "external").unwrap();

        // The first handle notices the file changed and refreshes.
        assert_eq!(db.entry("a.png").tags, vec!["external"]);
        assert_eq!(db.entry("a.png").likes, 1);

        // A later mutation keeps the external change instead of clobbering it.
        db.like("a.png").unwrap();
        let disk = Db::open(path).unwrap();
        assert_eq!(disk.entry("a.png").likes, 2);
        assert_eq!(disk.entry("a.png").tags, vec!["external"]);
    }

    #[test]
    fn corrupt_database_falls_back_to_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gallery.json");
        std::fs::write(&path, b"not json").unwrap();
        let db = Db::open(path).unwrap();
        assert!(db.snapshot().images.is_empty());
    }
}
