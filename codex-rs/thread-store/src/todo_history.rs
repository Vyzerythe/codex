//! Complete source history for checklist reconstruction, independent of model-window replay.

use crate::LoadThreadHistoryParams;
use crate::StoredThreadHistory;
use crate::ThreadStore;
use crate::ThreadStoreError;
use crate::ThreadStoreResult;
use codex_protocol::protocol::ThreadHistoryMode;
use codex_rollout::RolloutItem;

#[path = "todo_history_reduce.rs"]
mod reduce;
pub use reduce::RestoredTodo;
pub use reduce::TodoProvenance;

/// Restores the last complete accepted record in the native effective branch.
/// Historical origin/capture coverage is not authenticated by a matching schema.
pub async fn restore_todo(
    store: &dyn ThreadStore,
    params: LoadThreadHistoryParams,
) -> ThreadStoreResult<Option<RestoredTodo>> {
    let history = read_todo_history(store, params).await?;
    reduce::restore(&history)
}

/// Uses native lineage for local paginated histories; other stores retain their
/// authoritative full-history contract or report an explicit unsupported read.
/// Callers flush their own pending writes before requesting this snapshot.
pub async fn read_todo_history(
    store: &dyn ThreadStore,
    params: LoadThreadHistoryParams,
) -> ThreadStoreResult<StoredThreadHistory> {
    let meta = store.read_session_meta(params.clone()).await?;
    if meta.history_mode == ThreadHistoryMode::Paginated
        && let Some(local) = store.as_any().downcast_ref::<crate::LocalThreadStore>()
    {
        return crate::local::todo_history::read(local, params).await;
    }
    let mut history = store.load_history(params).await?;
    let Some(RolloutItem::SessionMeta(header)) = history.items.first() else {
        return Err(ThreadStoreError::InvalidRequest {
            message: "todo history lacks canonical session metadata".to_owned(),
        });
    };
    if header.meta.id != history.thread_id {
        return Err(ThreadStoreError::InvalidRequest {
            message: "todo history belongs to another thread".to_owned(),
        });
    }
    if let Some(start) = header.meta.subagent_history_start_ordinal {
        let start = usize::try_from(start).map_err(|_| ThreadStoreError::InvalidRequest {
            message: "todo history has an invalid child boundary".to_owned(),
        })?;
        if start > history.items.len() {
            return Err(ThreadStoreError::InvalidRequest {
                message: "todo history does not cover its child boundary".to_owned(),
            });
        }
        let header = history.items[0].clone();
        history.items = std::iter::once(header)
            .chain(history.items.into_iter().skip(start.max(1)))
            .collect();
    }
    Ok(history)
}
