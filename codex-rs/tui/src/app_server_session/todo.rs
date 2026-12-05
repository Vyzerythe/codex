//! Current-plan derivation through native history, with an optional compatible accelerator.

use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_client::TypedRequestError;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::RecordedTodo;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::SessionSource;
use codex_app_server_protocol::SortDirection;
use codex_app_server_protocol::Thread;
use codex_app_server_protocol::ThreadHistoryMode;
use codex_app_server_protocol::ThreadItemsListCursor;
use codex_app_server_protocol::ThreadItemsListParams;
use codex_app_server_protocol::ThreadItemsListResponse;
use codex_app_server_protocol::ThreadReadParams;
use codex_app_server_protocol::ThreadReadResponse;
use codex_app_server_protocol::ThreadTodoReadParams;
use codex_app_server_protocol::ThreadTodoReadResponse;
use codex_app_server_protocol::TodoHistoryCoverage;
use codex_app_server_protocol::TodoHistoryFrontier;
use codex_app_server_protocol::TodoRecordProvenance;
use codex_app_server_protocol::TurnItemsView;
use codex_protocol::ThreadId;
use codex_protocol::todo_snapshot::RestoredTodo;
use codex_protocol::todo_snapshot::TODO_SNAPSHOT_VERSION;
use codex_protocol::todo_snapshot::TodoProvenance;
use codex_protocol::todo_snapshot::TodoRecordReducer;
use std::collections::HashSet;
use std::path::PathBuf;

pub(crate) struct TodoReadScope {
    pub(crate) thread_id: ThreadId,
    pub(crate) version: Option<u32>,
    pub(crate) frontier: Option<TodoHistoryFrontier>,
    pub(crate) plan: Option<RecordedTodo>,
    /// Only supplied for the verified implicit local-daemon target.
    pub(crate) local_home: Option<PathBuf>,
    /// Remains an opaque server string until local-target verification succeeds.
    pub(crate) reported_home: Option<String>,
}

fn request_id() -> RequestId {
    RequestId::String(format!("todo-history-{}", uuid::Uuid::new_v4()))
}

