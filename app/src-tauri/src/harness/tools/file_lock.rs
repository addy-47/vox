use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Weak,
};

use parking_lot::Mutex;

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
    pub async fn read_lock(&self, _path: &Path) -> tokio::sync::OwnedRwLockReadGuard<()> {
        unimplemented!("FileLockRegistry::read_lock lands in Batch 1")
    }

    /// Acquires an exclusive write lock for the canonical key of `path`.
    pub async fn write_lock(&self, _path: &Path) -> tokio::sync::OwnedRwLockWriteGuard<()> {
        unimplemented!("FileLockRegistry::write_lock lands in Batch 1")
    }

    /// Returns the number of lock entries whose strong owner is still alive.
    pub fn live_lock_count(&self) -> usize {
        self.locks
            .lock()
            .values()
            .filter(|lock| lock.strong_count() > 0)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::FileLockRegistry;

    #[test]
    fn empty_registry_reports_no_live_locks() {
        assert_eq!(FileLockRegistry::new().live_lock_count(), 0);
    }
}
