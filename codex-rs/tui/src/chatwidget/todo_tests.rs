use super::*;
use codex_protocol::plan_tool::PlanItemArg;
use codex_protocol::plan_tool::StepStatus;

fn owner() -> ThreadId {
    ThreadId::from_string("00000000-0000-0000-0000-000000000001").unwrap()
}

fn record(id: &str) -> RecordedTodo {
    RecordedTodo {
        owner_thread_id: owner().to_string(),
        source_thread_id: None,
        turn_id: "turn".to_owned(),
        item_id: id.to_owned(),
        args: UpdatePlanArgs {
            explanation: None,
            plan: vec![PlanItemArg {
                step: "Same text".to_owned(),
                status: StepStatus::Pending,
            }],
        },
        provenance: TodoRecordProvenance::Recorded,
    }
}

fn response(latest: Option<RecordedTodo>) -> ThreadTodoReadResponse {
    ThreadTodoReadResponse {
        thread_id: owner().to_string(),
        snapshot_version: 1,
        latest,
        coverage: TodoHistoryCoverage::RecordedHistoryUnverified,
        update_plan_enabled: Some(true),
        read_error: None,
        history_mode: Some(codex_app_server_protocol::ThreadHistoryMode::Legacy),
        covered_frontier: None,
        covered_plan: None,
    }
}

#[test]
fn equal_text_from_distinct_operations_renders_twice_but_duplicate_delivery_does_not() {
    let mut state = TodoPresentation::default();
    state.bind(owner(), Some(1));
    assert!(state.observe(record("a"), true).unwrap());
    assert!(state.observe(record("b"), true).unwrap());
    assert!(!state.observe(record("a"), true).unwrap());
    assert_eq!(state.latest.unwrap().item_id, "b");
}

#[test]
fn first_live_delivery_can_update_current_state_after_historical_rendering() {
    let mut state = TodoPresentation::default();
    let generation = state.bind(owner(), Some(1));
    let saved = state
        .restore(generation, response(Some(record("b"))))
        .unwrap()
        .unwrap();
    assert!(state.observe(saved, false).unwrap());
    assert!(state.observe(record("a"), true).unwrap());
    assert!(!state.observe(record("b"), true).unwrap());
    assert_eq!(state.latest.as_ref().unwrap().item_id, "b");
    assert!(!state.observe(record("a"), true).unwrap());
    assert_eq!(state.latest.unwrap().item_id, "b");
}

#[test]
fn older_history_and_late_read_cannot_replace_observed_live_acceptance() {
    let mut state = TodoPresentation::default();
    let generation = state.bind(owner(), Some(1));
    state.observe(record("live"), true).unwrap();
    state.observe(record("old-page"), false).unwrap();
    assert!(
        state
            .restore(generation, response(Some(record("old-read"))))
            .unwrap()
            .is_none()
    );
    assert_eq!(state.latest.unwrap().item_id, "live");
}

fn covered_response(
    state: &TodoPresentation,
    latest: Option<RecordedTodo>,
) -> ThreadTodoReadResponse {
    let mut value = response(latest);
    value.covered_frontier = state.read_frontier.clone();
    value.covered_plan = state.read_plan.as_ref().map(|plan| TodoHistoryFrontier {
        turn_id: plan.turn_id.clone(),
        item_id: plan.item_id.clone(),
    });
    value
}

#[test]
fn reconnect_requires_the_previously_observed_plan_and_native_frontier() {
    let mut state = TodoPresentation::default();
    state.bind(owner(), Some(1));
    state.observe(record("accepted"), true).unwrap();
    state.frontier = Some(TodoHistoryFrontier {
        turn_id: "turn".to_owned(),
        item_id: "saved-item".to_owned(),
    });
    let generation = state.bind(owner(), Some(1));
    assert!(
        state
            .restore(generation, response(Some(record("old"))))
            .unwrap()
            .is_none()
    );
    assert_eq!(state.latest.as_ref().unwrap().item_id, "accepted");
    assert!(state.needs_refresh);
    let proof = covered_response(&state, Some(record("newer-saved")));
    state.restore(generation, proof).unwrap();
    assert_eq!(state.latest.as_ref().unwrap().item_id, "newer-saved");
}

#[test]
fn delayed_live_notifications_cannot_promote_over_a_newer_saved_snapshot() {
    let mut state = TodoPresentation::default();
    let generation = state.bind(owner(), Some(1));
    state
        .restore(generation, response(Some(record("c"))))
        .unwrap();
    state.observe(record("b"), true).unwrap();
    assert_eq!(state.latest.as_ref().unwrap().item_id, "c");
    assert!(state.needs_refresh);
    state.observe(record("c"), true).unwrap();
    assert!(!state.read_ahead_of_live);
    state.observe(record("d"), true).unwrap();
    assert_eq!(state.latest.as_ref().unwrap().item_id, "d");
}

