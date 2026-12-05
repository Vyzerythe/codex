//! Native todo presentation: operation identity, historical rendering and current state differ.

use super::*;
use codex_app_server_protocol::RecordedTodo;
use codex_app_server_protocol::ThreadTodoReadResponse;
use codex_app_server_protocol::TodoHistoryCoverage;
use codex_app_server_protocol::TodoHistoryFrontier;
use codex_app_server_protocol::TodoRecordProvenance;
use codex_protocol::todo_snapshot::TODO_SNAPSHOT_VERSION;
use codex_protocol::todo_snapshot::TodoSnapshot;
use std::collections::HashMap;
use std::collections::HashSet;

#[cfg(test)]
#[path = "todo_tests.rs"]
mod todo_presentation_tests;

#[cfg(all(test, windows))]
#[path = "todo_pairing_tests.rs"]
mod todo_pairing_tests;

#[derive(Default)]
pub(super) struct TodoPresentation {
    owner: Option<ThreadId>,
    version: Option<u32>,
    generation: uuid::Uuid,
    rendered: HashMap<(String, String), UpdatePlanArgs>,
    live_seen: HashSet<(String, String)>,
    live_observed: bool,
    latest: Option<RecordedTodo>,
    unavailable: Option<String>,
    restored_notice: Option<(String, String)>,
    frontier: Option<TodoHistoryFrontier>,
    known_plan: Option<RecordedTodo>,
    read_frontier: Option<TodoHistoryFrontier>,
    read_plan: Option<RecordedTodo>,
    native_seen: HashSet<(String, String)>,
    read_invalidated: bool,
    needs_refresh: bool,
    legacy_live: Option<UpdatePlanArgs>,
    retry_count: u8,
    history_mode: Option<codex_app_server_protocol::ThreadHistoryMode>,
    last_native_item: Option<TodoHistoryFrontier>,
    has_derived_snapshot: bool,
    read_ahead_of_live: bool,
    source_rollout: Option<String>,
    configured_enabled: Option<bool>,
}

impl TodoPresentation {
    fn bind(&mut self, owner: ThreadId, version: Option<u32>) -> uuid::Uuid {
        self.bind_source(owner, version, None)
    }

    fn bind_source(
        &mut self,
        owner: ThreadId,
        version: Option<u32>,
        source: Option<String>,
    ) -> uuid::Uuid {
        if self.owner == Some(owner)
            && source.is_some()
            && self.source_rollout.is_some()
            && source != self.source_rollout
        {
            // Native revert keeps the thread ID but switches immutable rollout
            // identity. A frontier in the removed branch is no longer mandatory.
            *self = Self::default();
        }
        if self.owner != Some(owner) {
            *self = Self::default();
        }
        if source.is_some() {
            self.source_rollout = source;
        }
        self.owner = Some(owner);
        self.version = version;
        self.configured_enabled = None;
        self.generation = uuid::Uuid::new_v4();
        self.live_observed = false;
        self.read_invalidated = false;
        self.needs_refresh = false;
        self.read_frontier = self.frontier.clone();
        self.read_plan = self.known_plan.clone();
        self.read_ahead_of_live = self.has_derived_snapshot;
        self.generation
    }

    fn canonical_live(&self) -> bool {
        self.version == Some(TODO_SNAPSHOT_VERSION)
    }

