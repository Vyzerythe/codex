//! Versioned, complete accepted checklist records inside the existing tool-output item.
//! Recognition establishes a format, never producer authentication or task completion.

use crate::ThreadId;
use crate::models::FunctionCallOutputBody;
use crate::plan_tool::PlanItemArg;
use crate::plan_tool::UpdatePlanArgs;
use serde::Deserialize;
use serde::Serialize;
use std::collections::HashMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TodoProvenance {
    /// Recognized format; not authentication of the historical writer.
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

struct OrderedTodo {
    order: usize,
    todo: RestoredTodo,
}

/// Shared identity/order reducer. Callers supply native effective-history order
/// and restrict ownership/lineage before feeding records; text is never recency.
pub struct TodoRecordReducer {
    owner: ThreadId,
    records: HashMap<(String, String), OrderedTodo>,
    unusable: HashMap<(String, String), (usize, bool)>,
}

impl TodoRecordReducer {
    pub fn new(owner: ThreadId) -> Self {
        Self {
            owner,
            records: HashMap::new(),
            unusable: HashMap::new(),
        }
    }

    pub fn discard_turn(&mut self, turn: &str) {
        self.records.retain(|(id, _), _| id != turn);
        self.unusable.retain(|(id, _), _| id != turn);
    }

    pub fn retain_turns(&mut self, visible: impl Fn(&str) -> bool) {
        self.records.retain(|(turn, _), _| visible(turn));
        self.unusable.retain(|(turn, _), _| visible(turn));
    }

    pub fn discard_reconstruction(&mut self, turn: &str, id: &str) {
        let key = (turn.to_owned(), id.to_owned());
        if self
            .records
            .get(&key)
            .is_some_and(|record| record.todo.provenance == TodoProvenance::Reconstructed)
        {
            self.records.remove(&key);
        }
    }

    pub fn observe_recorded(
        &mut self,
        source: Option<ThreadId>,
        turn: &str,
        id: &str,
        name: &str,
        namespace: Option<&str>,
        output: &FunctionCallOutputBody,
        order: usize,
    ) -> Result<bool, String> {
        let FunctionCallOutputBody::Text(text) = output else {
            return Ok(false);
        };
        let snapshot = match TodoSnapshot::decode(name, namespace, text) {
            Ok(None) => return Ok(false),
            Ok(Some(snapshot)) => snapshot,
            Err(_) => {
                self.mark_unusable(turn, id, order, false);
                return Ok(true);
            }
        };
        self.insert(
            source,
            turn,
            id,
            snapshot.args,
            TodoProvenance::Recorded,
            order,
        )?;
        Ok(true)
    }

    pub fn observe_reconstructed(
        &mut self,
        turn: &str,
        id: &str,
        args: UpdatePlanArgs,
        order: usize,
    ) -> Result<(), String> {
        TodoSnapshot::new(args.clone()).map_err(|error| error.to_string())?;
        self.insert(None, turn, id, args, TodoProvenance::Reconstructed, order)
    }

    fn insert(
        &mut self,
        source: Option<ThreadId>,
        turn: &str,
        id: &str,
        args: UpdatePlanArgs,
        provenance: TodoProvenance,
        order: usize,
    ) -> Result<(), String> {
        let key = (turn.to_owned(), id.to_owned());
        if self.unusable.contains_key(&key) {
            return Ok(());
        }
        if let Some(previous) = self.records.get_mut(&key) {
            if previous.todo.args != args {
                self.mark_unusable(turn, id, order, true);
                return Ok(());
            }
            if provenance == TodoProvenance::Recorded
                && previous.todo.provenance == TodoProvenance::Reconstructed
            {
                previous.todo.provenance = provenance;
                previous.todo.source_thread_id = source;
            }
            // Re-delivery or stronger provenance does not reapply the operation.
            return Ok(());
        }
        self.records.insert(
            key,
            OrderedTodo {
                order,
                todo: RestoredTodo {
                    owner_thread_id: self.owner,
                    source_thread_id: source,
                    turn_id: turn.to_owned(),
                    item_id: id.to_owned(),
                    args,
                    provenance,
                },
            },
        );
        Ok(())
    }

    fn mark_unusable(&mut self, turn: &str, id: &str, order: usize, conflict: bool) {
        let key = (turn.to_owned(), id.to_owned());
        let order = self
            .records
            .remove(&key)
            .map_or(order, |previous| previous.order.min(order));
        self.unusable
            .entry(key)
            .and_modify(|marker| {
                marker.0 = marker.0.min(order);
                marker.1 |= conflict;
            })
            .or_insert((order, conflict));
    }

    pub fn is_unusable(&self, turn: &str, id: &str) -> bool {
        self.unusable
            .contains_key(&(turn.to_owned(), id.to_owned()))
    }

    /// Complete snapshots supersede earlier unreadable operations, but a
    /// quarantined identity can never prove an observed live result was saved.
    pub fn read_warning(&self) -> Option<String> {
        let latest = self.records.values().map(|record| record.order).max();
        let marker = self.unusable.values().max_by_key(|(order, _)| *order)?;
        if latest.is_some_and(|order| order > marker.0) {
            return None;
        }
        Some(
            if marker.1 {
                "Latest readable plan; a newer todo identity has conflicting results."
            } else {
                "Latest readable plan; a newer todo record could not be read."
            }
            .to_owned(),
        )
    }

    pub fn contains_recorded(&self, turn: &str, id: &str, args: &UpdatePlanArgs) -> bool {
        self.records
            .get(&(turn.to_owned(), id.to_owned()))
            .is_some_and(|record| {
                record.todo.provenance == TodoProvenance::Recorded && &record.todo.args == args
            })
    }

    pub fn contains_accepted(&self, turn: &str, id: &str, args: &UpdatePlanArgs) -> bool {
        self.records
            .get(&(turn.to_owned(), id.to_owned()))
            .is_some_and(|record| &record.todo.args == args)
    }

    pub fn latest(&self) -> Option<RestoredTodo> {
        self.records
            .values()
            .max_by_key(|record| record.order)
            .map(|record| record.todo.clone())
    }
}

pub const TODO_TOOL_NAME: &str = "update_plan";
pub const TODO_SNAPSHOT_TYPE: &str = "codex.todo_snapshot";
pub const TODO_SNAPSHOT_VERSION: u32 = 1;
pub const PLAN_UPDATED_MESSAGE: &str = "Plan updated";
pub const MAX_TODO_SNAPSHOT_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug)]
pub struct TodoSnapshot {
    pub args: UpdatePlanArgs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TodoSnapshotError {
    TooLarge,
    Malformed,
    UnsupportedVersion(u32),
}

impl std::fmt::Display for TodoSnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge => write!(f, "todo snapshot exceeds {MAX_TODO_SNAPSHOT_BYTES} bytes"),
            Self::Malformed => f.write_str("invalid todo snapshot"),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported todo snapshot version {version}")
            }
        }
    }
}

