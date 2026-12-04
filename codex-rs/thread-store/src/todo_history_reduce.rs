use crate::StoredThreadHistory;
use crate::ThreadStoreError;
use crate::ThreadStoreResult;
use codex_app_server_protocol::ThreadHistoryBuilder;
use codex_protocol::ThreadId;
use codex_protocol::items::TurnItem;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::ResponseItem;
use codex_protocol::plan_tool::UpdatePlanArgs;
use codex_protocol::protocol::EventMsg;
use codex_protocol::todo_snapshot::MAX_TODO_SNAPSHOT_BYTES;
use codex_protocol::todo_snapshot::PLAN_UPDATED_MESSAGE;
use codex_protocol::todo_snapshot::TODO_TOOL_NAME;
use codex_protocol::todo_snapshot::TodoSnapshot;
use codex_rollout::RolloutItem;
use serde::Deserialize;
use serde::Serialize;
use std::collections::HashMap;
use std::collections::HashSet;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TodoProvenance {
    /// Recognized saved record; its shape does not authenticate its historical writer.
    Recorded,
    Reconstructed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoredTodo {
    pub owner_thread_id: ThreadId,
    pub source_thread_id: Option<ThreadId>,
    pub turn_id: String,
    pub item_id: String,
    pub args: UpdatePlanArgs,
    pub provenance: TodoProvenance,
}

type Identity = (String, String);

struct Candidate {
    order: usize,
    encoded: String,
    todo: RestoredTodo,
}

/// Input has already been restricted to native visible lineage and child cutoffs.
pub(super) fn restore(history: &StoredThreadHistory) -> ThreadStoreResult<Option<RestoredTodo>> {
    let mut builder = ThreadHistoryBuilder::new();
    let mut candidates = HashMap::<Identity, Candidate>::new();
    let mut pending = HashMap::<Identity, UpdatePlanArgs>::new();
    for (order, item) in history.items.iter().enumerate() {
        let changes = builder.handle_rollout_item_with_changes(item);
        for removed in changes.removed_turn_ids {
            candidates.retain(|(turn, _), _| turn != &removed);
            pending.retain(|(turn, _), _| turn != &removed);
        }
        match item {
            RolloutItem::EventMsg {
                event: EventMsg::ItemCompleted(event),
                ..
            } => {
                let TurnItem::FunctionCallOutput(output) = &event.item else {
                    continue;
                };
                let FunctionCallOutputBody::Text(text) = &output.output else {
                    continue;
                };
                let Some(snapshot) =
                    TodoSnapshot::decode(&output.name, output.namespace.as_deref(), text)
                        .map_err(|error| invalid(format!("unusable recorded todo: {error}")))?
                else {
                    continue;
                };
                let key = (event.turn_id.clone(), output.id.clone());
                let encoded = snapshot
                    .encode()
                    .map_err(|error| invalid(error.to_string()))?;
                if let Some(existing) = candidates.get(&key)
                    && existing.todo.provenance == TodoProvenance::Recorded
                {
                    if existing.encoded != encoded {
                        return Err(invalid("completed todo item changed its result".to_owned()));
                    }
                    continue;
                }
                pending.remove(&key);
                candidates.insert(
                    key,
                    Candidate {
                        order,
                        encoded,
                        todo: RestoredTodo {
                            owner_thread_id: history.thread_id,
                            source_thread_id: Some(event.thread_id),
                            turn_id: event.turn_id.clone(),
                            item_id: output.id.clone(),
                            args: snapshot.args,
                            provenance: TodoProvenance::Recorded,
                        },
                    },
                );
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
                            pending.insert((turn_id.to_owned(), call_id.clone()), args);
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
                            || candidates.get(&key).is_some_and(|candidate| {
                                candidate.todo.provenance == TodoProvenance::Recorded
                            })
                        {
                            continue;
                        }
                        let snapshot =
                            TodoSnapshot::new(args).map_err(|error| invalid(error.to_string()))?;
                        let encoded = snapshot
                            .encode()
                            .map_err(|error| invalid(error.to_string()))?;
                        if candidates.contains_key(&key) {
                            return Err(invalid(
                                "ambiguous repeated legacy todo call identity".to_owned(),
                            ));
                        }
                        candidates.insert(
                            key,
                            Candidate {
                                order,
                                encoded,
                                todo: RestoredTodo {
                                    owner_thread_id: history.thread_id,
                                    source_thread_id: None,
                                    turn_id: turn_id.to_owned(),
                                    item_id: call_id.clone(),
                                    args: snapshot.args,
                                    provenance: TodoProvenance::Reconstructed,
                                },
                            },
                        );
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    let visible_turns: HashSet<_> = builder.finish().into_iter().map(|turn| turn.id).collect();
    Ok(candidates
        .into_values()
        .filter(|candidate| visible_turns.contains(&candidate.todo.turn_id))
        .max_by_key(|candidate| candidate.order)
        .map(|candidate| candidate.todo))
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
    fn conflicting_completed_identity_fails_instead_of_rewriting_history() {
        let thread = ThreadId::default();
        let items = vec![
            start("one"),
            record(thread, "one", "a", "First"),
            record(thread, "one", "a", "Changed"),
        ];
        assert!(restore(&history(thread, items)).is_err());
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
}