    fn observe(&mut self, todo: RecordedTodo, live: bool) -> Result<bool, String> {
        if Some(todo.owner_thread_id.as_str())
            != self.owner.as_ref().map(|id| id.to_string()).as_deref()
        {
            return Err("Todo record belongs to a different thread.".to_owned());
        }
        let key = (todo.turn_id.clone(), todo.item_id.clone());
        let render = match self.rendered.get(&key) {
            Some(previous) if previous != &todo.args => {
                return Err("Todo identity has conflicting recorded results.".to_owned());
            }
            Some(_) => false,
            None => true,
        };
        // A snapshot can render an operation before its first live notification.
        // Rendering dedupe must not discard that first live state transition.
        if live && self.live_seen.insert(key.clone()) {
            self.legacy_live = None;
            self.configured_enabled = None;
            if !self.has_derived_snapshot
                || !self.read_ahead_of_live
                || self.latest.as_ref().is_some_and(|current| {
                    current.turn_id == todo.turn_id && current.item_id == todo.item_id
                })
            {
                self.latest = Some(todo.clone());
                self.known_plan = Some(todo.clone());
                self.live_observed = true;
                self.unavailable = None;
                self.retry_count = 0;
                self.read_ahead_of_live = false;
            } else {
                // A notification can arrive after a newer saved snapshot.
                // Render the operation, but prove native order before promotion.
                self.needs_refresh = true;
            }
        }
        self.rendered.entry(key).or_insert(todo.args);
        Ok(render)
    }

    fn restore(
        &mut self,
        generation: uuid::Uuid,
        response: ThreadTodoReadResponse,
    ) -> Result<Option<RecordedTodo>, String> {
        if generation != self.generation
            || self.owner.as_ref().map(|id| id.to_string()).as_deref()
                != Some(response.thread_id.as_str())
        {
            return Ok(None);
        }
        if response.snapshot_version != TODO_SNAPSHOT_VERSION {
            return Err("Backend returned an unsupported todo snapshot version.".to_owned());
        }
        if let Some(mode) = response.history_mode {
            let newly_paginated = mode == codex_app_server_protocol::ThreadHistoryMode::Paginated
                && self.history_mode != Some(mode);
            self.history_mode = Some(mode);
            if newly_paginated && self.last_native_item != self.frontier {
                self.frontier = self.last_native_item.clone();
                self.read_invalidated = true;
            }
        }
        // A historical read cannot supersede live acceptance observed since it began.
        if self.live_observed || self.read_invalidated {
            self.needs_refresh = true;
            return Ok(None);
        }
        self.configured_enabled = response.update_plan_enabled;
        if self.legacy_live.is_some() {
            self.unavailable = Some("The last observed live todo has no saved operation identity; recorded history cannot supersede it.".to_owned());
            return Ok(None);
        }
        if response.coverage == TodoHistoryCoverage::Unavailable {
            self.unavailable = Some(
                response
                    .read_error
                    .unwrap_or_else(|| "Todo history coverage is unavailable.".to_owned()),
            );
            self.needs_refresh = self.read_frontier.is_some() || self.read_plan.is_some();
            return Ok(None);
        }
        if response
            .latest
            .as_ref()
            .is_some_and(|todo| todo.owner_thread_id != response.thread_id)
        {
            return Err("Backend todo snapshot has a different owner.".to_owned());
        }
        let expected_plan = self.read_plan.as_ref().map(|plan| TodoHistoryFrontier {
            turn_id: plan.turn_id.clone(),
            item_id: plan.item_id.clone(),
        });
        if response.covered_frontier != self.read_frontier || response.covered_plan != expected_plan
        {
            self.unavailable =
                Some("Saved history has not covered the observed live frontier.".to_owned());
            self.needs_refresh = true;
            return Ok(None);
        }
        self.unavailable = response.read_error;
        if let Some(todo) = &response.latest {
            if self
                .rendered
                .get(&(todo.turn_id.clone(), todo.item_id.clone()))
                .is_some_and(|args| args != &todo.args)
            {
                return Err(
                    "Saved todo identity conflicts with its observed completed result.".to_owned(),
                );
            }
        }
        self.latest = response.latest.clone();
        self.known_plan = response.latest.clone();
        self.has_derived_snapshot = true;
        self.read_ahead_of_live = response.latest.as_ref().is_some_and(|todo| {
            !self
                .live_seen
                .contains(&(todo.turn_id.clone(), todo.item_id.clone()))
        });
        self.retry_count = 0;
        Ok(response.latest)
    }
}