impl std::error::Error for TodoSnapshotError {}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSnapshot {
    #[serde(rename = "type")]
    kind: String,
    version: u32,
    #[serde(rename = "modelOutput")]
    model_output: String,
    #[serde(default)]
    explanation: Option<String>,
    plan: Vec<PlanItemArg>,
}

impl TodoSnapshot {
    /// Reject before accepting the operation; never save a clipped complete plan.
    pub fn new(args: UpdatePlanArgs) -> Result<Self, TodoSnapshotError> {
        let snapshot = Self { args };
        snapshot.encode()?;
        Ok(snapshot)
    }

    pub fn encode(&self) -> Result<String, TodoSnapshotError> {
        let text = serde_json::to_string(&WireSnapshot {
            kind: TODO_SNAPSHOT_TYPE.to_owned(),
            version: TODO_SNAPSHOT_VERSION,
            model_output: PLAN_UPDATED_MESSAGE.to_owned(),
            explanation: self.args.explanation.clone(),
            plan: self.args.plan.clone(),
        })
        .map_err(|_| TodoSnapshotError::Malformed)?;
        if text.len() > MAX_TODO_SNAPSHOT_BYTES {
            return Err(TodoSnapshotError::TooLarge);
        }
        Ok(text)
    }

    /// None means an unrelated output. Errors mean a recognized but unusable record.
    /// Callers must not turn an error into a verified empty/current plan.
    pub fn decode(
        name: &str,
        namespace: Option<&str>,
        text: &str,
    ) -> Result<Option<Self>, TodoSnapshotError> {
        if name != TODO_TOOL_NAME || namespace.is_some() {
            return Ok(None);
        }
        if !claims_todo_snapshot(text) {
            return Ok(None);
        }
        if text.len() > MAX_TODO_SNAPSHOT_BYTES {
            return Err(TodoSnapshotError::TooLarge);
        }
        // Parse the original text again, rather than the Value, to reject duplicate fields.
        let wire: WireSnapshot =
            serde_json::from_str(text).map_err(|_| TodoSnapshotError::Malformed)?;
        if wire.version != TODO_SNAPSHOT_VERSION {
            return Err(TodoSnapshotError::UnsupportedVersion(wire.version));
        }
        if wire.kind != TODO_SNAPSHOT_TYPE || wire.model_output != PLAN_UPDATED_MESSAGE {
            return Err(TodoSnapshotError::Malformed);
        }
        Ok(Some(Self {
            args: UpdatePlanArgs {
                explanation: wire.explanation,
                plan: wire.plan,
            },
        }))
    }
}

