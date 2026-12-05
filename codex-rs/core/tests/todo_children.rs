//! Real V2 spawn/followup boundaries; stored ownership and actual prompts are checked separately.

use anyhow::Context;
use anyhow::Result;
use codex_core::TurnInputRequest;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_features::Feature;
use codex_protocol::ThreadId;
use codex_protocol::openai_models::ToolMode;
use codex_protocol::protocol::{EventMsg, ThreadHistoryMode};
use codex_protocol::user_input::UserInput;
use codex_thread_store::LoadThreadHistoryParams;
use core_test_support::ThreadIdle;
use core_test_support::responses::{
    ResponseMock, ResponsesRequest, ev_assistant_message, ev_completed, ev_function_call,
    ev_function_call_with_namespace, mount_sse_once_match, mount_sse_sequence, sse, sse_response,
    start_mock_server,
};
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::Mutex;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request};

const PARENT: &str = "TODO_PARENT_OWNED_SENTINEL";
const CHILD: &str = "TODO_CHILD_OWNED_SENTINEL";

fn only_thread(mock: &ResponseMock, thread: ThreadId) -> ResponsesRequest {
    // Attribute captures by their actual native owner. Parent and child requests
    // can interleave; response routing alone is not evidence of identity.
    let mut requests: Vec<_> = mock
        .requests()
        .into_iter()
        .filter(|request| request.body_json()["client_metadata"]["thread_id"] == thread.to_string())
        .collect();
    assert_eq!(
        requests.len(),
        1,
        "one actual child sampling request is required"
    );
    requests.pop().unwrap()
}

fn body(request: &Request) -> Option<Value> {
    let bytes = if request
        .headers
        .get("content-encoding")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.split(',').any(|part| part.trim() == "zstd"))
    {
        zstd::stream::decode_all(std::io::Cursor::new(&request.body)).ok()?
    } else {
        request.body.clone()
    };
    serde_json::from_slice(&bytes).ok()
}

fn has_call(body: &Value, id: &str) -> bool {
    body["input"]
        .as_array()
        .is_some_and(|items| items.iter().any(|item| item["call_id"] == id))
}

fn root_prompt(body: &Value, root: ThreadId, prompt: &str) -> bool {
    body["client_metadata"]["thread_id"] == root.to_string()
        && body["input"].as_array().is_some_and(|items| {
            items.iter().any(|item| {
                item["role"] == "user"
                    && item["content"]
                        .as_array()
                        .is_some_and(|parts| parts.iter().any(|part| part["text"] == prompt))
            })
        })
}

async fn root_tool(
    server: &MockServer,
    root: ThreadId,
    prompt: &'static str,
    id: &'static str,
    name: &'static str,
    args: Value,
) {
    let turn_id = Arc::new(Mutex::new(None::<String>));
    let capture_turn = Arc::clone(&turn_id);
    mount_sse_once_match(
        server,
        move |request: &Request| {
            body(request).is_some_and(|body| {
                if !root_prompt(&body, root, prompt) || has_call(&body, id) {
                    return false;
                }
                let Some(turn) = body["client_metadata"]["turn_id"].as_str() else {
                    return false;
                };
                *capture_turn.lock().unwrap() = Some(turn.to_owned());
                true
            })
        },
        sse(vec![
            ev_function_call_with_namespace(id, "collaboration", name, &args.to_string()),
            ev_completed(id),
        ]),
    )
    .await;
    // A child's completion can be drained in one extra parent sampling step.
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(move |request: &Request| {
            body(request).is_some_and(|body| {
                body["client_metadata"]["thread_id"] == root.to_string()
                    && turn_id
                        .lock()
                        .unwrap()
                        .as_ref()
                        .is_some_and(|turn| body["client_metadata"]["turn_id"] == *turn)
                    && has_call(&body, id)
            })
        })
        .respond_with(sse_response(sse(vec![
            ev_assistant_message("root-done", "Done"),
            ev_completed("root-done"),
        ])))
        .expect(1..=2)
        .mount(server)
        .await;
}

async fn turn(thread: &codex_core::CodexThread, prompt: &'static str) -> Result<()> {
    thread
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: prompt.to_owned(),
            text_elements: Vec::new(),
        }]))
        .await?;
    let event = wait_for_event(thread, |event| matches!(event, EventMsg::TurnComplete(_))).await;
    assert!(matches!(event, EventMsg::TurnComplete(done) if done.error.is_none()));
    ThreadIdle::wait(thread).await;
    Ok(())
}

