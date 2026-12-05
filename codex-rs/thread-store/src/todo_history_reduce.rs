use crate::StoredThreadHistory;
use crate::ThreadStoreError;
use crate::ThreadStoreResult;
use codex_app_server_protocol::ThreadHistoryBuilder;
#[cfg(test)]
use codex_protocol::ThreadId;
use codex_protocol::items::TurnItem;
#[cfg(test)]
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::ResponseItem;
use codex_protocol::plan_tool::UpdatePlanArgs;
use codex_protocol::protocol::EventMsg;
use codex_protocol::todo_snapshot::MAX_TODO_SNAPSHOT_BYTES;
use codex_protocol::todo_snapshot::PLAN_UPDATED_MESSAGE;
use codex_protocol::todo_snapshot::TODO_TOOL_NAME;
use codex_protocol::todo_snapshot::TodoRecordReducer;
use codex_rollout::RolloutItem;
use std::collections::HashMap;
use std::collections::HashSet;

pub use codex_protocol::todo_snapshot::RestoredTodo;
pub use codex_protocol::todo_snapshot::TodoProvenance;

type Identity = (String, String);

pub struct TodoHistoryRead {
    pub latest: Option<RestoredTodo>,
    pub read_warning: Option<String>,
    pub visible_items: HashSet<(String, String)>,
    pub plans: TodoRecordReducer,
}

/// Input has already been restricted to native visible lineage and child cutoffs.
pub(super) fn restore(history: &StoredThreadHistory) -> ThreadStoreResult<Option<RestoredTodo>> {
    let state = read_state(history)?;
    if let Some(warning) = state.read_warning {
        return Err(invalid(warning));
    }
    Ok(state.latest)
}

