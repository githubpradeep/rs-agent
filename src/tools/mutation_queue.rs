//! Serialize file mutations targeting the same path (pi-style file mutation queue).

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Mutex, OwnedMutexGuard};

static QUEUES: std::sync::LazyLock<std::sync::Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
    std::sync::LazyLock::new(Default::default);

fn queue_key(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(p)
    };
    // Resolve existing ancestors so aliases agree even before a new file or
    // its parent directories exist. Do not follow a final symlink.
    if let (Some(parent), Some(name)) = (abs.parent(), abs.file_name()) {
        for ancestor in parent.ancestors() {
            if let Ok(resolved) = ancestor.canonicalize() {
                return resolved
                    .join(parent.strip_prefix(ancestor).unwrap_or(parent))
                    .join(name);
            }
        }
    }
    abs
}

fn file_lock(path: &Path) -> Arc<Mutex<()>> {
    let key = queue_key(path);
    let mut map = QUEUES.lock().unwrap_or_else(|e| e.into_inner());
    map.entry(key).or_default().clone()
}

pub(crate) fn try_file_lock(path: &Path) -> Result<OwnedMutexGuard<()>, String> {
    file_lock(path)
        .try_lock_owned()
        .map_err(|_| format!("{} is being edited; try again later.", path.display()))
}

/// Run `f` while holding the per-file mutation lock.
pub async fn with_file_lock<T, F, Fut>(file_path: &str, f: F) -> T
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = T>,
{
    let _guard = file_lock(Path::new(file_path)).lock_owned().await;
    f().await
}

/// Extract a file_path-like string from tool args JSON, if present.
pub fn path_from_tool_args(name: &str, args: &serde_json::Value) -> Option<String> {
    if !matches!(name, "edit" | "write" | "apply_patch") {
        return None;
    }
    let normalized = crate::tools::normalize_file_tool_args(args.clone());
    normalized
        .get("file_path")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or_else(|| {
            normalized
                .get("path")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        })
}
