//! In-process locks per table, so this server does not race itself: a scheduled build, a
//! downstream rebuild and a PR build or merge on the same table take turns. They do not replace
//! the catalog's own checks (`assert-ref-snapshot-id`, sequence numbers), which also cover other
//! processes and engines.
//!
//! Locks are keyed by the catalog's REST base URL and the table name, and taken in sorted order,
//! so a multi-table bundle cannot deadlock with another bundle that shares a table.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

type Registry = Mutex<HashMap<String, Arc<AsyncMutex<()>>>>;

fn registry() -> &'static Registry {
    static LOCKS: OnceLock<Registry> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn keys(catalog_uri: &str, targets: &[String]) -> Vec<String> {
    targets
        .iter()
        .map(|t| format!("{catalog_uri}|{t}"))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn lock_for(key: &str) -> Arc<AsyncMutex<()>> {
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    reg.entry(key.to_string())
        .or_insert_with(|| Arc::new(AsyncMutex::new(())))
        .clone()
}

/// Held while the guard lives.
pub struct TableGuard {
    _guards: Vec<OwnedMutexGuard<()>>,
}

/// Wait for every target's lock.
pub async fn lock_tables(catalog_uri: &str, targets: &[String]) -> TableGuard {
    let mut guards = Vec::new();
    for k in keys(catalog_uri, targets) {
        guards.push(lock_for(&k).lock_owned().await);
    }
    TableGuard { _guards: guards }
}

/// Take every target's lock now, or none of them (the background scheduler uses this, so a
/// table busy with a PR build is retried on the next tick instead of stalling the tick).
pub fn try_lock_tables(catalog_uri: &str, targets: &[String]) -> Option<TableGuard> {
    let mut guards = Vec::new();
    for k in keys(catalog_uri, targets) {
        guards.push(lock_for(&k).try_lock_owned().ok()?);
    }
    Some(TableGuard { _guards: guards })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn busy_table_is_refused_by_try_lock_and_released_on_drop() {
        let uri = format!("test://{}", uuid::Uuid::new_v4());
        let ab = vec!["ns.b".to_string(), "ns.a".to_string()];
        let g = lock_tables(&uri, &ab).await;
        assert!(try_lock_tables(&uri, &["ns.a".to_string()]).is_none());
        assert!(try_lock_tables(&uri, &["ns.c".to_string()]).is_some());
        drop(g);
        assert!(try_lock_tables(&uri, &ab).is_some());
    }
}
