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
