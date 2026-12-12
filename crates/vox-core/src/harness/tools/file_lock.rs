use std::{
    collections::HashMap,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

use parking_lot::Mutex;

/// Prunes dead weak entries once the registry grows past this bound.
const DEAD_WEAK_PRUNE_THRESHOLD: usize = 64;

/// Bounded registry of per-canonical-path read/write locks coordinating concurrent file tools.
#[derive(Default)]
pub struct FileLockRegistry {
    locks: Mutex<HashMap<PathBuf, Weak<tokio::sync::RwLock<()>>>>,
}

impl FileLockRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires a shared read lock for the canonical key of `path`.
    pub async fn read_lock(&self, path: &Path) -> tokio::sync::OwnedRwLockReadGuard<()> {
        self.acquire(canonical_lock_key(path)).read_owned().await
    }

    /// Acquires an exclusive write lock for the canonical key of `path`.
    pub async fn write_lock(&self, path: &Path) -> tokio::sync::OwnedRwLockWriteGuard<()> {
        self.acquire(canonical_lock_key(path)).write_owned().await
    }

    /// Returns the number of lock entries whose strong owner is still alive.
    pub fn live_lock_count(&self) -> usize {
        self.locks
            .lock()
            .values()
            .filter(|lock| lock.strong_count() > 0)
            .count()
    }

    /// Returns the live lock for `key`, creating and registering one when absent or dead.
    fn acquire(&self, key: PathBuf) -> Arc<tokio::sync::RwLock<()>> {
        let mut locks = self.locks.lock();
        if locks.len() > DEAD_WEAK_PRUNE_THRESHOLD {
            locks.retain(|_, weak| weak.strong_count() > 0);
        }
        if let Some(existing) = locks.get(&key).and_then(Weak::upgrade) {
            return existing;
        }
        let lock = Arc::new(tokio::sync::RwLock::new(()));
        locks.insert(key, Arc::downgrade(&lock));
        lock
    }
}

/// Resolves `path` to one stable key, following symlinks for existing paths and
/// anchoring non-existent paths on their deepest existing ancestor.
fn canonical_lock_key(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }

    let mut ancestor = path.to_path_buf();
    let mut tail: Vec<OsString> = Vec::new();
    while let Some(name) = ancestor.file_name() {
        tail.push(name.to_os_string());
        ancestor.pop();
        let probe = if ancestor.as_os_str().is_empty() {
            Path::new(".")
        } else {
            ancestor.as_path()
        };
        if let Ok(base) = std::fs::canonicalize(probe) {
            let mut key = base;
            for segment in tail.iter().rev() {
                key.push(segment);
            }
            return key;
        }
    }

    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::FileLockRegistry;

    #[test]
    fn empty_registry_reports_no_live_locks() {
        assert_eq!(FileLockRegistry::new().live_lock_count(), 0);
    }
}