pub(super) fn read_state(history: &StoredThreadHistory) -> ThreadStoreResult<TodoHistoryRead> {
    let mut builder = ThreadHistoryBuilder::new();
    let mut candidates = TodoRecordReducer::new(history.thread_id);
    let mut pending = HashMap::<Identity, UpdatePlanArgs>::new();
    let mut conflicting_pending = HashSet::<Identity>::new();
    for (order, item) in history.items.iter().enumerate() {
        let changes = builder.handle_rollout_item_with_changes(item);
        for removed in changes.removed_turn_ids {
            candidates.discard_turn(&removed);
            pending.retain(|(turn, _), _| turn != &removed);
            conflicting_pending.retain(|(turn, _)| turn != &removed);
        }
        match item {
            RolloutItem::EventMsg {
                event: EventMsg::ItemCompleted(event),
                ..
            } => {
                let TurnItem::FunctionCallOutput(output) = &event.item else {
                    continue;
                };
                if candidates
                    .observe_recorded(
                        Some(event.thread_id),
                        &event.turn_id,
                        &output.id,
                        &output.name,
                        output.namespace.as_deref(),
                        &output.output,
                        order,
                    )
                    .map_err(invalid)?
                {
                    pending.remove(&(event.turn_id.clone(), output.id.clone()));
                }
            }
            RolloutItem::ResponseItem(envelope) => {
                let turn_id = envelope.item.turn_id().or_else(|| builder.active_turn_id());
                let Some(turn_id) = turn_id else {
                    continue;
                };
                match &envelope.item {
                    ResponseItem::FunctionCall {
                        name,
                        namespace: None,
                        call_id,
                        arguments,
                        ..
                    } if name == TODO_TOOL_NAME && arguments.len() <= MAX_TODO_SNAPSHOT_BYTES => {
                        if let Ok(args) = serde_json::from_str::<UpdatePlanArgs>(arguments.as_str())
                        {
                            let key = (turn_id.to_owned(), call_id.clone());
                            if conflicting_pending.contains(&key) {
                                continue;
                            }
                            if pending.get(&key).is_some_and(|previous| previous != &args) {
                                pending.remove(&key);
                                candidates.discard_reconstruction(turn_id, call_id);
                                conflicting_pending.insert(key);
                                continue;
                            }
                            pending.entry(key).or_insert(args);
                        }
                    }
                    ResponseItem::FunctionCallOutput {
                        call_id: Some(call_id),
                        name,
                        namespace: None,
                        output,
                        ..
                    } if name.as_deref().is_none_or(|name| name == TODO_TOOL_NAME) => {
                        let key = (turn_id.to_owned(), call_id.clone());
                        let Some(args) = pending.remove(&key) else {
                            continue;
                        };
                        if output.success == Some(false)
                            || output.text_content() != Some(PLAN_UPDATED_MESSAGE)
                        {
                            continue;
                        }
                        // Invalid lower-provenance reconstruction cannot disable
                        // otherwise readable canonical recorded history.
                        let _ = candidates.observe_reconstructed(turn_id, call_id, args, order);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    let turns = builder.finish();
    let visible_turns: HashSet<_> = turns.iter().map(|turn| turn.id.as_str()).collect();
    candidates.retain_turns(|turn| visible_turns.contains(turn));
    let visible_items = turns
        .iter()
        .flat_map(|turn| {
            turn.items
                .iter()
                .map(|item| (turn.id.clone(), item.id().to_owned()))
        })
        .filter(|(turn, item)| !candidates.is_unusable(turn, item))
        .collect();
    Ok(TodoHistoryRead {
        latest: candidates.latest(),
        read_warning: candidates.read_warning(),
        visible_items,
        plans: candidates,
    })
}

fn invalid(message: String) -> ThreadStoreError {
    ThreadStoreError::InvalidRequest { message }
}

#[cfg(test)]
mod tests {
    use super::*;
    use codex_protocol::items::FunctionCallOutputItem;
    use codex_protocol::models::FunctionCallOutputPayload;
    use codex_protocol::protocol::ItemCompletedEvent;
    use codex_protocol::protocol::ThreadRolledBackEvent;
    use codex_protocol::protocol::TurnStartedEvent;
    use serde_json::json;

    fn start(turn: &str) -> RolloutItem {
        RolloutItem::EventMsg(EventMsg::TurnStarted(TurnStartedEvent {
            turn_id: turn.to_owned(),
            turn_attribution: None,
            root_turn_id: None,
            trace_id: None,
            started_at: None,
            model_context_window: None,
            collaboration_mode_kind: Default::default(),
        }))
    }

    fn record(thread: ThreadId, turn: &str, id: &str, step: &str) -> RolloutItem {
        RolloutItem::EventMsg(EventMsg::ItemCompleted(ItemCompletedEvent {
            thread_id: thread,
            turn_id: turn.to_owned(),
            content_token_count: None,
            started_at_ms: None,
            completed_at_ms: 1,
            item: TurnItem::FunctionCallOutput(FunctionCallOutputItem {
                id: id.to_owned(),
                name: "update_plan".to_owned(),
                namespace: None,
                output: FunctionCallOutputBody::Text(
                    json!({
                        "type": "codex.todo_snapshot", "version": 1, "modelOutput": "Plan updated",
                        "explanation": null, "plan": [{"step": step, "status": "pending"}]
                    })
                    .to_string(),
                ),
            }),
        }))
    }

    fn history(thread: ThreadId, items: Vec<RolloutItem>) -> StoredThreadHistory {
        StoredThreadHistory {
            thread_id: thread,
            items,
            revision: None,
        }
    }

    #[test]
    fn native_rollback_restores_prior_plan() {
        let thread = ThreadId::default();
        let mut items = vec![
            start("one"),
            record(thread, "one", "a", "First"),
            start("two"),
            record(thread, "two", "b", "Second"),
        ];
        assert_eq!(
            restore(&history(thread, items.clone()))
                .unwrap()
                .unwrap()
                .args
                .plan[0]
                .step,
            "Second"
        );
        items.push(RolloutItem::EventMsg(EventMsg::ThreadRolledBack(
            ThreadRolledBackEvent { num_turns: 1 },
        )));
        assert_eq!(
            restore(&history(thread, items)).unwrap().unwrap().args.plan[0].step,
            "First"
        );
    }

    #[test]
    fn duplicate_delivery_cannot_replace_a_newer_distinct_update() {
        let thread = ThreadId::default();
        let first = record(thread, "one", "a", "Same text");
        let items = vec![
            start("one"),
            first.clone(),
            record(thread, "one", "b", "Same text"),
            first,
        ];
        assert_eq!(
            restore(&history(thread, items)).unwrap().unwrap().item_id,
            "b"
        );
    }

    #[test]
    fn conflicting_identity_is_excluded_without_losing_other_readable_plans() {
        let thread = ThreadId::default();
        let mut items = vec![
            start("prior"),
            record(thread, "prior", "safe", "Readable"),
            start("one"),
            record(thread, "one", "a", "First"),
            record(thread, "one", "a", "Changed"),
        ];
        let state = read_state(&history(thread, items.clone())).unwrap();
        assert_eq!(state.latest.unwrap().item_id, "safe");
        assert!(state.read_warning.unwrap().contains("conflicting"));
        assert!(
            !state
                .visible_items
                .contains(&("one".to_owned(), "a".to_owned()))
        );
        assert!(
            !state.plans.contains_accepted(
                "one",
                "a",
                &serde_json::from_value(json!({"plan": [{"step": "First", "status": "pending"}]}))
                    .unwrap()
            )
        );
        items.push(record(thread, "one", "later", "New complete snapshot"));
        let state = read_state(&history(thread, items.clone())).unwrap();
        assert_eq!(state.latest.unwrap().item_id, "later");
        assert!(state.read_warning.is_none());
        items.push(RolloutItem::EventMsg(EventMsg::ThreadRolledBack(
            ThreadRolledBackEvent { num_turns: 1 },
        )));
        let state = read_state(&history(thread, items)).unwrap();
        assert_eq!(state.latest.unwrap().item_id, "safe");
        assert!(
            state.read_warning.is_none(),
            "removed conflicts must not taint the surviving branch"
        );
    }

    fn legacy_pair(id: &str, result: &str) -> Vec<RolloutItem> {
        let call: ResponseItem = serde_json::from_value(json!({
            "type": "function_call", "name": "update_plan", "call_id": id,
            "arguments": "{\"plan\":[{\"step\":\"Recovered\",\"status\":\"in_progress\"}]}"
        }))
        .unwrap();
        let output = ResponseItem::FunctionCallOutput {
            id: None,
            call_id: Some(id.to_owned()),
            name: None,
            namespace: None,
            output: FunctionCallOutputPayload::from_text(result.to_owned()),
            internal_chat_message_metadata_passthrough: None,
        };
        vec![
            RolloutItem::ResponseItem(call.into()),
            RolloutItem::ResponseItem(output.into()),
        ]
    }

    #[test]
    fn later_successful_direct_pair_supersedes_older_record_with_honest_provenance() {
        let thread = ThreadId::default();
        let mut items = vec![
            start("one"),
            record(thread, "one", "a", "Old"),
            start("two"),
        ];
        items.extend(legacy_pair("b", "Plan updated"));
        let todo = restore(&history(thread, items)).unwrap().unwrap();
        assert_eq!(todo.args.plan[0].step, "Recovered");
        assert_eq!(todo.provenance, TodoProvenance::Reconstructed);
        assert_eq!(todo.source_thread_id, None);
    }

    #[test]
    fn failed_direct_pair_cannot_change_the_plan() {
        let thread = ThreadId::default();
        let mut items = vec![start("one"), record(thread, "one", "a", "Accepted")];
        items.extend(legacy_pair("b", "Tool failed"));
        let pair = legacy_pair("conflicting-pending", "Plan updated");
        items.push(pair[0].clone());
        let mut conflict = pair[0].clone();
        if let RolloutItem::ResponseItem(envelope) = &mut conflict {
            if let ResponseItem::FunctionCall { arguments, .. } = &mut envelope.item {
                *arguments = arguments.replace("Recovered", "Contradictory");
            }
        }
        items.push(conflict);
        items.push(pair[1].clone());
        assert_eq!(
            restore(&history(thread, items)).unwrap().unwrap().args.plan[0].step,
            "Accepted"
        );
    }

    #[test]
    fn inherited_user_fork_source_is_preserved_separately_from_owner() {
        let owner = ThreadId::from_string("00000000-0000-0000-0000-000000000001").unwrap();
        let ancestor = ThreadId::from_string("00000000-0000-0000-0000-000000000002").unwrap();
        let todo = restore(&history(
            owner,
            vec![start("one"), record(ancestor, "one", "a", "Inherited")],
        ))
        .unwrap()
        .unwrap();
        assert_eq!(todo.owner_thread_id, owner);
        assert_eq!(todo.source_thread_id, Some(ancestor));
    }

    #[test]
    fn raw_turn_metadata_cannot_promote_a_plan_outside_the_visible_branch() {
        let thread = ThreadId::default();
        let mut items = vec![start("one"), record(thread, "one", "a", "Accepted")];
        let mut pair = legacy_pair("b", "Plan updated");
        for item in &mut pair {
            if let RolloutItem::ResponseItem(envelope) = item {
                envelope.item.set_turn_id_if_missing("not-a-visible-turn");
            }
        }
        items.extend(pair);
        assert_eq!(
            restore(&history(thread, items)).unwrap().unwrap().args.plan[0].step,
            "Accepted"
        );
    }

    #[test]
    fn rollback_cannot_certify_a_removed_live_frontier() {
        let thread = ThreadId::default();
        let state = read_state(&history(
            thread,
            vec![
                start("one"),
                record(thread, "one", "a", "Accepted"),
                start("two"),
                record(thread, "two", "b", "Removed"),
                RolloutItem::EventMsg(EventMsg::ThreadRolledBack(ThreadRolledBackEvent {
                    num_turns: 1,
                })),
            ],
        ))
        .unwrap();
        assert!(
            !state
                .visible_items
                .contains(&("two".to_owned(), "b".to_owned()))
        );
        assert_eq!(state.latest.unwrap().item_id, "a");
    }

    #[test]
    fn recorded_identity_cannot_rewrite_conflicting_successful_legacy_evidence() {
        let thread = ThreadId::default();
        let mut items = vec![start("one")];
        items.extend(legacy_pair("a", "Plan updated"));
        items.push(record(thread, "one", "a", "Conflicting record"));
        let state = read_state(&history(thread, items)).unwrap();
        assert!(state.latest.is_none());
        assert!(state.read_warning.unwrap().contains("conflicting"));
        // A future snapshot must not make an older, independently readable
        // complete snapshot disappear. A later usable snapshot supersedes it.
        let mut future = record(thread, "future", "future-call", "Future");
        if let RolloutItem::EventMsg {
            event: EventMsg::ItemCompleted(event),
            ..
        } = &mut future
        {
            if let TurnItem::FunctionCallOutput(output) = &mut event.item {
                if let FunctionCallOutputBody::Text(text) = &mut output.output {
                    *text = text.replace("\"version\":1", "\"version\":2");
                }
            }
        }
        let mut items = vec![
            start("one"),
            record(thread, "one", "safe", "Readable"),
            start("future"),
            future,
        ];
        let state = read_state(&history(thread, items.clone())).unwrap();
        assert_eq!(state.latest.unwrap().item_id, "safe");
        assert!(state.read_warning.unwrap().contains("could not be read"));
        assert!(
            !state
                .visible_items
                .contains(&("future".to_owned(), "future-call".to_owned()))
        );
        items.push(record(thread, "future", "new", "Readable again"));
        let state = read_state(&history(thread, items)).unwrap();
        assert_eq!(state.latest.unwrap().item_id, "new");
        assert!(state.read_warning.is_none());
    }
}