/// Admission uses the reserved marker independently of supported version/payload validity.
pub fn claims_todo_snapshot(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|value| {
            value
                .get("type")
                .and_then(|kind| kind.as_str())
                .map(str::to_owned)
        })
        .is_some_and(|kind| kind == TODO_SNAPSHOT_TYPE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan_tool::StepStatus;
    use serde_json::json;

    const RECORDED: &str = r#"{"type":"codex.todo_snapshot","version":1,"modelOutput":"Plan updated","explanation":"Keep context","plan":[{"step":"Inspect λ","status":"completed"},{"step":"Verify","status":"in_progress"},{"step":"Deliver","status":"pending"}]}"#;

    #[test]
    fn preserves_complete_plan_statuses_explanation_and_unicode() {
        let snapshot = TodoSnapshot::decode("update_plan", None, RECORDED)
            .expect("supported record")
            .expect("todo record");
        assert_eq!(snapshot.args.explanation.as_deref(), Some("Keep context"));
        assert_eq!(snapshot.args.plan[0].step, "Inspect λ");
        assert!(matches!(
            snapshot.args.plan[0].status,
            StepStatus::Completed
        ));
        assert!(matches!(
            snapshot.args.plan[1].status,
            StepStatus::InProgress
        ));
        assert!(matches!(snapshot.args.plan[2].status, StepStatus::Pending));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&snapshot.encode().unwrap()).unwrap(),
            json!({
                "type": "codex.todo_snapshot", "version": 1, "modelOutput": "Plan updated",
                "explanation": "Keep context", "plan": [
                    {"step": "Inspect λ", "status": "completed"},
                    {"step": "Verify", "status": "in_progress"},
                    {"step": "Deliver", "status": "pending"}
                ]
            })
        );
    }

    #[test]
    fn rejects_invalid_status_duplicate_fields_and_unknown_versions() {
        for text in [
            RECORDED.replace("completed", "done"),
            RECORDED.replace("\"version\":1", "\"version\":1,\"version\":1"),
            RECORDED.replace(
                "\"modelOutput\":\"Plan updated\"",
                "\"modelOutput\":\"failed\"",
            ),
        ] {
            assert_eq!(
                TodoSnapshot::decode("update_plan", None, &text).unwrap_err(),
                TodoSnapshotError::Malformed
            );
        }
        let future = RECORDED.replace("\"version\":1", "\"version\":2");
        assert!(claims_todo_snapshot(&future));
        assert_eq!(
            TodoSnapshot::decode("update_plan", None, &future).unwrap_err(),
            TodoSnapshotError::UnsupportedVersion(2)
        );
    }

    #[test]
    fn does_not_claim_other_tools_namespaces_or_unmarked_outputs() {
        assert!(
            TodoSnapshot::decode("other", None, RECORDED)
                .unwrap()
                .is_none()
        );
        assert!(
            TodoSnapshot::decode("update_plan", Some("client"), RECORDED)
                .unwrap()
                .is_none()
        );
        assert!(
            TodoSnapshot::decode("update_plan", None, "Plan updated")
                .unwrap()
                .is_none()
        );
        assert!(!claims_todo_snapshot("Plan updated"));
        assert!(
            TodoSnapshot::decode(
                "update_plan",
                None,
                &"x".repeat(MAX_TODO_SNAPSHOT_BYTES + 1)
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn empty_plan_is_an_explicit_record_and_oversized_plan_is_not_clipped() {
        let empty = TodoSnapshot::new(UpdatePlanArgs {
            explanation: None,
            plan: vec![],
        })
        .unwrap();
        let decoded = TodoSnapshot::decode("update_plan", None, &empty.encode().unwrap())
            .unwrap()
            .unwrap();
        assert!(decoded.args.plan.is_empty());
        let oversized = UpdatePlanArgs {
            explanation: None,
            plan: vec![PlanItemArg {
                step: "x".repeat(MAX_TODO_SNAPSHOT_BYTES),
                status: StepStatus::Pending,
            }],
        };
        assert_eq!(
            TodoSnapshot::new(oversized).unwrap_err(),
            TodoSnapshotError::TooLarge
        );
    }
}
