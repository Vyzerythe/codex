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
pub use reduce::TodoHistoryRead;
pub use reduce::TodoProvenance;

pub fn reconstruct_todo_history(
    history: &StoredThreadHistory,
) -> ThreadStoreResult<TodoHistoryRead> {
    reduce::read_state(history)
}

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
pub fn read_todo_history(
    store: &dyn ThreadStore,
    params: LoadThreadHistoryParams,
) -> futures::future::BoxFuture<'_, ThreadStoreResult<StoredThreadHistory>> {
    // Erase the native SQLite/lineage future at this I/O boundary. Merely
    // pinning its concrete type propagates its Send proof into every caller.
    Box::pin(async move {
        let meta = store.read_session_meta(params.clone()).await?;
        if meta.history_mode == ThreadHistoryMode::Paginated
            && let Some(local) = store.as_any().downcast_ref::<crate::LocalThreadStore>()
        {
            return crate::local::todo_history::read(local, params).await;
        }
        scope_todo_history(store.load_history(params).await?)
    })
}

/// Restrict a complete native history before reduction. This is also the
/// read-only, verified-local legacy fallback; it never opens or mutates a DB.
pub fn scope_todo_history(
    mut history: StoredThreadHistory,
) -> ThreadStoreResult<StoredThreadHistory> {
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
    let owned_boundary = if let Some(start) = header.meta.subagent_history_start_ordinal {
        let start = usize::try_from(start).map_err(|_| ThreadStoreError::InvalidRequest {
            message: "todo history has an invalid child boundary".to_owned(),
        })?;
        if start > history.items.len() {
            return Err(ThreadStoreError::InvalidRequest {
                message: "todo history does not cover its child boundary".to_owned(),
            });
        }
        Some(start)
    } else if header.meta.source.parent_thread_id().is_some() {
        Some(history.items.iter().position(|item| matches!(item,
            RolloutItem::EventMsg { event: codex_protocol::protocol::EventMsg::ThreadSettingsApplied(settings), .. }
                if settings.thread_id == Some(history.thread_id)))
            .ok_or_else(|| ThreadStoreError::InvalidRequest {
                message: "todo history cannot establish the spawned child's owned boundary".to_owned(),
            })?)
    } else {
        None
    };
    if let Some(start) = owned_boundary {
        let header = history.items[0].clone();
        history.items = std::iter::once(header)
            .chain(history.items.into_iter().skip(start.max(1)))
            .collect();
    }
    Ok(history)
}
