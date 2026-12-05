//! Derived checklist state from the complete effective native history.

use crate::JsonSchema;
use crate::TS;
use codex_protocol::plan_tool::UpdatePlanArgs;
use serde::Deserialize;
use serde::Serialize;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadTodoReadParams {
    pub thread_id: String,
    #[serde(default)]
    pub required_frontier: Option<TodoHistoryFrontier>,
    #[serde(default)]
    pub required_plan: Option<RecordedTodo>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct TodoHistoryFrontier {
    pub turn_id: String,
    pub item_id: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadTodoReadResponse {
    pub thread_id: String,
    pub snapshot_version: u32,
    pub latest: Option<RecordedTodo>,
    pub coverage: TodoHistoryCoverage,
    /// Configuration enablement in the loaded runtime; not a promise that a
    /// particular turn, collaboration mode or tool router exposes update_plan.
    pub update_plan_enabled: Option<bool>,
    pub read_error: Option<String>,
    #[serde(default)]
    pub history_mode: Option<super::ThreadHistoryMode>,
    #[serde(default)]
    pub covered_frontier: Option<TodoHistoryFrontier>,
    #[serde(default)]
    pub covered_plan: Option<TodoHistoryFrontier>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum TodoHistoryCoverage {
    /// The effective stored history was read completely. Older writers could
    /// omit updates, so this never certifies historical currency or authorship.
    RecordedHistoryUnverified,
    Unavailable,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct RecordedTodo {
    pub owner_thread_id: String,
    pub source_thread_id: Option<String>,
    pub turn_id: String,
    pub item_id: String,
    pub args: UpdatePlanArgs,
    pub provenance: TodoRecordProvenance,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum TodoRecordProvenance {
    Recorded,
    Reconstructed,
}
