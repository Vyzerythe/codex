//! Restore the current recorded checklist independently of the transcript's first page.

use super::App;
use crate::app_event::AppEvent;
use crate::app_server_session::todo::TodoReadScope;
use crate::app_server_session::todo::read_recorded_todo;
use codex_protocol::ThreadId;
use std::time::Duration;

impl App {
    pub(super) fn start_todo_restore(&mut self, thread_id: ThreadId, read_history: bool) {
        let owner = self.backend_registry.owner(thread_id);
        let version = owner.and_then(|owner| self.backend_registry.todo_snapshot_version(owner));
        let generation = self.chat_widget.begin_todo_restore(thread_id, version);
        if !read_history {
            return;
        }
        let Some(owner) = owner else {
            return;
        };
        let Some(handle) = self.backend_registry.request_handle(owner) else {
            return;
        };
        let backend_generation = self.backend_event_generations.get(&owner).copied();
        let (frontier, plan) = self.chat_widget.todo_read_frontier();
        let scope = TodoReadScope {
            thread_id,
            version,
            frontier,
            plan,
            local_home: matches!(
                self.app_server_target,
                crate::AppServerTarget::LocalDaemon { .. }
            )
            .then(|| self.config.codex_home.to_path_buf()),
            reported_home: self
                .backend_registry
                .reported_codex_home(owner)
                .map(str::to_owned),
        };
        let tx = self.app_event_tx.clone();
        tokio::spawn(async move {
            let request = Box::pin(read_recorded_todo(handle, scope));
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