pub(crate) async fn read_recorded_todo(
    handle: AppServerRequestHandle,
    scope: TodoReadScope,
) -> Result<ThreadTodoReadResponse, String> {
    if scope.version == Some(TODO_SNAPSHOT_VERSION) {
        let response: Result<ThreadTodoReadResponse, TypedRequestError> = handle
            .request_typed(ClientRequest::ThreadTodoRead {
                request_id: request_id(),
                params: ThreadTodoReadParams {
                    thread_id: scope.thread_id.to_string(),
                    required_frontier: scope.frontier.clone(),
                    required_plan: scope.plan.clone(),
                },
            })
            .await;
        match response {
            Ok(response) => return Ok(response),
            Err(error) if super::is_method_not_found(&error) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    let metadata: ThreadReadResponse = handle
        .request_typed(ClientRequest::ThreadRead {
            request_id: request_id(),
            params: ThreadReadParams {
                thread_id: scope.thread_id.to_string(),
                include_turns: false,
            },
        })
        .await
        .map_err(|error| error.to_string())?;
    if metadata.thread.id != scope.thread_id.to_string() {
        return Err("Native history returned a different thread.".to_owned());
    }
    if metadata.thread.parent_thread_id.is_some()
        || matches!(metadata.thread.source, SessionSource::SubAgent(_))
    {
        // Public item rows do not expose the ancestor/child boundary. A verified
        // local legacy log can; never promote a parent's public row by its shape.
        return read_local_legacy(&scope, &metadata.thread).await;
    }
    let mut cursor = None;
    let mut seen = HashSet::new();
    let mut pages = PageState::new(scope.thread_id);
    loop {
        let response: Result<ThreadItemsListResponse, TypedRequestError> = handle
            .request_typed(ClientRequest::ThreadItemsList {
                request_id: request_id(),
                params: ThreadItemsListParams {
                    thread_id: scope.thread_id.to_string(),
                    turn_id: None,
                    cursor: cursor.clone().map(ThreadItemsListCursor::Opaque),
                    limit: Some(100),
                    sort_direction: Some(SortDirection::Desc),
                    defer_output: None,
                },
            })
            .await;
        let page = match response {
            Ok(page) => page,
            Err(error)
                if cursor.is_none()
                    && metadata.thread.history_mode == ThreadHistoryMode::Legacy
                    && matches!(&error, TypedRequestError::Server { source, .. } if matches!(source.code, -32600 | -32601 | -32602)) =>
            {
                return read_legacy(handle, &scope, &metadata.thread).await;
            }
            Err(error) => return Err(error.to_string()),
        };
        for entry in page.data {
            if entry.output_deferred
                && matches!(&entry.item.payload,
                codex_app_server_protocol::ThreadItemPayload::FunctionCallOutput { name, namespace: None, .. } if name == "update_plan")
            {
                return Err(
                    "Recorded todo output was deferred; history coverage is incomplete.".to_owned(),
                );
            }
            pages.observe(&entry.turn_id, &entry.item.payload)?;
        }
        match page.next_cursor {
            Some(next) if seen.insert(next.clone()) => cursor = Some(next),
            Some(_) => return Err("Native todo history repeated a continuation cursor.".to_owned()),
            None => return pages.finish(&scope, metadata.thread.history_mode),
        }
    }
}

struct PageState {
    plans: TodoRecordReducer,
    visible: HashSet<(String, String)>,
    rank: usize,
}

impl PageState {
    fn new(owner: ThreadId) -> Self {
        Self {
            plans: TodoRecordReducer::new(owner),
            visible: HashSet::new(),
            rank: 0,
        }
    }

    fn observe(
        &mut self,
        turn: &str,
        item: &codex_app_server_protocol::ThreadItemPayload,
    ) -> Result<bool, String> {
        self.visible.insert((turn.to_owned(), item.id().to_owned()));
        let recorded = if let codex_app_server_protocol::ThreadItemPayload::FunctionCallOutput {
            id,
            name,
            namespace,
            output,
        } = item
        {
            self.plans.observe_recorded(
                None,
                turn,
                id,
                name,
                namespace.as_deref(),
                output,
                usize::MAX - self.rank,
            )?
        } else {
            false
        };
        self.rank = self
            .rank
            .checked_add(1)
            .ok_or("Native todo history order overflowed.")?;
        Ok(recorded)
    }

    fn covers(&self, scope: &TodoReadScope) -> bool {
        scope.frontier.as_ref().is_none_or(|frontier| {
            self.visible
                .contains(&(frontier.turn_id.clone(), frontier.item_id.clone()))
                && !self.plans.is_unusable(&frontier.turn_id, &frontier.item_id)
        }) && scope.plan.as_ref().is_none_or(|plan| {
            if plan.provenance == TodoRecordProvenance::Recorded {
                self.plans
                    .contains_recorded(&plan.turn_id, &plan.item_id, &plan.args)
            } else {
                self.plans
                    .contains_accepted(&plan.turn_id, &plan.item_id, &plan.args)
            }
        })
    }

    fn finish(
        self,
        scope: &TodoReadScope,
        mode: ThreadHistoryMode,
    ) -> Result<ThreadTodoReadResponse, String> {
        if !self.covers(scope) {
            return Err(
                "Native history has not caught up to the observed live frontier.".to_owned(),
            );
        }
        let mut result = response(scope, self.plans.latest(), mode);
        result.read_error = self.plans.read_warning();
        Ok(result)
    }
}

async fn read_legacy(
    handle: AppServerRequestHandle,
    scope: &TodoReadScope,
    metadata: &Thread,
) -> Result<ThreadTodoReadResponse, String> {
    if scope.local_home.is_some() && scope.reported_home.is_some() && metadata.path.is_some() {
        return read_local_legacy(scope, metadata).await;
    }
    let complete: ThreadReadResponse = handle
        .request_typed(ClientRequest::ThreadRead {
            request_id: request_id(),
            params: ThreadReadParams {
                thread_id: scope.thread_id.to_string(),
                include_turns: true,
            },
        })
        .await
        .map_err(|error| error.to_string())?;
    if complete.thread.id != scope.thread_id.to_string()
        || complete.thread.history_mode != ThreadHistoryMode::Legacy
        || complete
            .thread
            .turns
            .iter()
            .any(|turn| turn.items_view != TurnItemsView::Full)
    {
        return Err("Legacy reader did not return complete matching history.".to_owned());
    }
    let mut pages = PageState::new(scope.thread_id);
    let mut plan_turns = HashSet::new();
    for turn in complete.thread.turns.iter().rev() {
        for item in turn.items.iter().rev() {
            if pages.observe(&turn.id, &item.payload)? {
                plan_turns.insert(turn.id.clone());
            }
        }
    }
    // Grouped legacy turns lose cross-turn recording order, including late
    // nested completions. Never replace native order with clocks or random IDs.
    if plan_turns.len() > 1 {
        return Err(
            "This legacy reader does not expose todo recording order across turns.".to_owned(),
        );
    }
    pages.finish(scope, ThreadHistoryMode::Legacy)
}

async fn read_local_legacy(
    scope: &TodoReadScope,
    metadata: &Thread,
) -> Result<ThreadTodoReadResponse, String> {
    if metadata.history_mode != ThreadHistoryMode::Legacy {
        return Err(
            "This reader cannot establish owned todo history for the spawned child.".to_owned(),
        );
    }
    let expected = scope
        .local_home
        .as_ref()
        .ok_or("No verified local target is available for legacy history.")?;
    let reported = scope
        .reported_home
        .as_ref()
        .ok_or("The local server did not report its native home.")?;
    let home = tokio::fs::canonicalize(expected)
        .await
        .map_err(|error| error.to_string())?;
    if tokio::fs::canonicalize(reported)
        .await
        .map_err(|error| error.to_string())?
        != home
    {
        return Err("The local server home does not match this client.".to_owned());
    }
    let path = metadata
        .path
        .as_ref()
        .ok_or("The legacy thread has no native source path.")?;
    let path = tokio::fs::canonicalize(path)
        .await
        .map_err(|error| error.to_string())?;
    let mut owned = false;
    for directory in [
        codex_rollout::SESSIONS_SUBDIR,
        codex_rollout::ARCHIVED_SESSIONS_SUBDIR,
    ] {
        if let Ok(root) = tokio::fs::canonicalize(home.join(directory)).await {
            owned |= path.starts_with(root);
        }
    }
    if !owned
        || codex_rollout::rollout_id_from_path(&path).is_none()
        || !tokio::fs::metadata(&path)
            .await
            .map_err(|error| error.to_string())?
            .is_file()
    {
        return Err("Legacy todo source is outside canonical conversation storage.".to_owned());
    }
    let (items, owner, errors) = codex_rollout::RolloutRecorder::load_rollout_items(&path)
        .await
        .map_err(|error| error.to_string())?;
    if errors != 0 || owner != Some(scope.thread_id) {
        return Err("Legacy todo source is incomplete or belongs to another thread.".to_owned());
    }
    if !matches!(items.first(), Some(codex_history::RolloutItem::SessionMeta(meta))
        if meta.meta.history_mode == codex_protocol::protocol::ThreadHistoryMode::Legacy)
    {
        return Err("A paginated source cannot be read through the legacy fallback.".to_owned());
    }
    use codex_app_server_client::legacy_core::todo_history::{
        StoredThreadHistory, reconstruct_todo_history, scope_todo_history,
    };
    let history = scope_todo_history(StoredThreadHistory {
        thread_id: scope.thread_id,
        items,
        revision: None,
    })
    .map_err(|error| error.to_string())?;
    let state = reconstruct_todo_history(&history).map_err(|error| error.to_string())?;
    if scope.frontier.as_ref().is_some_and(|frontier| {
        !state
            .visible_items
            .contains(&(frontier.turn_id.clone(), frontier.item_id.clone()))
    }) || scope.plan.as_ref().is_some_and(|plan| {
        !(if plan.provenance == TodoRecordProvenance::Recorded {
            state
                .plans
                .contains_recorded(&plan.turn_id, &plan.item_id, &plan.args)
        } else {
            state
                .plans
                .contains_accepted(&plan.turn_id, &plan.item_id, &plan.args)
        })
    }) {
        return Err("Legacy source does not cover the observed native frontier.".to_owned());
    }
    let mut result = response(scope, state.latest, ThreadHistoryMode::Legacy);
    result.read_error = state.read_warning;
    Ok(result)
}

fn response(
    scope: &TodoReadScope,
    latest: Option<RestoredTodo>,
    mode: ThreadHistoryMode,
) -> ThreadTodoReadResponse {
    ThreadTodoReadResponse {
        thread_id: scope.thread_id.to_string(),
        snapshot_version: TODO_SNAPSHOT_VERSION,
        latest: latest.map(|todo| RecordedTodo {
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
        coverage: TodoHistoryCoverage::RecordedHistoryUnverified,
        update_plan_enabled: None,
        read_error: None,
        history_mode: Some(mode),
        covered_frontier: scope.frontier.clone(),
        covered_plan: scope.plan.as_ref().map(|plan| TodoHistoryFrontier {
            turn_id: plan.turn_id.clone(),
            item_id: plan.item_id.clone(),
        }),
    }
}

#[cfg(test)]
mod todo_native_reader_tests {
    use super::*;
    use codex_app_server_protocol::ThreadItemPayload;
    use codex_protocol::models::FunctionCallOutputBody;
    use codex_protocol::plan_tool::UpdatePlanArgs;
    use codex_protocol::todo_snapshot::TodoSnapshot;

    fn scope() -> TodoReadScope {
        TodoReadScope {
            thread_id: ThreadId::default(),
            version: None,
            frontier: None,
            plan: None,
            local_home: None,
            reported_home: None,
        }
    }

    fn record(id: &str, step: &str) -> ThreadItemPayload {
        let args = serde_json::from_value::<UpdatePlanArgs>(serde_json::json!({
            "plan": [{"step": step, "status": "pending"}]
        }))
        .unwrap();
        ThreadItemPayload::FunctionCallOutput {
            id: id.to_owned(),
            name: "update_plan".to_owned(),
            namespace: None,
            output: FunctionCallOutputBody::Text(
                TodoSnapshot::new(args).unwrap().encode().unwrap(),
            ),
        }
    }

    #[test]
    fn native_descending_pages_find_old_plan_without_using_text_or_first_page_as_recency() {
        let scope = scope();
        let mut pages = PageState::new(scope.thread_id);
        for index in 0..205 {
            let item = ThreadItemPayload::FunctionCallOutput {
                id: format!("ordinary-{index}"),
                name: "other".to_owned(),
                namespace: None,
                output: FunctionCallOutputBody::Text("ordinary".to_owned()),
            };
            assert!(!pages.observe("new-turn", &item).unwrap());
        }
        assert!(pages.plans.latest().is_none());
        pages
            .observe("late-completing-old-turn", &record("newest", "same"))
            .unwrap();
        pages
            .observe("newer-started-turn", &record("older", "same"))
            .unwrap();
        let result = pages.finish(&scope, ThreadHistoryMode::Paginated).unwrap();
        assert_eq!(result.latest.unwrap().item_id, "newest");
    }

    #[test]
    fn incomplete_frontier_and_conflicting_native_identity_fail_closed() {
        let mut scope = scope();
        scope.frontier = Some(TodoHistoryFrontier {
            turn_id: "turn".to_owned(),
            item_id: "missing".to_owned(),
        });
        let mut pages = PageState::new(scope.thread_id);
        pages.observe("turn", &record("a", "accepted")).unwrap();
        assert!(!pages.covers(&scope));
        pages.observe("turn", &record("a", "conflict")).unwrap();
        assert!(pages.plans.latest().is_none());
        assert!(pages.plans.read_warning().unwrap().contains("conflicting"));
        scope.frontier = Some(TodoHistoryFrontier {
            turn_id: "turn".to_owned(),
            item_id: "a".to_owned(),
        });
        assert!(
            !pages.covers(&scope),
            "a quarantined identity cannot cover the live frontier"
        );
        assert!(pages.finish(&scope, ThreadHistoryMode::Paginated).is_err());
    }

    #[tokio::test]
    async fn verified_local_legacy_reader_uses_native_log_and_rejects_lag_corruption_and_foreign_home()
     {
        use codex_history::RolloutItem;
        use codex_protocol::items::FunctionCallOutputItem;
        use codex_protocol::items::TurnItem;
        use codex_protocol::protocol::{
            EventMsg, ItemCompletedEvent, SessionMeta, SessionMetaLine, TurnStartedEvent,
        };
        let home = tempfile::tempdir().unwrap();
        let mut scope = scope();
        scope.local_home = Some(home.path().to_path_buf());
        scope.reported_home = Some(home.path().to_string_lossy().into_owned());
        let directory = home.path().join(codex_rollout::SESSIONS_SUBDIR);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!(
            "rollout-2026-12-04T00-00-00-{}.jsonl",
            scope.thread_id
        ));
        let ThreadItemPayload::FunctionCallOutput {
            id,
            name,
            namespace,
            output,
        } = record("accepted", "saved native plan")
        else {
            unreachable!()
        };
        let items = [
            RolloutItem::SessionMeta(Box::new(SessionMetaLine {
                meta: SessionMeta {
                    id: scope.thread_id,
                    ..Default::default()
                },
                git: None,
            })),
            RolloutItem::EventMsg(EventMsg::TurnStarted(TurnStartedEvent {
                turn_id: "turn".to_owned(),
                turn_attribution: None,
                root_turn_id: None,
                trace_id: None,
                started_at: None,
                model_context_window: None,
                collaboration_mode_kind: Default::default(),
            })),
            RolloutItem::EventMsg(EventMsg::ItemCompleted(ItemCompletedEvent {
                thread_id: scope.thread_id,
                turn_id: "turn".to_owned(),
                content_token_count: None,
                started_at_ms: None,
                completed_at_ms: 1,
                item: TurnItem::FunctionCallOutput(FunctionCallOutputItem {
                    id,
                    name,
                    namespace,
                    output,
                }),
            })),
        ];
        let text = items
            .into_iter()
            .map(|item| {
                serde_json::to_string(&codex_rollout::RolloutLine {
                    timestamp: "2026-12-04T00:00:00Z".to_owned(),
                    ordinal: None,
                    item,
                })
                .unwrap()
                    + "\n"
            })
            .collect::<String>();
        std::fs::write(&path, &text).unwrap();
        let metadata: Thread = serde_json::from_value(serde_json::json!({
            "id": scope.thread_id.to_string(), "sessionId": scope.thread_id.to_string(), "preview": "",
            "ephemeral": false, "modelProvider": "openai", "createdAt": 0, "updatedAt": 0,
            "status": {"type": "idle"}, "path": path, "cwd": home.path(), "cliVersion": "stock",
            "source": "cli", "turns": [], "historyMode": "legacy",
        })).unwrap();
        let result = read_local_legacy(&scope, &metadata).await.unwrap();
        assert_eq!(
            result.latest.unwrap().args.plan[0].step,
            "saved native plan"
        );
        scope.frontier = Some(TodoHistoryFrontier {
            turn_id: "turn".to_owned(),
            item_id: "not-flushed".to_owned(),
        });
        assert!(
            read_local_legacy(&scope, &metadata)
                .await
                .unwrap_err()
                .contains("frontier")
        );
        scope.frontier = None;
        std::fs::write(&path, format!("{text}invalid-json\n")).unwrap();
        assert!(
            read_local_legacy(&scope, &metadata)
                .await
                .unwrap_err()
                .contains("incomplete")
        );
        let foreign = tempfile::tempdir().unwrap();
        scope.reported_home = Some(foreign.path().to_string_lossy().into_owned());
        assert!(
            read_local_legacy(&scope, &metadata)
                .await
                .unwrap_err()
                .contains("does not match")
        );
    }
}
