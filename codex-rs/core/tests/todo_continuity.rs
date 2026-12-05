//! Real tool acceptance, persistent shutdown and fresh-manager model restoration.
//! The provider is controlled; the capture, store, runtime and prompt assembly are native.

use anyhow::Result;
use codex_core::TurnInputRequest;
use codex_features::Feature;
use codex_history::InitialHistory;
use codex_history::ResumedHistory;
use codex_protocol::items::TurnItem;
use codex_protocol::mcp::ClientMcpExtensions;
use codex_protocol::openai_models::ToolMode;
use codex_protocol::plan_tool::StepStatus;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ThreadHistoryMode;
use codex_protocol::user_input::UserInput;
use codex_thread_store::LoadThreadHistoryParams;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_custom_tool_call;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::test_codex::TestCodexBuilder;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use std::path::PathBuf;
use std::sync::Arc;

const SENTINEL: &str = "TODO_COLD_NATIVE_CONTINUITY_SENTINEL";

fn builder(mode: ThreadHistoryMode, nested: bool) -> TestCodexBuilder {
    let configured = test_codex()
        .with_history_mode(mode)
        .with_model_info_override("gpt-5.5", move |model| {
            model.tool_mode = Some(if nested {
                ToolMode::CodeModeOnly
            } else {
                ToolMode::Direct
            });
        })
        .with_config(move |config| {
            config.update_plan_enabled = true;
            config
                .features
                .set_enabled(Feature::CodeModeOnly, nested)
                .unwrap();
            config
                .features
                .set_enabled(Feature::CodeModeHost, nested)
                .unwrap();
        });
    if nested {
        configured.with_code_mode_host_program(
            codex_utils_cargo_bin::cargo_bin("codex-code-mode-host")
                .expect("the native code-mode host must be built before qualification"),
        )
    } else {
        configured
    }
}

