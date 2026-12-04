//! The regular case covers the production notification dispatcher. The explicitly
//! requested connected check uses one ephemeral, read-only diagnostic turn.
use super::*;
use codex_app_server_client::{AppServerEvent, RemoteAppServerClient, RemoteAppServerConnectArgs};
use codex_app_server_protocol::{ClientRequest, RequestId, ThreadStartResponse, TurnStartResponse};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use sha2::{Digest, Sha256};
use std::io::Write as _;
use std::sync::Arc;

const MARKER: &str = "TODO_CONNECTED_PLAN_SENTINEL";

async fn render_notification(notification: ServerNotification) -> anyhow::Result<String> {
    let (mut widget, _, mut events, _ops) = make_chatwidget_manual_with_sender().await;
    widget.handle_server_notification(notification, None);
    let mut cells: Vec<Arc<dyn HistoryCell>> = vec![Arc::new(history_cell::new_user_prompt(
        "Connected visibility check".into(),
        vec![],
        vec![],
        vec![],
    ))];
    let mut command = crate::exec_cell::new_active_exec_command(
        "probe-command".into(),
        vec!["echo".into(), "probe-command".into()],
        vec![],
        codex_app_server_protocol::CommandExecutionSource::Agent,
        None,
        false,
    );
    command.complete_call(
        "probe-command",
        crate::exec_cell::CommandOutput::new(0, "CONNECTED_TOOL_OUTPUT_MUST_STAY_COLLAPSED".into()),
        std::time::Duration::ZERO,
    );
    cells.push(Arc::new(command));
    while let Ok(event) = events.try_recv() {
        if let AppEvent::InsertHistoryCell(cell) = event {
            cells.push(Arc::from(cell));
        }
    }
    let mut view = crate::transcript_view::TranscriptView::default();
    view.sync_turn_details(&cells, true, None);
    let area = Rect::new(0, 0, 80, 28);
    let mut buffer = Buffer::empty(area);
    view.render(area, &mut buffer, &cells);
    let output = (0..28)
        .map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    anyhow::ensure!(
        output.contains(MARKER) && output.contains("Updated Plan"),
        "notification did not produce a visible native checklist: {output}"
    );
    anyhow::ensure!(
        !output.contains("CONNECTED_TOOL_OUTPUT_MUST_STAY_COLLAPSED"),
        "ordinary tool output was exposed: {output}"
    );
    Ok(output)
}

