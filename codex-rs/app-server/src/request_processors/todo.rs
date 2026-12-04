//! Read-only todo projection; never resumes a runtime or introduces another task store.

use super::ClientResponsePayload;
use super::JSONRPCErrorError;
use super::ThreadRequestProcessor;
use super::invalid_request;
use codex_app_server_protocol::RecordedTodo;
use codex_app_server_protocol::ThreadTodoReadParams;
use codex_app_server_protocol::ThreadTodoReadResponse;
use codex_app_server_protocol::TodoHistoryCoverage;
use codex_app_server_protocol::TodoRecordProvenance;
use codex_protocol::ThreadId;
use codex_protocol::todo_snapshot::TODO_SNAPSHOT_VERSION;
use codex_thread_store::LoadThreadHistoryParams;
use codex_thread_store::todo_history::TodoProvenance;

impl ThreadRequestProcessor {
    pub(crate) async fn thread_todo_read(
        &self,
        params: ThreadTodoReadParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let thread_id = ThreadId::from_string(&params.thread_id)
            .map_err(|error| invalid_request(format!("invalid thread id: {error}")))?;
        let running = self.thread_manager.get_thread(thread_id).await.ok();
        let update_plan_enabled = match &running {
            Some(thread) => Some(thread.config().await.update_plan_enabled),
            None => None,
        };
        let flushed = match &running {
            Some(thread) => thread
                .flush_rollout()
                .await
                .map_err(|error| error.to_string()),
            None => Ok(()),
        };
        let result = match flushed {
            Ok(()) => codex_thread_store::todo_history::restore_todo(
                self.thread_store.as_ref(),
                LoadThreadHistoryParams {
                    thread_id,
                    include_archived: true,
                },
            )
            .await
            .map_err(|error| error.to_string()),
            Err(error) => Err(error),
        };
        let (latest, coverage, read_error) = match result {
            Ok(latest) => (
                latest.map(|todo| RecordedTodo {
                    owner_thread_id: todo.owner_thread_id.to_string(),
                    source_thread_id: todo.source_thread_id.map(|id| id.to_string()),
                    turn_id: todo.turn_id,
                    item_id: todo.item_id,
                    args: todo.args,
                    provenance: match todo.provenance {
                        TodoProvenance::Recorded => TodoRecordProvenance::Recorded,
                        TodoProvenance::Reconstructed => TodoRecordProvenance::Reconstructed,
                    },
                }),
                TodoHistoryCoverage::RecordedHistoryUnverified,
                None,
            ),
            Err(error) => (None, TodoHistoryCoverage::Unavailable, Some(error)),
        };
        Ok(Some(
            ThreadTodoReadResponse {
                thread_id: thread_id.to_string(),
                snapshot_version: TODO_SNAPSHOT_VERSION,
                latest,
                coverage,
                update_plan_enabled,
                read_error,
            }
            .into(),
        ))
    }
}
