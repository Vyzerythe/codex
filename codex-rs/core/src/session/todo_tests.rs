//! Exercise the real session publication path, rather than a substitute event sink.

use super::*;
use crate::session::tests::make_session_and_context_with_rx;
use codex_protocol::plan_tool::PlanItemArg;
use codex_protocol::plan_tool::StepStatus;
use codex_protocol::todo_snapshot::MAX_TODO_SNAPSHOT_BYTES;

fn plan(step: &str) -> UpdatePlanArgs {
    UpdatePlanArgs {
        explanation: None,
        plan: vec![PlanItemArg {
            step: step.to_owned(),
            status: StepStatus::InProgress,
        }],
    }
}

#[tokio::test]
async fn concurrent_acceptance_orders_canonical_records_before_fanout_and_rejects_rewrites() {
    let (session, turn, rx) = make_session_and_context_with_rx().await;
    let first = plan("First");
    let second = plan("Second");
    let (a, b) = tokio::join!(
        session.record_todo_update(&turn, "call-a".to_owned(), first.clone()),
        session.record_todo_update(&turn, "call-b".to_owned(), second.clone()),
    );
    a.unwrap();
    b.unwrap();
    let mut published = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if matches!(
            event.msg,
            EventMsg::ItemCompleted(_) | EventMsg::PlanUpdate(_)
        ) {
            published.push(event.msg);
        }
    }
    assert_eq!(published.len(), 4);
    let mut ids = Vec::new();
    let mut latest = None;
    for pair in published.chunks_exact(2) {
        let EventMsg::ItemCompleted(completed) = &pair[0] else {
            panic!("canonical record must precede legacy fanout");
        };
        let TurnItem::FunctionCallOutput(item) = &completed.item else {
            panic!("expected durable function output");
        };
        let FunctionCallOutputBody::Text(text) = &item.output else {
            panic!("expected self-describing text envelope");
        };
        let snapshot = TodoSnapshot::decode(&item.name, item.namespace.as_deref(), text)
            .unwrap()
            .unwrap();
        let EventMsg::PlanUpdate(legacy) = &pair[1] else {
            panic!("legacy fanout must follow the same acceptance");
        };
        assert_eq!(&snapshot.args, legacy);
        ids.push(item.id.clone());
        latest = Some((item.id.clone(), snapshot.args));
    }
    ids.sort();
    assert_eq!(ids, ["call-a", "call-b"]);
    let restored = session
        .todo_context_state(&turn, true, true)
        .await
        .latest
        .unwrap();
    let (id, args) = latest.unwrap();
    assert_eq!(restored.item_id, id);
    assert_eq!(restored.args, args);
    session
        .record_todo_update(&turn, "call-a".to_owned(), first)
        .await
        .unwrap();
    assert!(
        session
            .record_todo_update(&turn, "call-a".to_owned(), plan("Rewrite"))
            .await
            .is_err()
    );
    assert!(rx.try_recv().is_err());
    assert_eq!(
        session
            .todo_context_state(&turn, true, true)
            .await
            .latest
            .unwrap(),
        restored
    );
}

#[tokio::test]
async fn oversized_update_has_no_accepted_record_or_live_fanout() {
    let (session, turn, rx) = make_session_and_context_with_rx().await;
    let oversized = plan(&"x".repeat(MAX_TODO_SNAPSHOT_BYTES));
    assert!(
        session
            .record_todo_update(&turn, "too-large".to_owned(), oversized)
            .await
            .is_err()
    );
    assert!(rx.try_recv().is_err());
    let ordering = session
        .services
        .thread_extension_data
        .get_or_init(TodoApplicationOrder::default);
    let state = ordering.0.lock().await;
    assert!(state.latest.is_none());
    assert!(state.accepted.is_empty());
}

#[tokio::test]
async fn actual_step_assembly_includes_the_complete_accepted_todo_section() {
    let (session, turn, _rx) = make_session_and_context_with_rx().await;
    session
        .record_todo_update(
            &turn,
            "nested-native-call".to_owned(),
            plan("From actual assembly"),
        )
        .await
        .unwrap();
    let step = crate::session::step_context::StepContext::for_test(std::sync::Arc::clone(&turn));
    let world = session
        .build_world_state_for_step(&step, true)
        .await
        .unwrap();
    let (snapshot, _) = world.render_full();
    let saved = snapshot.into_object();
    assert_eq!(
        saved[TODO_SECTION_ID]["latest"]["item_id"],
        "nested-native-call"
    );
    assert_eq!(
        saved[TODO_SECTION_ID]["latest"]["args"]["plan"][0]["step"],
        "From actual assembly"
    );
}