#[tokio::test]
async fn todo_visibility_notification_dispatch_renders_plan() -> anyhow::Result<()> {
    let notification = codex_app_server_protocol::TurnPlanUpdatedNotification {
        thread_id: ThreadId::new().to_string(),
        turn_id: "test-turn".into(),
        explanation: None,
        plan: vec![codex_app_server_protocol::TurnPlanStep {
            step: MARKER.into(),
            status: codex_app_server_protocol::TurnPlanStepStatus::InProgress,
        }],
    };
    render_notification(ServerNotification::TurnPlanUpdated(notification)).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires an explicit connected smoke request and a live authenticated local server"]
async fn connected_plan_visibility_smoke() -> anyhow::Result<()> {
    use codex_app_server_client::{RemoteAppServerEndpoint, resolve_remote_addr};
    use tokio::time::{Duration, timeout};
    let evidence_path = PathBuf::from(std::env::var("TODO_PAIR_EVIDENCE")?);
    let expected_home = PathBuf::from(std::env::var("TODO_PAIR_HOME")?).canonicalize()?;
    let endpoint = resolve_remote_addr("unix://").map_err(|error| anyhow::anyhow!("{error}"))?;
    let RemoteAppServerEndpoint::UnixSocket { socket_path } = endpoint else {
        anyhow::bail!("expected local socket");
    };
    let args = RemoteAppServerConnectArgs {
        required_human_approval: false,
        endpoint: RemoteAppServerEndpoint::UnixSocket { socket_path },
        client_name: "todo_visible_smoke".into(),
        client_version: env!("CARGO_PKG_VERSION").into(),
        experimental_api: true,
        mcp_server_openai_form_elicitation: false,
        opt_out_notification_methods: vec![],
        channel_capacity: 64,
    };
    #[cfg(windows)]
    let mut client = RemoteAppServerClient::connect_local_daemon(args).await?;
    #[cfg(not(windows))]
    let mut client = RemoteAppServerClient::connect(args).await?;
    let server_version = client
        .server_version()
        .ok_or_else(|| anyhow::anyhow!("server identity unknown"))?
        .to_string();
    let server_home = PathBuf::from(
        client
            .codex_home()
            .ok_or_else(|| anyhow::anyhow!("server home unknown"))?,
    )
    .canonicalize()?;
    anyhow::ensure!(
        server_home == expected_home,
        "connected server has a different Codex home"
    );
    let handle = client.request_handle();
    let config: serde_json::Value = timeout(
        Duration::from_secs(15),
        client.request_typed(ClientRequest::ConfigRead {
            request_id: RequestId::Integer(10),
            params: serde_json::from_value(json!({"includeLayers":false}))?,
        }),
    )
    .await??;
    anyhow::ensure!(
        config
            .pointer("/config/tui/collapse_turn_details")
            .and_then(|v| v.as_bool())
            == Some(true),
        "normal configuration does not explicitly preserve tool collapsing"
    );
    let mut overrides = serde_json::Map::new();
    if let Some(servers) = config
        .pointer("/config/mcp_servers")
        .and_then(|v| v.as_object())
    {
        for name in servers.keys() {
            overrides.insert(
                format!("mcp_servers.{}.enabled", serde_json::to_string(name)?),
                json!(false),
            );
        }
    }
    for name in [
        "exec_command",
        "write_stdin",
        "apply_patch",
        "spawn_agent",
        "send_input",
        "wait_agent",
    ] {
        overrides.insert(format!("tools.{name}.enabled"), json!(false));
    }
    overrides.insert("features.multi_agent".into(), json!(false));
    let workspace = tempfile::tempdir()?;
    let started: ThreadStartResponse = timeout(Duration::from_secs(30), client.request_typed(
        ClientRequest::ThreadStart { request_id: RequestId::Integer(11), params: serde_json::from_value(json!({
            "cwd":workspace.path(), "ephemeral":true, "sandbox":"read-only", "approvalPolicy":"untrusted",
            "developerInstructions":"This is a bounded UI diagnostic. Use update_plan exactly once as requested. Do not read files, execute commands, browse, delegate, or use any other tool.",
            "config":overrides
        }))? },
    )).await??;
    if !started.thread.ephemeral {
        let _: Result<serde_json::Value, _> = client
            .request_typed(ClientRequest::ThreadArchive {
                request_id: RequestId::Integer(12),
                params: serde_json::from_value(json!({"threadId":started.thread.id}))?,
            })
            .await;
        anyhow::bail!("server did not acknowledge an ephemeral diagnostic; no model turn started");
    }
    let thread_id = started.thread.id;
    let turn: TurnStartResponse = timeout(Duration::from_secs(30), client.request_typed(
        ClientRequest::TurnStart { request_id: RequestId::Integer(13), params: serde_json::from_value(json!({
            "threadId":thread_id,
            "input":[{"type":"text","text":format!("Call update_plan exactly once with one step named {MARKER} and status in_progress. Do not use any other tool. Then reply done.")}]
        }))? },
    )).await??;
    let turn_id = turn.turn.id;
    let observed = timeout(Duration::from_secs(90), async {
        let mut plan_observed = None;
        loop {
            match client.next_event().await {
                Some(AppServerEvent::ServerNotification(notification)) => {
                    if let ServerNotification::TurnCompleted(completed) = &*notification {
                        if completed.thread_id == thread_id && completed.turn.id == turn_id {
                            anyhow::ensure!(
                                completed.turn.status == AppServerTurnStatus::Completed,
                                "diagnostic turn did not complete successfully"
                            );
                            return plan_observed.ok_or_else(|| {
                                anyhow::anyhow!("diagnostic ended without the requested plan")
                            });
                        }
                    }
                    if let ServerNotification::TurnPlanUpdated(plan) = *notification {
                        if plan.thread_id == thread_id
                            && plan.turn_id == turn_id
                            && plan.plan.iter().any(|p| {
                                p.step == MARKER
                                    && p.status
                                        == codex_app_server_protocol::TurnPlanStepStatus::InProgress
                            })
                        {
                            plan_observed = Some(ServerNotification::TurnPlanUpdated(plan));
                        }
                    }
                }
                Some(AppServerEvent::ServerRequest(request)) => {
                    client
                        .reject_server_request(
                            request.id().clone(),
                            codex_app_server_protocol::JSONRPCErrorError {
                                code: -32000,
                                message: "diagnostic rejects non-plan approvals".into(),
                                data: None,
                            },
                        )
                        .await?;
                }
                Some(AppServerEvent::Disconnected { .. }) | None => {
                    anyhow::bail!("diagnostic connection ended")
                }
                _ => {}
            }
        }
    })
    .await;
    // Only this diagnostic's turn is interrupted; the daemon and other tasks are untouched.
    if !matches!(&observed, Ok(Ok(_))) {
        let _ = timeout(
            Duration::from_secs(10),
            handle.request_typed::<serde_json::Value>(ClientRequest::TurnInterrupt {
                request_id: RequestId::Integer(14),
                params: serde_json::from_value(json!({"threadId":thread_id,"turnId":turn_id}))?,
            }),
        )
        .await;
    }
    client.shutdown().await?;
    let notification = observed??;
    let frame = render_notification(notification).await?;
    let mut frame_output = std::fs::File::create_new(evidence_path.with_extension("frame.txt"))?;
    frame_output.write_all(frame.as_bytes())?;
    let mut output = std::fs::File::create_new(evidence_path)?;
    serde_json::to_writer_pretty(
        &mut output,
        &json!({
            "schema":1,"kind":"connected-plan-rendered","server_version":server_version,
            "server_home":server_home,"plan_rendered":true,"tools_collapsed":true,"ephemeral_acknowledged":true,
            "probe_control_commit":option_env!("STABLE_GIT_COMMIT"),
            "frame_sha256":format!("{:x}",Sha256::digest(frame.as_bytes()))
        }),
    )?;
    output.write_all(b"\n")?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires an explicitly staged package in a private synthetic home"]
async fn package_boundary_smoke() -> anyhow::Result<()> {
    use crate::update_action::UpdateAction;
    use codex_install_context::{InstallContext, InstallMethod};
    let home = PathBuf::from(std::env::var("CODEX_HOME")?).canonicalize()?;
    let package = PathBuf::from(std::env::var("TODO_PACKAGE_PATH")?).canonicalize()?;
    anyhow::ensure!(
        package.parent() == Some(home.join("packages/standalone/custom").as_path()),
        "package probe requires the real private-home geometry"
    );
    let context = InstallContext::from_exe(false, Some(&package.join("bin/codex.exe")), None);
    anyhow::ensure!(
        context.method == InstallMethod::Other,
        "protected package classified as managed"
    );
    anyhow::ensure!(
        UpdateAction::from_install_context(&context).is_none(),
        "protected package has a stock TUI update action"
    );
    anyhow::ensure!(
        context.rg_command().canonicalize()? == package.join("codex-path/rg.exe").canonicalize()?,
        "CLI resolver did not select bundled search"
    );
    anyhow::ensure!(
        context.code_mode_host_program().canonicalize()?
            == package
                .join("bin/codex-code-mode-host.exe")
                .canonicalize()?,
        "CLI resolver did not select matching code-mode host"
    );
    let config = ConfigBuilder::default()
        .codex_home(home.clone())
        .without_project_context()
        .build()
        .await?;
    let settings = crate::local_settings::LocalSettings::from_layers(
        &config.codex_home,
        &config.config_layer_stack,
    )?;
    anyhow::ensure!(
        settings.tui.collapse_turn_details,
        "effective client configuration disabled tool collapsing"
    );
    let negative_home = home.join("config-negative-control");
    std::fs::create_dir(&negative_home)?;
    let mut negative_config = std::fs::File::create_new(negative_home.join("config.toml"))?;
    negative_config.write_all(b"[tui]\ncollapse_turn_details = false\n")?;
    drop(negative_config);
    let negative = ConfigBuilder::default()
        .codex_home(negative_home)
        .without_project_context()
        .build()
        .await?;
    let negative_settings = crate::local_settings::LocalSettings::from_layers(
        &negative.codex_home,
        &negative.config_layer_stack,
    )?;
    anyhow::ensure!(
        !negative_settings.tui.collapse_turn_details,
        "configuration negative control ignored its private file"
    );
    let positive = home.join("packages/standalone/releases/classifier-positive");
    for directory in ["bin", "codex-path", "codex-resources"] {
        std::fs::create_dir_all(positive.join(directory))?;
    }
    std::fs::File::create_new(positive.join("bin/codex.exe"))?;
    std::fs::copy(
        package.join("codex-package.json"),
        positive.join("codex-package.json"),
    )?;
    let managed = InstallContext::from_exe(false, Some(&positive.join("bin/codex.exe")), None);
    anyhow::ensure!(
        matches!(managed.method, InstallMethod::Standalone { .. }),
        "managed classifier positive control failed"
    );
    anyhow::ensure!(
        UpdateAction::from_install_context(&managed).is_some(),
        "managed action positive control failed"
    );
    println!(
        "TODO_PACKAGE_BOUNDARY_PASS classifier, action, helpers, effective configuration and managed positive control"
    );
    Ok(())
}