impl ChatWidget {
    pub(crate) fn begin_todo_restore(
        &mut self,
        thread_id: ThreadId,
        version: Option<u32>,
    ) -> uuid::Uuid {
        let source = self
            .current_rollout_path
            .as_deref()
            .and_then(codex_rollout::rollout_id_from_path)
            .map(|id| id.to_string());
        let generation = self.transcript.todo.bind_source(thread_id, version, source);
        self.refresh_todo_progress();
        generation
    }

    pub(crate) fn finish_todo_restore(
        &mut self,
        generation: uuid::Uuid,
        result: Result<ThreadTodoReadResponse, String>,
    ) {
        if generation != self.transcript.todo.generation {
            return;
        }
        let restored = match result {
            Ok(response) => self.transcript.todo.restore(generation, response),
            Err(error) => {
                if !self.transcript.todo.live_observed {
                    self.todo_history_unavailable(error);
                }
                if self.transcript.todo.read_frontier.is_some()
                    || self.transcript.todo.read_plan.is_some()
                {
                    self.transcript.todo.needs_refresh = true;
                    self.request_todo_rederivation();
                }
                return;
            }
        };
        self.refresh_todo_progress();
        match restored {
            Ok(Some(todo)) => {
                let key = (todo.turn_id.clone(), todo.item_id.clone());
                if !self.transcript.todo.rendered.contains_key(&key)
                    && self.transcript.todo.restored_notice.as_ref() != Some(&key)
                {
                    self.transcript.todo.restored_notice = Some(key);
                    // A derived view is not delivery of the original operation.
                    // Keep its identity separate and leave `rendered` untouched so
                    // paging the source turn still inserts its chronological row.
                    let identity = format!(
                        "todo-restored-view:{}:{}:{}",
                        todo.owner_thread_id, todo.turn_id, todo.item_id
                    );
                    let note = self.todo_status_snapshot().and_then(|status| status.note);
                    let mut args = todo.args;
                    if let Some(note) = note {
                        args.explanation = Some(match args.explanation {
                            Some(explanation) => format!("{explanation}\n{note}"),
                            None => note,
                        });
                    }
                    self.add_to_history(history_cell::new_plan_update(args).with_record_identity(
                        identity,
                        if self.transcript.todo.unavailable.is_some() {
                            "Latest readable plan"
                        } else {
                            "Latest recorded plan"
                        },
                    ));
                }
            }
            Ok(None) => {
                if let Some(error) = self.transcript.todo.unavailable.clone() {
                    self.todo_history_unavailable(error);
                }
            }
            Err(error) => {
                self.transcript.todo.unavailable = Some(error.clone());
                self.on_warning(error);
            }
        }
        if self.transcript.todo.needs_refresh {
            self.request_todo_rederivation();
        }
    }

    pub(crate) fn todo_history_unavailable(&mut self, error: String) {
        self.transcript.todo.unavailable = Some(error.clone());
        self.refresh_todo_progress();
        self.on_warning(format!("Todo history unavailable: {error}"));
    }

    pub(super) fn todo_status_snapshot(&self) -> Option<crate::status::StatusTodoInfo> {
        let state = &self.transcript.todo;
        if state.latest.is_none() && state.legacy_live.is_none() && state.unavailable.is_none() {
            return None;
        }
        let mut notes = Vec::new();
        if let Some(error) = &state.unavailable {
            notes.push(error.clone());
        }
        if state
            .latest
            .as_ref()
            .is_some_and(|todo| todo.provenance == TodoRecordProvenance::Reconstructed)
        {
            notes.push("Reconstructed from a saved successful direct call; older or nested updates may be missing.".to_owned());
        }
        if state.configured_enabled == Some(false) {
            notes.push("Plan updates are disabled in this thread's current configuration; saved todos remain viewable.".to_owned());
        }
        if !state.canonical_live() {
            notes.push(
                "Capture support is unestablished; future live updates may not be saved."
                    .to_owned(),
            );
        } else if !state.live_observed {
            notes.push("Older updates may be missing from recorded history.".to_owned());
        }
        Some(crate::status::StatusTodoInfo {
            title: if state.latest.is_some()
                && state.unavailable.is_some()
                && state.legacy_live.is_none()
            {
                "Latest readable plan"
            } else if state.legacy_live.is_some() || state.unavailable.is_some() {
                "Last observed todo"
            } else if state.live_observed {
                "Current todo"
            } else {
                "Latest recorded todo"
            },
            args: state
                .legacy_live
                .clone()
                .or_else(|| state.latest.as_ref().map(|todo| todo.args.clone())),
            note: (!notes.is_empty()).then(|| notes.join(" ")),
        })
    }