#[test_case::test_case(ThreadHistoryMode::Legacy, false; "legacy_direct")]
#[test_case::test_case(ThreadHistoryMode::Legacy, true; "legacy_nested")]
#[test_case::test_case(ThreadHistoryMode::Paginated, false; "paginated_direct")]
#[test_case::test_case(ThreadHistoryMode::Paginated, true; "paginated_nested")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn todo_continuity_cold_reopen_restores_native_acceptance(
    mode: ThreadHistoryMode,
    nested: bool,
) -> Result<()> {
    let server = start_mock_server().await;
    let fixture_root = std::env::var_os("TODO_CONTINUITY_FIXTURES").map(PathBuf::from);
    let home = Arc::new(match &fixture_root {
        Some(root) => tempfile::TempDir::new_in(root)?,
        None => tempfile::TempDir::new()?,
    });
    let paginated = matches!(mode, ThreadHistoryMode::Paginated);
    let initial = builder(mode.clone(), nested)
        .with_home(Arc::clone(&home))
        .build(&server)
        .await?;
    let args = serde_json::json!({
        "explanation": "Preserve complete native state",
        "plan": [{"step": SENTINEL, "status": "in_progress"}],
    });
    let call = if nested {
        ev_custom_tool_call(
            "outer-exec",
            "exec",
            &format!("await tools.update_plan({args});"),
        )
    } else {
        ev_function_call("direct-plan", "update_plan", &args.to_string())
    };
    let observed = mount_sse_sequence(
        &server,
        vec![
            sse(vec![call, ev_completed("accepted-tool")]),
            sse(vec![
                ev_assistant_message("done", "Done"),
                ev_completed("accepted-turn"),
            ]),
            sse(vec![
                ev_assistant_message("resumed", "Continued"),
                ev_completed("resumed-turn"),
            ]),
            sse(vec![
                ev_assistant_message("again", "Continued again"),
                ev_completed("again-turn"),
            ]),
        ],
    )
    .await;
    initial
        .submit_turn("Record the controlled checklist")
        .await?;
    initial.codex.flush_rollout().await?;
    let id = initial.session_configured.thread_id;
    let params = LoadThreadHistoryParams {
        thread_id: id,
        include_archived: true,
    };
    let saved = codex_thread_store::todo_history::restore_todo(
        initial.thread_store.as_ref(),
        params.clone(),
    )
    .await?
    .expect("native accepted plan must be recorded");
    assert_eq!(saved.args.plan[0].step, SENTINEL);
    assert_eq!(saved.args.plan[0].status, StepStatus::InProgress);
    assert_eq!(
        saved.args.explanation.as_deref(),
        Some("Preserve complete native state")
    );
    if nested {
        assert_ne!(saved.item_id, "outer-exec");
    } else {
        assert_eq!(saved.item_id, "direct-plan");
    }
    let recorded = codex_thread_store::todo_history::read_todo_history(
        initial.thread_store.as_ref(),
        params.clone(),
    )
    .await?;
    let count = recorded.items.iter().filter(|item| matches!(item.event_msg(),
        Some(EventMsg::ItemCompleted(event)) if matches!(&event.item,
            TurnItem::FunctionCallOutput(output) if output.name == "update_plan" && output.namespace.is_none()))).count();
    assert_eq!(
        count, 1,
        "one accepted operation must have one canonical record"
    );
    initial.codex.shutdown_and_wait().await?;
    initial.thread_manager.remove_thread(&id).await;

    // A new builder constructs a new manager and store over the same private
    // home. The old runtime's thread-extension cache cannot satisfy this read.
    let fresh = builder(mode, nested)
        .with_home(Arc::clone(&initial.home))
        .build(&server)
        .await?;
    assert!(!Arc::ptr_eq(&initial.thread_manager, &fresh.thread_manager));
    fresh.codex.shutdown_and_wait().await?;
    let context = fresh
        .thread_store
        .load_latest_model_context(params.clone())
        .await?;
    let resumed = fresh
        .thread_manager
        .resume_thread_with_history(
            fresh.config.clone(),
            InitialHistory::Resumed(ResumedHistory {
                history_revision: context.revision,
                conversation_id: id,
                history: Arc::new(context.items),
                rollout_path: initial.session_configured.rollout_path.clone(),
            }),
            fresh.thread_manager.auth_manager(),
            None,
            ClientMcpExtensions::default(),
        )
        .await?;
    assert!(!Arc::ptr_eq(&initial.codex, &resumed.thread));
    for prompt in [
        "Continue after cold reopen",
        "Continue without duplicating context",
    ] {
        resumed
            .thread
            .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
                text: prompt.to_owned(),
                text_elements: Vec::new(),
            }]))
            .await?;
        wait_for_event(&resumed.thread, |event| {
            matches!(event, EventMsg::TurnComplete(_))
        })
        .await;
    }
    let requests = observed.requests();
    assert_eq!(requests.len(), 4);
    let mut retained_fragment_count = None;
    for request in &requests[2..] {
        let developer = request.message_input_texts("developer").join("\n");
        let count = developer.matches("<todo_plan>").count();
        assert!(
            count > 0,
            "the actual resumed prompt must include todo state"
        );
        if let Some(previous) = retained_fragment_count {
            assert_eq!(
                count, previous,
                "unchanged state must not accumulate new fragments"
            );
        }
        retained_fragment_count = Some(count);
        // Native history can retain an older live-context update. The latest
        // view must supersede it honestly after cold reconstruction.
        let latest = developer.rsplit_once("<todo_plan>").unwrap().1;
        assert!(latest.contains(SENTINEL));
        assert!(latest.contains("latest_recorded_historical_coverage_unverified"));
    }
    resumed.thread.shutdown_and_wait().await?;
    let reopened =
        codex_thread_store::todo_history::restore_todo(fresh.thread_store.as_ref(), params)
            .await?
            .unwrap();
    assert_eq!(reopened, saved);
    if let Some(root) = fixture_root {
        // Retain only these synthetic homes for an independent cold process
        // using the final packaged backend. Never relocate native DB paths.
        drop(resumed);
        drop(fresh);
        drop(initial);
        let retained = Arc::try_unwrap(home)
            .map_err(|_| anyhow::anyhow!("synthetic home still has a runtime owner"))?
            .keep();
        let case = format!(
            "{}-{}",
            if paginated { "paginated" } else { "legacy" },
            if nested { "nested" } else { "direct" }
        );
        let file = std::fs::File::create_new(root.join(format!("{case}.json")))?;
        serde_json::to_writer_pretty(
            file,
            &serde_json::json!({
                "schema": 1, "case": case, "home": retained, "thread_id": id.to_string(),
                "args": saved.args, "item_id": saved.item_id, "paginated": paginated,
            }),
        )?;
    }
    Ok(())
}
