//! One ordered acceptance point for durable checklist records and legacy live fanout.

use super::session::Session;
use super::turn_context::TurnContext;
use codex_protocol::items::FunctionCallOutputItem;
use codex_protocol::items::TurnItem;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::plan_tool::UpdatePlanArgs;
use codex_protocol::protocol::EventMsg;
use codex_protocol::todo_snapshot::TODO_TOOL_NAME;
use codex_protocol::todo_snapshot::TodoSnapshot;
use codex_protocol::todo_snapshot::TodoSnapshotError;

/// Thread scoped, including nested tools and invocations dispatched across turn boundaries.
#[derive(Default)]
struct TodoApplicationOrder(tokio::sync::Mutex<()>);

impl Session {
    pub(crate) async fn record_todo_update(
        &self,
        turn: &TurnContext,
        call_id: String,
        args: UpdatePlanArgs,
    ) -> Result<(), TodoSnapshotError> {
        let encoded = TodoSnapshot::new(args.clone())?.encode()?;
        let ordering = self
            .services
            .thread_extension_data
            .get_or_init(TodoApplicationOrder::default);
        let _accepted_order = ordering.0.lock().await;
        self.emit_turn_item_completed(
            turn,
            TurnItem::FunctionCallOutput(FunctionCallOutputItem {
                id: call_id,
                name: TODO_TOOL_NAME.to_owned(),
                namespace: None,
                output: FunctionCallOutputBody::Text(encoded),
            }),
        )
        .await;
        // Stock clients retain their existing notification. Capable clients use
        // the identity-bearing completed item, never content-equality matching.
        self.send_event(turn, EventMsg::PlanUpdate(args)).await;
        Ok(())
    }
}
