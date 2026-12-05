//! In-memory undo history for the file tools in one agent session.

use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::future::Future;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const MAX_TURNS: usize = 20;
type Hash = [u8; 32];

#[derive(Clone, Default)]
pub(crate) struct Snapshots(Arc<Mutex<History>>);

#[derive(Default)]
struct History {
    current: Turn,
    previous: VecDeque<Turn>,
}

type Turn = BTreeMap<PathBuf, Change>;

struct Change {
    before: Option<Vec<u8>>,
    after: Hash,
    conflict: bool,
}

tokio::task_local! {
    pub(crate) static ACTIVE: Snapshots;
}

fn hash(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).into()
}

fn read_file(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => fs::read(path).map(Some),
        Ok(_) => return Err(format!("not a regular file: {}", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => Err(e),
    }
    .map_err(|e| format!("{}: {e}", path.display()))
}

impl Snapshots {
    pub(crate) fn begin_turn(&self) {
        let mut history = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !history.current.is_empty() {
            let current = std::mem::take(&mut history.current);
            history.previous.push_back(current);
            if history.previous.len() >= MAX_TURNS {
                history.previous.pop_front();
            }
        }
    }

    pub(crate) async fn scope<F: Future>(&self, future: F) -> F::Output {
        ACTIVE.scope(self.clone(), future).await
    }

    fn record(&self, path: PathBuf, before: Option<Vec<u8>>, after: Hash) {
        let mut history = self.0.lock().unwrap_or_else(|e| e.into_inner());
        history
            .current
            .entry(path)
            .and_modify(|change| {
                change.conflict |= before.as_deref().map(hash) != Some(change.after);
                change.after = after;
            })
            .or_insert(Change {
                before,
                after,
                conflict: false,
            });
    }

    pub(crate) fn restore_last_turn(&self) -> Result<usize, String> {
        let mut history = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let turn = if !history.current.is_empty() {
            &mut history.current
        } else {
            history
                .previous
                .back_mut()
                .filter(|turn| !turn.is_empty())
                .ok_or("No turn snapshot to restore in this session.")?
        };
        // Hold all in-process mutation locks during preflight and restore. Never
        // block on a tool that might itself need to record a snapshot.
        let mut locks = Vec::with_capacity(turn.len());
        for (path, change) in turn.iter() {
            locks.push(crate::tools::mutation_queue::try_file_lock(path)?);
            check_unchanged(path, change)?;
        }

        let mut restored = 0;
        let paths: Vec<_> = turn.keys().cloned().collect();
        for path in paths {
            let change = &turn[&path];
            check_unchanged(&path, change)?;
            let result = match &change.before {
                Some(bytes) => replace_file(&path, bytes),
                None => fs::remove_file(&path),
            };
            result.map_err(|e| format!("{}: {e} ({restored} file(s) restored)", path.display()))?;
            turn.remove(&path);
            restored += 1;
        }
        if history.current.is_empty() && history.previous.back().is_some_and(Turn::is_empty) {
            history.previous.pop_back();
        }
        Ok(restored)
    }
}

fn check_unchanged(path: &Path, change: &Change) -> Result<(), String> {
    if change.conflict || read_file(path)?.as_deref().map(hash) != Some(change.after) {
        return Err(format!(
            "Not overwriting a file changed outside this turn: {}",
            path.display()
        ));
    }
    Ok(())
}

fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    if let Ok(meta) = fs::metadata(path) {
        temp.as_file().set_permissions(meta.permissions())?;
    }
    temp.write_all(bytes)?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Replace a file and record the exact before/after bytes of a successful tool
/// write. Callers hold the file mutation lock. No await between these steps.
pub(crate) fn write_file(path: &str, bytes: &[u8], expected: Option<&[u8]>) -> Result<(), String> {
    let path = Path::new(path);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let path = parent
        .canonicalize()
        .map_err(|e| e.to_string())?
        .join(path.file_name().ok_or("Expected a file name")?);
    let before = read_file(&path)?;
    if expected.is_some_and(|expected| before.as_deref() != Some(expected)) {
        return Err(format!(
            "{} changed while preparing the edit; re-read it first.",
            path.display()
        ));
    }
    replace_file(&path, bytes).map_err(|e| e.to_string())?;
    let _ = ACTIVE.try_with(|active| active.record(path, before, hash(bytes)));
    Ok(())
}

pub(crate) fn current_tracked_summary() -> String {
    ACTIVE
        .try_with(|active| {
            let history = active.0.lock().unwrap_or_else(|e| e.into_inner());
            if history.current.is_empty() {
                return String::new();
            }
            format!(
                "snapshot: tracked {} file(s) this turn",
                history.current.len()
            )
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn revert_is_session_local_and_preserves_later_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes");
        let name = path.to_str().unwrap();
        let a = Snapshots::default();
        let b = Snapshots::default();
        fs::write(&path, b"original").unwrap();
        a.scope(async { write_file(name, b"a", None).unwrap() })
            .await;
        assert!(b.restore_last_turn().is_err());
        b.scope(async { write_file(name, b"b", None).unwrap() })
            .await;
        assert!(a.restore_last_turn().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"b");
        assert_eq!(b.restore_last_turn().unwrap(), 1);
        fs::write(&path, b"user").unwrap();
        assert!(a.restore_last_turn().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"user");
    }

    #[tokio::test]
    async fn revert_restores_first_version_and_removes_new_files() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("existing");
        let new = dir.path().join("new");
        let session = Snapshots::default();
        fs::write(&existing, b"original").unwrap();
        session
            .scope(async {
                write_file(existing.to_str().unwrap(), b"first", Some(b"original")).unwrap();
                write_file(existing.to_str().unwrap(), b"second", Some(b"first")).unwrap();
                write_file(new.to_str().unwrap(), b"new", None).unwrap();
            })
            .await;
        session.begin_turn();
        assert_eq!(session.restore_last_turn().unwrap(), 2);
        assert_eq!(fs::read(existing).unwrap(), b"original");
        assert!(!new.exists());
        assert!(session.restore_last_turn().is_err());
    }
}