    pub(crate) fn todo_read_frontier(&self) -> (Option<TodoHistoryFrontier>, Option<RecordedTodo>) {
        (
            self.transcript.todo.read_frontier.clone(),
            self.transcript.todo.read_plan.clone(),
        )
    }

    pub(super) fn observe_todo_frontier(&mut self, turn: &str, item: &ThreadItemPayload) {
        let key = (turn.to_owned(), item.id().to_owned());
        if self.transcript.todo.native_seen.insert(key.clone()) {
            let frontier = TodoHistoryFrontier {
                turn_id: key.0,
                item_id: key.1,
            };
            self.transcript.todo.last_native_item = Some(frontier.clone());
            if self.transcript.todo.history_mode
                == Some(codex_app_server_protocol::ThreadHistoryMode::Paginated)
                || matches!(
                    item,
                    ThreadItemPayload::FunctionCallOutput { .. }
                        | ThreadItemPayload::Plan { .. }
                        | ThreadItemPayload::Sleep(_)
                        | ThreadItemPayload::SubAgentActivity {
                            kind: codex_app_server_protocol::SubAgentActivityKind::Completed,
                            ..
                        }
                )
            {
                self.transcript.todo.frontier = Some(frontier);
            }
            self.transcript.todo.read_invalidated = true;
        }
    }

    pub(super) fn observe_legacy_todo(&mut self, update: &UpdatePlanArgs) {
        self.transcript.todo.legacy_live = Some(update.clone());
        self.transcript.todo.read_invalidated = true;
        self.transcript.todo.live_observed = true;
        self.refresh_todo_progress();
    }

    pub(super) fn invalidate_todo_history(&mut self) {
        let owner = self.transcript.todo.owner;
        let version = self.transcript.todo.version;
        self.transcript.todo = TodoPresentation {
            owner,
            version,
            generation: uuid::Uuid::new_v4(),
            ..Default::default()
        };
        self.refresh_todo_progress();
        self.request_todo_rederivation();
    }