#[test_case::test_case(ThreadHistoryMode::Legacy, "none"; "legacy_fresh")]
#[test_case::test_case(ThreadHistoryMode::Legacy, "all"; "legacy_preserved")]
#[test_case::test_case(ThreadHistoryMode::Paginated, "none"; "paginated_fresh")]
#[test_case::test_case(ThreadHistoryMode::Paginated, "all"; "paginated_preserved")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn todo_child_ownership_and_closed_runtime_reentry(
    mode: ThreadHistoryMode,
    fork: &'static str,
) -> Result<()> {
    let server = start_mock_server().await;
    let mut extensions = ExtensionRegistryBuilder::new();
    extensions.thread_lifecycle_contributor(Arc::new(ThreadIdle));
    let fixture = test_codex()
        .with_extensions(Arc::new(extensions.build()))
        .with_history_mode(mode)
        .with_model_info_override("gpt-5.5", |model| model.tool_mode = Some(ToolMode::Direct))
        .with_config(|config| {
            config.update_plan_enabled = true;
            config.agents_enabled = true;
            config.features.enable(Feature::Collab).unwrap();
            config.features.enable(Feature::MultiAgentV2).unwrap();
            config.features.disable(Feature::CodeModeOnly).unwrap();
            config.features.disable(Feature::CodeModeHost).unwrap();
            config.multi_agent_v2.disable_native_tools = false;
            config.multi_agent_v2.preserve_fork_prefix = true;
        })
        .build(&server)
        .await?;
    let root = fixture.session_configured.thread_id;
    mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_function_call(
                    "parent-plan",
                    "update_plan",
                    &json!({"plan": [{"step": PARENT, "status": "pending"}]}).to_string(),
                ),
                ev_completed("parent-plan"),
            ]),
            sse(vec![
                ev_assistant_message("parent-done", "Done"),
                ev_completed("parent-done"),
            ]),
        ],
    )
    .await;
    turn(&fixture.codex, "Record parent checklist").await?;
    fixture.codex.flush_rollout().await?;
    let root_params = LoadThreadHistoryParams {
        thread_id: root,
        include_archived: true,
    };
    let parent_plan = codex_thread_store::todo_history::restore_todo(
        fixture.thread_store.as_ref(),
        root_params.clone(),
    )
    .await?
    .unwrap();

    root_tool(
        &server, root, "Spawn isolated todo worker", "spawn-todo-worker", "spawn_agent",
        json!({"task_name": "todo_worker", "message": "Inspect your own checklist state", "fork_turns": fork}),
    ).await;
    let first_child = mount_sse_once_match(
        &server,
        move |request: &Request| {
            body(request).is_some_and(|body| {
                body["client_metadata"]["x-codex-parent-thread-id"] == root.to_string()
            })
        },
        sse(vec![
            ev_assistant_message("child-first", "No checklist adopted"),
            ev_completed("child-first"),
        ]),
    )
    .await;
    turn(&fixture.codex, "Spawn isolated todo worker").await?;
    let children: Vec<_> = fixture
        .thread_manager
        .list_thread_ids()
        .await
        .into_iter()
        .filter(|id| *id != root)
        .collect();
    assert_eq!(
        children.len(),
        1,
        "the actual spawn must create exactly one child"
    );
    let child_id = children[0];
    let child = fixture
        .thread_manager
        .get_thread(child_id)
        .await
        .context("spawned child runtime")?;
    wait_for_event(&child, |event| matches!(event, EventMsg::TurnComplete(_))).await;
    ThreadIdle::wait(&child).await;
    child.flush_rollout().await?;
    let child_params = LoadThreadHistoryParams {
        thread_id: child_id,
        include_archived: true,
    };
    assert!(
        codex_thread_store::todo_history::restore_todo(
            fixture.thread_store.as_ref(),
            child_params.clone()
        )
        .await?
        .is_none(),
        "parent records are historical context, never the child's active checklist"
    );
    let inherited = only_thread(&first_child, child_id);
    let inherited_body = inherited.body_json().to_string();
    if fork == "all" {
        assert!(inherited_body.contains(PARENT));
        assert!(inherited.body_contains_text("preceding conversation is inherited parent context"));
    } else {
        assert!(!inherited_body.contains(PARENT));
    }

    root_tool(
        &server,
        root,
        "Give worker its own checklist",
        "followup-own-plan",
        "followup_task",
        json!({"target": "todo_worker", "message": "Record a checklist for your own task"}),
    )
    .await;
    mount_sse_once_match(
        &server,
        move |request: &Request| {
            body(request).is_some_and(|body| {
                body["client_metadata"]["thread_id"] == child_id.to_string()
                    && !has_call(&body, "child-plan")
            })
        },
        sse(vec![
            ev_function_call(
                "child-plan",
                "update_plan",
                &json!({"plan": [{"step": CHILD, "status": "in_progress"}]}).to_string(),
            ),
            ev_completed("child-plan"),
        ]),
    )
    .await;
    mount_sse_once_match(
        &server,
        move |request: &Request| {
            body(request).is_some_and(|body| {
                body["client_metadata"]["thread_id"] == child_id.to_string()
                    && has_call(&body, "child-plan")
            })
        },
        sse(vec![
            ev_assistant_message("child-saved", "Saved"),
            ev_completed("child-saved"),
        ]),
    )
    .await;
    turn(&fixture.codex, "Give worker its own checklist").await?;
    wait_for_event(&child, |event| matches!(event, EventMsg::TurnComplete(_))).await;
    ThreadIdle::wait(&child).await;
    child.shutdown_and_wait().await?;
    // A closed runtime is still registered until its host unloads it. Follow-up
    // reloads absent runtimes; leaving this dead entry would submit to a closed
    // queue instead of exercising saved-history re-entry.
    let removed = fixture
        .thread_manager
        .remove_thread_if_matches(&child_id, &child)
        .await;
    assert!(
        removed
            .as_ref()
            .is_some_and(|runtime| Arc::ptr_eq(runtime, &child))
    );
    assert!(fixture.thread_manager.get_thread(child_id).await.is_err());
    let own_plan = codex_thread_store::todo_history::restore_todo(
        fixture.thread_store.as_ref(),
        child_params.clone(),
    )
    .await?
    .unwrap();
    assert_eq!(own_plan.owner_thread_id, child_id);
    assert_eq!(own_plan.source_thread_id, Some(child_id));
    assert_eq!(own_plan.args.plan[0].step, CHILD);

    root_tool(
        &server,
        root,
        "Reopen the saved worker",
        "followup-reopened",
        "followup_task",
        json!({"target": "todo_worker", "message": "Continue from your own saved checklist"}),
    )
    .await;
    let reentry = mount_sse_once_match(
        &server,
        move |request: &Request| {
            body(request)
                .is_some_and(|body| body["client_metadata"]["thread_id"] == child_id.to_string())
        },
        sse(vec![
            ev_assistant_message("child-reopened", "Continued"),
            ev_completed("child-reopened"),
        ]),
    )
    .await;
    turn(&fixture.codex, "Reopen the saved worker").await?;
    let reopened = fixture
        .thread_manager
        .get_thread(child_id)
        .await
        .context("follow-up must reload the unloaded child")?;
    assert!(
        !Arc::ptr_eq(&child, &reopened),
        "the closed runtime must actually be reloaded"
    );
    wait_for_event(&reopened, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
    ThreadIdle::wait(&reopened).await;
    let prompt = only_thread(&reentry, child_id)
        .message_input_texts("developer")
        .join("\n");
    let latest = prompt.rsplit_once("<todo_plan>").unwrap().1;
    assert!(latest.contains(CHILD));
    assert!(latest.contains(&child_id.to_string()));
    assert!(!latest.contains(PARENT));
    reopened.shutdown_and_wait().await?;
    assert_eq!(
        codex_thread_store::todo_history::restore_todo(fixture.thread_store.as_ref(), child_params)
            .await?
            .unwrap(),
        own_plan
    );
    assert_eq!(
        codex_thread_store::todo_history::restore_todo(fixture.thread_store.as_ref(), root_params)
            .await?
            .unwrap(),
        parent_plan
    );
    fixture.codex.shutdown_and_wait().await?;
    Ok(())
}
