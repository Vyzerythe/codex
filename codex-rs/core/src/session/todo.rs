//! One ordered acceptance point for durable checklist records and legacy live fanout.

use super::session::Session;
use super::turn_context::TurnContext;
use crate::context::world_state::TODO_SECTION_ID;
use crate::context::world_state::TodoState;
use crate::context::world_state::WorldStateHash;
use codex_history::HistoryInitialization;
use codex_protocol::ThreadId;
use codex_protocol::items::FunctionCallOutputItem;
use codex_protocol::items::TurnItem;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::ResponseItem;
use codex_protocol::plan_tool::UpdatePlanArgs;
use codex_protocol::protocol::EventMsg;
use codex_protocol::todo_snapshot::TODO_TOOL_NAME;
use codex_protocol::todo_snapshot::TodoSnapshot;
use codex_thread_store::LoadThreadHistoryParams;
use codex_thread_store::todo_history::RestoredTodo;
use codex_thread_store::todo_history::TodoProvenance;
use std::collections::HashMap;

#[cfg(test)]
#[path = "todo_tests.rs"]
mod todo_producer_tests;

/// Thread scoped, including nested tools and invocations dispatched across turn boundaries.
#[derive(Default)]
struct TodoApplicationOrder(tokio::sync::Mutex<TodoRuntimeState>);

#[derive(Default)]
struct TodoRuntimeState {
    owner: Option<ThreadId>,
    reset_version: Option<u64>,
    initialized: bool,
    ever_initialized: bool,
    latest: Option<RestoredTodo>,
    unavailable: Option<String>,
    attempted_turn: Option<String>,
    from_live: bool,
    accepted: HashMap<(String, String), WorldStateHash>,
}

impl TodoRuntimeState {
    fn bind(&mut self, owner: ThreadId, reset_version: u64) {
        if self.owner != Some(owner) || self.reset_version != Some(reset_version) {
            let had_epoch = self.owner == Some(owner) && self.reset_version.is_some();
            *self = Self::default();
            self.owner = Some(owner);
            self.reset_version = Some(reset_version);
            // A reset must re-read the effective branch, even for a runtime born New.
            self.ever_initialized = had_epoch;
        }
    }
}

impl Session {
    pub(crate) async fn record_todo_update(
        &self,
        turn: &TurnContext,
        call_id: String,
        args: UpdatePlanArgs,
    ) -> Result<(), String> {
        let encoded = TodoSnapshot::new(args.clone())
            .and_then(|snapshot| snapshot.encode())
            .map_err(|error| error.to_string())?;
        let ordering = self
            .services
            .thread_extension_data
            .get_or_init(TodoApplicationOrder::default);
        let mut state = ordering.0.lock().await;
        let reset_version = self.state.lock().await.history.reset_version;
        state.bind(self.thread_id, reset_version);
        let key = (turn.sub_id.clone(), call_id.clone());
        let fingerprint = WorldStateHash::from_json(&serde_json::Value::String(encoded.clone()));
        if let Some(previous) = state.accepted.get(&key) {
            return if previous == &fingerprint {
                Ok(())
            } else {
                Err("todo call identity already has a different accepted result".to_owned())
            };
        }
        // Cancellation during native publication must force recovery, not retain an old cache.
        state.initialized = false;
        state.ever_initialized = true;
        self.emit_turn_item_completed(
            turn,
            TurnItem::FunctionCallOutput(FunctionCallOutputItem {
                id: call_id.clone(),
                name: TODO_TOOL_NAME.to_owned(),
                namespace: None,
                output: FunctionCallOutputBody::Text(encoded),
            }),
        )
        .await;
        state.latest = Some(RestoredTodo {
            owner_thread_id: self.thread_id,
            source_thread_id: Some(self.thread_id),
            turn_id: turn.sub_id.clone(),
            item_id: call_id,
            args: args.clone(),
            provenance: TodoProvenance::Recorded,
        });
        state.unavailable = None;
        state.from_live = true;
        state.initialized = true;
        state.accepted.insert(key, fingerprint);
        // Stock clients retain their existing notification. Capable clients use
        // the identity-bearing completed item, never content-equality matching.
        self.send_event(turn, EventMsg::PlanUpdate(args)).await;
        Ok(())
    }

    pub(crate) async fn todo_context_state(
        &self,
        turn: &TurnContext,
        new_window: bool,
        update_available: bool,
    ) -> TodoState {
        let ordering = self
            .services
            .thread_extension_data
            .get_or_init(TodoApplicationOrder::default);
        let mut state = ordering.0.lock().await;
        let reset_version = self.state.lock().await.history.reset_version;
        state.bind(self.thread_id, reset_version);
        let retry = state.unavailable.is_some()
            && state.attempted_turn.as_deref() != Some(turn.sub_id.as_str());
        if !state.initialized || retry {
            let fresh = !state.ever_initialized
                && matches!(
                    self.history_initialization,
                    HistoryInitialization::New | HistoryInitialization::Cleared
                );
            let result = if fresh {
                Ok((None, None))
            } else if self.services.live_thread.is_none() {
                Err("Persistent todo history is unavailable in this runtime.".to_owned())
            } else {
                match Box::pin(self.flush_rollout()).await {
                    Ok(()) => codex_thread_store::todo_history::read_todo_history(
                        self.services.thread_store.as_ref(),
                        LoadThreadHistoryParams {
                            thread_id: self.thread_id,
                            include_archived: true,
                        },
                    )
                    .await
                    .and_then(|history| {
                        codex_thread_store::todo_history::reconstruct_todo_history(&history)
                    })
                    .map(|history| (history.latest, history.read_warning))
                    .map_err(|error| error.to_string()),
                    Err(error) => Err(error.to_string()),
                }
            };
            let history = self.state.lock().await;
            if history.history.reset_version != reset_version {
                state.initialized = false;
                return TodoState::new(
                    self.thread_id,
                    None,
                    Some(
                        "History changed during todo reconstruction; a fresh read is required."
                            .to_owned(),
                    ),
                    false,
                    update_available,
                    false,
                );
            }
            match result {
                Ok((latest, warning)) => {
                    state.latest = latest;
                    state.unavailable = warning;
                }
                Err(error) => {
                    // A native rollback-aware checkpoint can preserve last-recorded data,
                    // but never establish currency when the authoritative read failed.
                    state.latest = history
                        .history
                        .world_state_checkpoint()
                        .and_then(|checkpoint| checkpoint.state.get(TODO_SECTION_ID).cloned())
                        .and_then(|value| serde_json::from_value::<TodoState>(value).ok())
                        .filter(|snapshot| snapshot.owner_thread_id == self.thread_id)
                        .and_then(|snapshot| snapshot.latest);
                    state.unavailable = Some(error);
                }
            }
            state.from_live = false;
            state.initialized = true;
            state.ever_initialized = true;
            state.attempted_turn = Some(turn.sub_id.clone());
        }
        let direct_already_visible = if state.from_live && !new_window {
            let history = self.state.lock().await;
            state.latest.as_ref().is_some_and(|latest| history.history.raw_items().any(|item| {
                matches!(item, ResponseItem::FunctionCall { name, namespace: None, call_id, arguments, .. }
                    if name == TODO_TOOL_NAME && call_id == &latest.item_id
                        && serde_json::from_str::<UpdatePlanArgs>(arguments).is_ok_and(|args| args == latest.args))
            }))
        } else {
            false
        };
        TodoState::new(
            self.thread_id,
            state.latest.clone(),
            state.unavailable.clone(),
            state.from_live,
            update_available,
            direct_already_visible,
        )
    }
}