    pub(super) fn request_todo_rederivation(&mut self) {
        if self.transcript.todo.retry_count >= 3 {
            return;
        }
        self.transcript.todo.retry_count += 1;
        self.transcript.todo.needs_refresh = false;
        if let Some(thread_id) = self.thread_id() {
            let generation = self.transcript.todo.generation;
            let tx = self.app_event_tx.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                tx.send(AppEvent::RefreshTodoState {
                    thread_id,
                    generation,
                });
            });
        }
    }

    pub(crate) fn todo_read_generation(&self) -> uuid::Uuid {
        self.transcript.todo.generation
    }

    pub(super) fn refresh_todo_after_turn(&mut self) {
        if self.transcript.todo.needs_refresh {
            self.transcript.todo.retry_count = 0;
            self.request_todo_rederivation();
        }
    }

    pub(super) fn canonical_todo_live(&self) -> bool {
        self.transcript.todo.canonical_live()
    }

    pub(crate) fn remember_paged_todo(&mut self, turn_id: &str, item: &ThreadItemPayload) -> bool {
        let ThreadItemPayload::FunctionCallOutput {
            id,
            name,
            namespace,
            output: codex_protocol::models::FunctionCallOutputBody::Text(text),
        } = item
        else {
            return true;
        };
        let Ok(Some(snapshot)) = TodoSnapshot::decode(name, namespace.as_deref(), text) else {
            return true;
        };
        let Some(owner) = self.thread_id() else {
            return true;
        };
        if self.transcript.todo.owner != Some(owner) {
            self.transcript.todo.bind(owner, None);
        }
        let result = self.transcript.todo.observe(
            RecordedTodo {
                owner_thread_id: owner.to_string(),
                source_thread_id: None,
                turn_id: turn_id.to_owned(),
                item_id: id.to_owned(),
                args: snapshot.args,
                provenance: TodoRecordProvenance::Recorded,
            },
            false,
        );
        match result {
            Ok(render) => render,
            Err(error) => {
                self.todo_history_unavailable(error);
                false
            }
        }
    }

    pub(super) fn on_recorded_todo_output(
        &mut self,
        turn_id: &str,
        id: &str,
        name: &str,
        namespace: Option<&str>,
        output: &codex_protocol::models::FunctionCallOutputBody,
        from_replay: bool,
    ) -> bool {
        let codex_protocol::models::FunctionCallOutputBody::Text(text) = output else {
            return false;
        };
        let snapshot = match TodoSnapshot::decode(name, namespace, text) {
            Ok(None) => return false,
            Ok(Some(snapshot)) => snapshot,
            Err(error) => {
                self.transcript.todo.unavailable = Some(error.to_string());
                self.on_warning(format!("Cannot restore recorded todo: {error}"));
                return true;
            }
        };
        if !from_replay && !self.canonical_todo_live() {
            return true;
        }
        let Some(owner) = self.thread_id() else {
            return true;
        };
        if self.transcript.todo.owner != Some(owner) {
            self.transcript.todo.bind(owner, None);
        }
        self.render_recorded_todo(
            RecordedTodo {
                owner_thread_id: owner.to_string(),
                source_thread_id: (!from_replay).then(|| owner.to_string()),
                turn_id: turn_id.to_owned(),
                item_id: id.to_owned(),
                args: snapshot.args,
                provenance: TodoRecordProvenance::Recorded,
            },
            !from_replay,
        );
        true
    }

    fn render_recorded_todo(&mut self, todo: RecordedTodo, live: bool) {
        let observed = self.transcript.todo.observe(todo.clone(), live);
        if observed.is_ok() && live {
            self.transcript.saw_plan_update_this_turn |= live;
            self.refresh_todo_progress();
        }
        match observed {
            Ok(true) => {
                let identity = format!(
                    "todo:{}:{}:{}",
                    todo.owner_thread_id, todo.turn_id, todo.item_id
                );
                let label = if live {
                    "Updated Plan"
                } else {
                    "Recorded Plan"
                };
                self.add_to_history(
                    history_cell::new_plan_update(todo.args).with_record_identity(identity, label),
                );
            }
            Ok(false) => {}
            Err(error) => {
                self.transcript.todo.unavailable = Some(error.clone());
                self.on_warning(error);
            }
        }
        if self.transcript.todo.needs_refresh {
            self.request_todo_rederivation();
        }
    }

    fn refresh_todo_progress(&mut self) {
        self.transcript.last_plan_progress = self
            .transcript
            .todo
            .legacy_live
            .as_ref()
            .or_else(|| self.transcript.todo.latest.as_ref().map(|todo| &todo.args))
            .and_then(|args| {
                let total = args.plan.len();
                let completed = args
                    .plan
                    .iter()
                    .filter(|item| matches!(item.status, StepStatus::Completed))
                    .count();
                (total > 0).then_some((completed, total))
            });
        self.refresh_status_surfaces();
        if let Some(report) = self.active_status.upgrade() {
            report.set_todo(self.todo_status_snapshot());
            self.request_redraw();
        }
    }
}
