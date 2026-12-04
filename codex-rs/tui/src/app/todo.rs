//! Restore the current recorded checklist independently of the transcript's first page.

use super::App;
use crate::app_event::AppEvent;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::ThreadTodoReadParams;
use codex_protocol::ThreadId;
use codex_protocol::todo_snapshot::TODO_SNAPSHOT_VERSION;
use std::time::Duration;

impl App {
    pub(super) fn start_todo_restore(&mut self, thread_id: ThreadId, read_history: bool) {
        let owner = self.backend_registry.owner(thread_id);
        let version = owner.and_then(|owner| self.backend_registry.todo_snapshot_version(owner));
        let generation = self.chat_widget.begin_todo_restore(thread_id, version);
        if !read_history {
            return;
        }
        if version != Some(TODO_SNAPSHOT_VERSION) {
            self.chat_widget.todo_history_unavailable(
                "This backend does not advertise supported durable todos. Recorded plans may be incomplete.".to_owned(),
            );
            return;
        }
        let Some(owner) = owner else {
            return;
        };
        let Some(handle) = self.backend_registry.request_handle(owner) else {
            return;
        };
        let backend_generation = self.backend_event_generations.get(&owner).copied();
        let tx = self.app_event_tx.clone();
        tokio::spawn(async move {
            let request = handle.request_typed(ClientRequest::ThreadTodoRead {
                request_id: RequestId::String(format!("todo-restore-{generation}")),
                params: ThreadTodoReadParams {
                    thread_id: thread_id.to_string(),
                },
            });
            let result = tokio::time::timeout(Duration::from_secs(65), request)
                .await
                .map_err(|_| "Todo history read timed out.".to_owned())
                .and_then(|result| result.map_err(|error| error.to_string()));
            tx.send(AppEvent::TodoReadLoaded {
                backend_id: owner,
                backend_generation,
                thread_id,
                generation,
                result,
            });
        });
    }
}
