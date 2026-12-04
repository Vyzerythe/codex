//! Native todo presentation: operation identity, historical rendering and current state differ.

use super::*;
use codex_app_server_protocol::RecordedTodo;
use codex_app_server_protocol::ThreadTodoReadResponse;
use codex_app_server_protocol::TodoHistoryCoverage;
use codex_app_server_protocol::TodoRecordProvenance;
use codex_protocol::todo_snapshot::TODO_SNAPSHOT_VERSION;
use codex_protocol::todo_snapshot::TodoSnapshot;
use std::collections::HashMap;
use std::collections::HashSet;

#[cfg(test)]
#[path = "todo_tests.rs"]
mod todo_presentation_tests;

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
}

impl TodoPresentation {
    fn bind(&mut self, owner: ThreadId, version: Option<u32>) -> uuid::Uuid {
        if self.owner != Some(owner) {
            *self = Self::default();
        }
        self.owner = Some(owner);
        self.version = version;
        self.generation = uuid::Uuid::new_v4();
        self.live_observed = false;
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
            self.latest = Some(todo.clone());
            self.live_observed = true;
            self.unavailable = None;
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
        // A historical read cannot supersede live acceptance observed since it began.
        if self.live_observed {
            return Ok(None);
        }
        if response.coverage == TodoHistoryCoverage::Unavailable {
            self.unavailable = Some(
                response
                    .read_error
                    .unwrap_or_else(|| "Todo history coverage is unavailable.".to_owned()),
            );
            return Ok(None);
        }
        if response
            .latest
            .as_ref()
            .is_some_and(|todo| todo.owner_thread_id != response.thread_id)
        {
            return Err("Backend todo snapshot has a different owner.".to_owned());
        }
        self.unavailable = None;
        self.latest = response.latest.clone();
        Ok(response.latest)
    }
}

impl ChatWidget {
    pub(crate) fn begin_todo_restore(
        &mut self,
        thread_id: ThreadId,
        version: Option<u32>,
    ) -> uuid::Uuid {
        self.transcript.todo.bind(thread_id, version)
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
                return;
            }
        };
        self.refresh_todo_progress();
        match restored {
            Ok(Some(todo)) => self.render_recorded_todo(todo, false, true),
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
    }

    pub(crate) fn todo_history_unavailable(&mut self, error: String) {
        self.transcript.todo.unavailable = Some(error.clone());
        self.on_warning(format!("Todo history unavailable: {error}"));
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
            false,
        );
        true
    }

    fn render_recorded_todo(&mut self, todo: RecordedTodo, live: bool, restored: bool) {
        let observed = self.transcript.todo.observe(todo.clone(), live);
        if observed.is_ok() && (live || restored) {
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
                } else if restored {
                    "Restored Plan · historical coverage unverified"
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
    }

    fn refresh_todo_progress(&mut self) {
        self.transcript.last_plan_progress =
            self.transcript.todo.latest.as_ref().and_then(|todo| {
                let total = todo.args.plan.len();
                let completed = todo
                    .args
                    .plan
                    .iter()
                    .filter(|item| matches!(item.status, StepStatus::Completed))
                    .count();
                (total > 0).then_some((completed, total))
            });
        self.refresh_status_surfaces();
    }
}