#[test]
fn changed_history_generation_rejects_a_late_pre_rollback_read() {
    let mut state = TodoPresentation::default();
    let generation = state.bind(owner(), Some(1));
    state.observe(record("removed"), true).unwrap();
    state = TodoPresentation::default();
    let current = state.bind(owner(), Some(1));
    assert!(
        state
            .restore(generation, response(Some(record("removed"))))
            .unwrap()
            .is_none()
    );
    state
        .restore(current, response(Some(record("surviving"))))
        .unwrap();
    assert_eq!(state.latest.as_ref().unwrap().item_id, "surviving");
}

#[test]
fn native_rollout_change_rebases_removed_frontiers_but_missing_identity_does_not() {
    let mut state = TodoPresentation::default();
    let old = state.bind_source(owner(), Some(1), Some("original-native-rollout".to_owned()));
    state.observe(record("removed-plan"), true).unwrap();
    state.bind_source(owner(), Some(1), None);
    assert!(
        state.read_plan.is_some(),
        "absence of a path is not rollback evidence"
    );
    state.bind_source(owner(), Some(1), Some("original-native-rollout".to_owned()));
    assert!(
        state.read_plan.is_some(),
        "ordinary reconnect must keep write-lag protection"
    );
    let fresh = state.bind_source(owner(), Some(1), Some("native-reverted-rollout".to_owned()));
    assert!(state.read_plan.is_none());
    assert!(state.read_frontier.is_none());
    assert!(
        state
            .restore(old, response(Some(record("removed-plan"))))
            .unwrap()
            .is_none()
    );
    state
        .restore(fresh, response(Some(record("surviving-plan"))))
        .unwrap();
    assert_eq!(state.latest.unwrap().item_id, "surviving-plan");
}

#[test]
fn incomplete_or_legacy_live_state_cannot_be_certified_by_an_older_saved_read() {
    let mut state = TodoPresentation::default();
    let generation = state.bind(owner(), None);
    state.legacy_live = Some(record("unidentified-live").args);
    assert!(
        state
            .restore(generation, response(Some(record("old"))))
            .unwrap()
            .is_none()
    );
    assert!(state.latest.is_none());
    assert!(state.unavailable.is_some());
    state.legacy_live = None;
    state.read_invalidated = true;
    assert!(
        state
            .restore(generation, response(Some(record("old"))))
            .unwrap()
            .is_none()
    );
    assert!(state.needs_refresh);
}

#[test]
fn superseded_request_and_foreign_response_are_not_applied() {
    let mut state = TodoPresentation::default();
    let old = state.bind(owner(), Some(1));
    let current = state.bind(owner(), Some(1));
    assert!(
        state
            .restore(old, response(Some(record("stale"))))
            .unwrap()
            .is_none()
    );
    let mut wrong = response(Some(record("wrong")));
    wrong.thread_id = "00000000-0000-0000-0000-000000000002".to_owned();
    assert!(state.restore(current, wrong).unwrap().is_none());
    assert!(state.latest.is_none());
}

#[test]
fn unknown_backend_and_unavailable_history_never_become_verified_empty_state() {
    let mut state = TodoPresentation::default();
    let generation = state.bind(owner(), None);
    assert!(!state.canonical_live());
    let mut unavailable = response(None);
    unavailable.coverage = TodoHistoryCoverage::Unavailable;
    state.restore(generation, unavailable).unwrap();
    assert!(state.unavailable.is_some());
    state.version = Some(2);
    assert!(!state.canonical_live());
    let mut readable = response(Some(record("last-readable")));
    readable.read_error = Some("A newer record could not be read.".to_owned());
    state.restore(generation, readable).unwrap();
    assert_eq!(state.latest.as_ref().unwrap().item_id, "last-readable");
    assert!(state.unavailable.as_ref().unwrap().contains("newer"));
    assert!(!state.live_observed);
}

#[test]
fn conflicting_identity_is_an_error_and_explicit_empty_plan_is_preserved() {
    let mut state = TodoPresentation::default();
    state.bind(owner(), Some(1));
    state.observe(record("a"), true).unwrap();
    let mut conflict = record("a");
    conflict.args.plan.clear();
    assert!(state.observe(conflict, true).is_err());
    let mut clear = record("clear");
    clear.args.plan.clear();
    assert!(state.observe(clear, true).unwrap());
    assert!(state.latest.unwrap().args.plan.is_empty());
}

