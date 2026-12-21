use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};

use serde::{Deserialize, Serialize};

const SCHEMA_VERSION: u32 = 1;

/// Everything the gallery remembers about one image, keyed by its path
/// relative to the workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    #[serde(default)]
    pub likes: u64,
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

/// A tiny JSON-backed database. All access goes through a mutex, and every
/// mutation is persisted atomically (write a temp file, then rename).
#[derive(Debug)]
pub struct Db {
    path: PathBuf,
    inner: Mutex<Database>,
}

impl Db {
    pub fn open(path: PathBuf) -> io::Result<Self> {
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
            inner: Mutex::new(data),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A point-in-time copy of the database, used to decorate overview pages.
    pub fn snapshot(&self) -> Database {
        self.lock().clone()
    }

    pub fn entry(&self, id: &str) -> Entry {
        self.lock().images.get(id).cloned().unwrap_or_default()
    }

    /// Increment the like counter. Likes are a priority score, so a single
    /// image can be liked as many times as the user wants.
    pub fn like(&self, id: &str) -> io::Result<u64> {
        let mut db = self.lock();
        let entry = db.images.entry(id.to_string()).or_default();
        entry.likes = entry.likes.saturating_add(1);
        let likes = entry.likes;
        self.persist(&db)?;
        Ok(likes)
    }

    /// Remove one like, never going below zero.
    pub fn unlike(&self, id: &str) -> io::Result<u64> {
        let mut db = self.lock();
        let Some(entry) = db.images.get_mut(id) else {
            return Ok(0);
        };
        entry.likes = entry.likes.saturating_sub(1);
        let likes = entry.likes;
        self.persist(&db)?;
        Ok(likes)
    }

    pub fn add_tag(&self, id: &str, tag: &str) -> io::Result<Vec<String>> {
        let tag = tag.trim();
        if tag.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty tag"));
        }
        let mut db = self.lock();
        let entry = db.images.entry(id.to_string()).or_default();
        if !entry.tags.iter().any(|existing| existing == tag) {
            entry.tags.push(tag.to_string());
            entry.tags.sort_by_key(|tag| tag.to_lowercase());
        }
        let tags = entry.tags.clone();
        self.persist(&db)?;
        Ok(tags)
    }

    pub fn remove_tag(&self, id: &str, tag: &str) -> io::Result<Vec<String>> {
        let mut db = self.lock();
        let entry = db.images.entry(id.to_string()).or_default();
        entry.tags.retain(|existing| existing != tag);
        let tags = entry.tags.clone();
        self.persist(&db)?;
        Ok(tags)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Database> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn persist(&self, db: &Database) -> io::Result<()> {
        let data = serde_json::to_vec_pretty(db).map_err(io::Error::other)?;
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
        Ok(())
    }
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
            assert_eq!(db.unlike("never-liked.png").unwrap(), 0);
        }
        let reopened = Db::open(path).unwrap();
        assert_eq!(reopened.entry("a/b.png").likes, 2);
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
