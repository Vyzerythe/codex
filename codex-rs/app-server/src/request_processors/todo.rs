//! Read-only todo projection; never resumes a runtime or introduces another task store.

use super::ClientResponsePayload;
use super::JSONRPCErrorError;
use super::ThreadRequestProcessor;
use super::invalid_request;
use codex_app_server_protocol::RecordedTodo;
use codex_app_server_protocol::ThreadTodoReadParams;
use codex_app_server_protocol::ThreadTodoReadResponse;
use codex_app_server_protocol::TodoHistoryCoverage;
use codex_app_server_protocol::TodoHistoryFrontier;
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
            Ok(()) => {
                async {
                    let history = codex_thread_store::todo_history::read_todo_history(
                        self.thread_store.as_ref(),
                        LoadThreadHistoryParams {
                            thread_id,
                            include_archived: true,
                        },
                    )
                    .await
                    .map_err(|error| error.to_string())?;
                    let state =
                        codex_thread_store::todo_history::reconstruct_todo_history(&history)
                            .map_err(|error| error.to_string())?;
                    let mode = history.items.first().and_then(|item| match item {
                        codex_rollout::RolloutItem::SessionMeta(meta) => {
                            Some(meta.meta.history_mode.into())
                        }
                        _ => None,
                    });
                    if params.required_frontier.as_ref().is_some_and(|frontier| {
                        !state
                            .visible_items
                            .contains(&(frontier.turn_id.clone(), frontier.item_id.clone()))
                    }) {
                        return Err(
                            "Saved history has not caught up to the observed native item frontier."
                                .to_owned(),
                        );
                    }
                    if params.required_plan.as_ref().is_some_and(|plan| {
                        plan.owner_thread_id != params.thread_id
                            || !(if plan.provenance == TodoRecordProvenance::Recorded {
                                state.plans.contains_recorded(
                                    &plan.turn_id,
                                    &plan.item_id,
                                    &plan.args,
                                )
                            } else {
                                state.plans.contains_accepted(
                                    &plan.turn_id,
                                    &plan.item_id,
                                    &plan.args,
                                )
                            })
                    }) {
                        return Err(
                            "Saved history does not cover the observed accepted todo.".to_owned()
                        );
                    }
                    Ok((
                        state.latest,
                        state.read_warning,
                        mode,
                        params.required_frontier.clone(),
                        params
                            .required_plan
                            .as_ref()
                            .map(|plan| TodoHistoryFrontier {
                                turn_id: plan.turn_id.clone(),
                                item_id: plan.item_id.clone(),
                            }),
                    ))
                }
                .await
            }
            Err(error) => Err(error),
        };
        let (latest, coverage, read_error, history_mode, covered_frontier, covered_plan) =
            match result {
                Ok((latest, warning, mode, frontier, plan)) => (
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
                    warning,
                    mode,
                    frontier,
                    plan,
                ),
                Err(error) => (
                    None,
                    TodoHistoryCoverage::Unavailable,
                    Some(error),
                    None,
                    None,
                    None,
                ),
            };
        Ok(Some(
            ThreadTodoReadResponse {
                thread_id: thread_id.to_string(),
                snapshot_version: TODO_SNAPSHOT_VERSION,
                latest,
                coverage,
                update_plan_enabled,
                read_error,
                history_mode,
                covered_frontier,
                covered_plan,
            }
            .into(),
        ))
    }
}