#[test]
fn paged_projection_keeps_turn_identity_and_renders_the_actual_checklist_at_multiple_widths() {
    let output = codex_protocol::models::FunctionCallOutputBody::Text(
        TodoSnapshot::new(record("same-call").args)
            .unwrap()
            .encode()
            .unwrap(),
    );
    let items = ["turn-a", "turn-b"].map(|turn| {
        (
            turn.to_owned(),
            ThreadItemPayload::FunctionCallOutput {
                id: "same-call".to_owned(),
                name: "update_plan".to_owned(),
                namespace: None,
                output: output.clone(),
            },
        )
    });
    let cells = crate::thread_transcript::thread_items_to_transcript_cells_with_turns(
        Some(owner()),
        std::path::Path::new("."),
        items,
        crate::thread_transcript::RawReasoningVisibility::Hidden,
        None,
    );
    assert_eq!(cells.len(), 2);
    assert_ne!(cells[0].activity_ids(), cells[1].activity_ids());
    for width in [12, 80] {
        let text = cells[0]
            .display_lines(width)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(words.contains("Recorded Plan"));
        assert!(words.contains("Same text"));
    }
}

#[tokio::test]
async fn restored_current_detail_does_not_replace_or_duplicate_the_chronological_record() {
    let (mut widget, _, mut events, _ops) =
        crate::chatwidget::tests::make_chatwidget_manual_with_sender().await;
    widget.thread_id = Some(owner());
    let saved = record("source-plan");
    let generation = widget.begin_todo_restore(owner(), Some(1));
    widget.finish_todo_restore(generation, Ok(response(Some(saved.clone()))));
    let mut count = 0;
    let mut restored_identity = None;
    while let Ok(event) = events.try_recv() {
        if let AppEvent::InsertHistoryCell(cell) = event {
            if cell.as_any().is::<history_cell::PlanUpdateCell>() {
                count += 1;
                restored_identity = Some(cell.activity_ids());
                for width in [12, 80] {
                    let text = cell
                        .display_lines(width)
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(" ");
                    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    assert!(words.contains("Latest recorded plan"));
                    assert!(words.contains("Same text"));
                }
            }
        }
    }
    assert_eq!(
        count, 1,
        "the restored checklist must be visible automatically"
    );
    widget.finish_todo_restore(generation, Ok(response(Some(saved.clone()))));
    while let Ok(event) = events.try_recv() {
        if let AppEvent::InsertHistoryCell(cell) = event {
            assert!(
                !cell.as_any().is::<history_cell::PlanUpdateCell>(),
                "repeated reads must not insert another derived view"
            );
        }
    }
    widget.show_status(None);
    let report = widget.active_status.upgrade().unwrap();
    assert!(
        report.tabs(80)[2]
            .lines
            .iter()
            .any(|line| line.to_string().contains("Same text"))
    );
    for _ in 0..2 {
        widget.replay_thread_item(
            ThreadItemPayload::FunctionCallOutput {
                id: saved.item_id.clone(),
                name: "update_plan".to_owned(),
                namespace: None,
                output: codex_protocol::models::FunctionCallOutputBody::Text(
                    TodoSnapshot::new(saved.args.clone())
                        .unwrap()
                        .encode()
                        .unwrap(),
                ),
            },
            saved.turn_id.clone(),
            ReplayKind::ThreadSnapshot,
        );
    }
    while let Ok(event) = events.try_recv() {
        if let AppEvent::InsertHistoryCell(cell) = event {
            if cell.as_any().is::<history_cell::PlanUpdateCell>() {
                count += 1;
                assert_ne!(Some(cell.activity_ids()), restored_identity);
            }
        }
    }
    assert_eq!(
        count, 2,
        "the actual source row must render once in replay order"
    );
}

#[tokio::test]
async fn native_status_detail_keeps_long_plan_steps_and_narrow_layout_accessible() {
    let (mut widget, _, _events, _ops) =
        crate::chatwidget::tests::make_chatwidget_manual_with_sender().await;
    widget.thread_id = Some(owner());
    let mut saved = record("long-source");
    saved.provenance = TodoRecordProvenance::Reconstructed;
    saved.args.plan = (0..100)
        .map(|index| PlanItemArg {
            step: format!("row {index} end"),
            status: if index == 0 {
                StepStatus::Completed
            } else {
                StepStatus::Pending
            },
        })
        .collect();
    let generation = widget.begin_todo_restore(owner(), Some(1));
    let mut historical = response(Some(saved));
    historical.update_plan_enabled = Some(false);
    widget.finish_todo_restore(generation, Ok(historical));
    widget.show_status(None);
    let report = widget.active_status.upgrade().unwrap();
    for width in [12, 80] {
        let tabs = report.tabs(width);
        let session = &tabs[2];
        assert!(
            session
                .fields
                .iter()
                .any(|(_, field)| field.id == crate::status::StatusFieldId::TodoStep(99))
        );
        let text = session
            .lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" ");
        let compact = text
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect::<String>();
        assert!(compact.contains("Reconstructed"));
        assert!(compact.contains("disabled"));
        assert!(
            text.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .contains("row 99 end")
        );
        assert!(
            session
                .lines
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| span
                    .style
                    .add_modifier
                    .contains(ratatui::style::Modifier::CROSSED_OUT))
        );
    }
}
