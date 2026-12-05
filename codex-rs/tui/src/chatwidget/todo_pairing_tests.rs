//! Explicit connected qualification. Private persistent-process tests establish
//! durability separately; this check binds live canonical capture to its real peer.

use super::*;
use codex_app_server_client::{
    AppServerEvent, RemoteAppServerClient, RemoteAppServerConnectArgs, RemoteAppServerEndpoint,
    resolve_remote_addr,
};
use codex_app_server_protocol::TurnStatus as AppServerTurnStatus;
use codex_app_server_protocol::{ClientRequest, RequestId, ThreadStartResponse, TurnStartResponse};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use windows_sys::Win32::Foundation::{FILETIME, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    QueryFullProcessImageNameW, WaitForSingleObject,
};

const MARKER: &str = "TODO_CONNECTED_CANONICAL_CAPTURE_SENTINEL";

struct ConnectedPeer {
    handle: OwnedHandle,
    pid: u32,
    created: u64,
    executable: PathBuf,
    sha256: String,
}

fn digest_file(path: &Path) -> anyhow::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut digest = Sha256::new();
    let mut bytes = [0; 65536];
    loop {
        let count = file.read(&mut bytes)?;
        if count == 0 {
            break;
        }
        digest.update(&bytes[..count]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

impl ConnectedPeer {
    fn open(pid: u32) -> anyhow::Result<Self> {
        // Retaining this handle pins the process object while evidence is taken;
        // a later reuse of the numeric PID cannot become this process.
        let raw = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        anyhow::ensure!(
            !raw.is_null(),
            "cannot open authenticated socket peer: {}",
            std::io::Error::last_os_error()
        );
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut size = 32768u32;
        let mut name = vec![0u16; size as usize];
        anyhow::ensure!(
            unsafe { QueryFullProcessImageNameW(raw, 0, name.as_mut_ptr(), &mut size) } != 0,
            "cannot identify authenticated peer executable: {}",
            std::io::Error::last_os_error()
        );
        let executable =
            PathBuf::from(std::ffi::OsString::from_wide(&name[..size as usize])).canonicalize()?;
        let mut created: FILETIME = unsafe { std::mem::zeroed() };
        let mut exited = created;
        let mut kernel = created;
        let mut user = created;
        anyhow::ensure!(
            unsafe { GetProcessTimes(raw, &mut created, &mut exited, &mut kernel, &mut user) } != 0,
            "cannot identify peer process lifetime: {}",
            std::io::Error::last_os_error()
        );
        let created = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        let sha256 = digest_file(&executable)?;
        let peer = Self {
            handle,
            pid,
            created,
            executable,
            sha256,
        };
        peer.verify()?;
        Ok(peer)
    }

    fn verify(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            unsafe { WaitForSingleObject(self.handle.as_raw_handle(), 0) } == WAIT_TIMEOUT,
            "authenticated peer exited during qualification"
        );
        anyhow::ensure!(
            digest_file(&self.executable)? == self.sha256,
            "authenticated peer executable changed during qualification"
        );
        Ok(())
    }
}

#[test]
fn todo_peer_identity_check_uses_the_actual_process_image() -> anyhow::Result<()> {
    let peer = ConnectedPeer::open(std::process::id())?;
    assert_eq!(peer.executable, std::env::current_exe()?.canonicalize()?);
    assert_eq!(peer.pid, std::process::id());
    assert!(peer.created > 0);
    peer.verify()?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated packaged server and persisted native fixture"]
async fn connected_todo_restoration_smoke() -> anyhow::Result<()> {
    use crate::app_server_session::todo::{TodoReadScope, read_recorded_todo};
    use codex_app_server_client::AppServerRequestHandle;
    use codex_app_server_protocol::ThreadTodoReadResponse;
    use tokio::time::{Duration, timeout};

    let evidence = PathBuf::from(std::env::var("TODO_PAIR_EVIDENCE")?);
    let expected_home = PathBuf::from(std::env::var("TODO_PAIR_HOME")?).canonicalize()?;
    let expected: ThreadTodoReadResponse = serde_json::from_reader(std::fs::File::open(
        std::env::var("TODO_RESTORE_EXPECTED")?,
    )?)?;
    let expected_plan = expected
        .latest
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("fixture has no independently accepted plan"))?;
    let owner = ThreadId::from_string(&expected.thread_id)?;
    let address = std::env::var("TODO_RESTORE_SOCKET")?;
    let endpoint = resolve_remote_addr(&address).map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        matches!(&endpoint, RemoteAppServerEndpoint::UnixSocket { .. }),
        "restoration qualification requires an authenticated local socket"
    );
    let client = RemoteAppServerClient::connect_local_daemon(RemoteAppServerConnectArgs {
        endpoint,
        required_human_approval: false,
        client_name: "todo_restoration_smoke".to_owned(),
        client_version: env!("CARGO_PKG_VERSION").to_owned(),
        experimental_api: true,
        mcp_server_openai_form_elicitation: false,
        opt_out_notification_methods: vec![],
        channel_capacity: 64,
    })
    .await?;
    let peer = ConnectedPeer::open(
        client
            .local_peer_process_id()
            .ok_or_else(|| anyhow::anyhow!("authenticated peer PID is unavailable"))?,
    )?;
    anyhow::ensure!(
        peer.executable
            == PathBuf::from(std::env::var("TODO_PAIR_SERVER_EXECUTABLE")?).canonicalize()?
            && peer.sha256 == std::env::var("TODO_PAIR_SERVER_SHA256")?,
        "restoration peer differs from the packaged executor under qualification"
    );
    let reported_home = client
        .codex_home()
        .ok_or_else(|| anyhow::anyhow!("server home unavailable"))?
        .to_owned();
    anyhow::ensure!(
        PathBuf::from(&reported_home).canonicalize()? == expected_home,
        "restoration server has a different native home"
    );
    let version = client.todo_snapshot_version();
    let bounded: serde_json::Value = timeout(
        Duration::from_secs(15),
        client.request_typed(ClientRequest::ThreadItemsList {
            request_id: RequestId::Integer(30),
            params: serde_json::from_value(json!({"threadId": expected.thread_id,
                "limit": 1, "sortDirection": "desc"}))?,
        }),
    )
    .await??;
    let bounded_text = serde_json::to_string(&bounded)?;
    anyhow::ensure!(
        bounded
            .get("data")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|items| items.len() == 1)
            && expected_plan
                .args
                .plan
                .iter()
                .all(|step| !bounded_text.contains(&step.step)),
        "bounded newest history did not independently exclude the older checklist"
    );
    let response = timeout(
        Duration::from_secs(30),
        read_recorded_todo(
            AppServerRequestHandle::Remote(client.request_handle()),
            TodoReadScope {
                thread_id: owner,
                version,
                frontier: None,
                plan: None,
                local_home: Some(expected_home.clone()),
                reported_home: Some(reported_home),
            },
        ),
    )
    .await?
    .map_err(anyhow::Error::msg)?;
    let restored = response
        .latest
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("normal terminal reader did not restore a plan"))?;
    anyhow::ensure!(
        response.thread_id == expected.thread_id
            && response.read_error.is_none()
            && restored.owner_thread_id == expected_plan.owner_thread_id
            && restored.item_id == expected_plan.item_id
            && restored.turn_id == expected_plan.turn_id
            && restored.args == expected_plan.args
            && restored.provenance == expected_plan.provenance,
        "normal terminal reader differs from the independently accepted native plan"
    );
    let (mut widget, _, mut events, _ops) =
        crate::chatwidget::tests::make_chatwidget_manual_with_sender().await;
    widget.thread_id = Some(owner);
    let generation = widget.begin_todo_restore(owner, version);
    widget.finish_todo_restore(generation, Ok(response));
    let status = widget
        .todo_status_snapshot()
        .ok_or_else(|| anyhow::anyhow!("restored plan has no terminal status"))?;
    anyhow::ensure!(
        status.args.as_ref() == Some(&expected_plan.args),
        "terminal status lost the restored plan"
    );
    if version.is_none() {
        anyhow::ensure!(
            status
                .note
                .as_deref()
                .is_some_and(|note| { note.contains("Capture support is unestablished") }),
            "stock backend was falsely certified as a future capture producer"
        );
    }
    let mut cells: Vec<Arc<dyn HistoryCell>> = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let AppEvent::InsertHistoryCell(cell) = event {
            cells.push(Arc::from(cell));
        }
    }
    anyhow::ensure!(
        cells
            .iter()
            .filter(|cell| cell.as_any().is::<history_cell::PlanUpdateCell>())
            .count()
            == 1,
        "automatic restored view did not render exactly once"
    );
    let area = ratatui::layout::Rect::new(0, 0, 100, 40);
    let mut buffer = ratatui::buffer::Buffer::empty(area);
    let mut view = crate::transcript_view::TranscriptView::default();
    view.sync_turn_details(&cells, true, None);
    view.render(area, &mut buffer, &cells);
    let frame = (0..area.height)
        .map(|y| {
            (0..area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    anyhow::ensure!(
        frame.contains("Latest recorded plan")
            && expected_plan
                .args
                .plan
                .iter()
                .all(|step| frame.contains(&step.step)),
        "restored checklist was not visible in the normal collapsed terminal view"
    );
    peer.verify()?;
    client.shutdown().await?;
    std::fs::File::create_new(evidence.with_extension("frame.txt"))?.write_all(frame.as_bytes())?;
    serde_json::to_writer_pretty(
        std::fs::File::create_new(evidence)?,
        &json!({"schema": 1, "kind": "connected-todo-restoration",
            "server_home": expected_home, "server_pid": peer.pid,
            "server_process_created": peer.created.to_string(),
            "server_executable": peer.executable, "server_sha256": peer.sha256,
            "todo_snapshot_version": version, "thread_id": expected.thread_id,
            "item_id": expected_plan.item_id, "normal_reader": true,
            "restored_rendered": true, "capture_coverage_honest": true,
            "probe_control_commit": option_env!("STABLE_GIT_COMMIT"),
            "frame_sha256": format!("{:x}", Sha256::digest(frame.as_bytes()))}),
    )?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires an explicitly requested live connected qualification"]
async fn connected_todo_continuity_smoke() -> anyhow::Result<()> {
    use tokio::time::{Duration, timeout};
    let evidence = PathBuf::from(std::env::var("TODO_PAIR_EVIDENCE")?);
    let expected_home = PathBuf::from(std::env::var("TODO_PAIR_HOME")?).canonicalize()?;
    let address = std::env::var("TODO_PAIR_SOCKET").unwrap_or_else(|_| "unix://".to_owned());
    let RemoteAppServerEndpoint::UnixSocket { socket_path } =
        resolve_remote_addr(&address).map_err(anyhow::Error::msg)?
    else {
        anyhow::bail!("connected qualification requires the local socket");
    };
    let mut client = RemoteAppServerClient::connect_local_daemon(RemoteAppServerConnectArgs {
        endpoint: RemoteAppServerEndpoint::UnixSocket { socket_path },
        required_human_approval: false,
        client_name: "todo_continuity_smoke".to_owned(),
        client_version: env!("CARGO_PKG_VERSION").to_owned(),
        experimental_api: true,
        mcp_server_openai_form_elicitation: false,
        opt_out_notification_methods: vec![],
        channel_capacity: 64,
    })
    .await?;
    let peer = ConnectedPeer::open(
        client
            .local_peer_process_id()
            .ok_or_else(|| anyhow::anyhow!("authenticated peer PID is unavailable"))?,
    )?;
    let expected_executable =
        PathBuf::from(std::env::var("TODO_PAIR_SERVER_EXECUTABLE")?).canonicalize()?;
    let expected_sha256 = std::env::var("TODO_PAIR_SERVER_SHA256")?;
    anyhow::ensure!(
        peer.executable == expected_executable && peer.sha256 == expected_sha256,
        "live socket peer is not the independently qualified expected backend"
    );
    anyhow::ensure!(
        client.todo_snapshot_version() == Some(1),
        "live executor has no qualified capture capability"
    );
    let server_version = client
        .server_version()
        .ok_or_else(|| anyhow::anyhow!("server version unavailable"))?
        .to_owned();
    let server_home = PathBuf::from(
        client
            .codex_home()
            .ok_or_else(|| anyhow::anyhow!("server home unavailable"))?,
    )
    .canonicalize()?;
    anyhow::ensure!(
        server_home == expected_home,
        "connected server has a different native home"
    );
    let config: serde_json::Value = timeout(
        Duration::from_secs(15),
        client.request_typed(ClientRequest::ConfigRead {
            request_id: RequestId::Integer(20),
            params: serde_json::from_value(json!({"includeLayers": false}))?,
        }),
    )
    .await??;
    anyhow::ensure!(
        config
            .pointer("/config/tui/collapse_turn_details")
            .and_then(serde_json::Value::as_bool)
            == Some(true),
        "effective tool collapsing is not established"
    );
    let mut overrides = serde_json::Map::new();
    if let Some(servers) = config
        .pointer("/config/mcp_servers")
        .and_then(serde_json::Value::as_object)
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
    overrides.insert("features.multi_agent".to_owned(), json!(false));
    overrides.insert("tools.update_plan.enabled".to_owned(), json!(true));
    let workspace = tempfile::tempdir()?;
    let started: ThreadStartResponse = timeout(Duration::from_secs(30), client.request_typed(ClientRequest::ThreadStart {
        request_id: RequestId::Integer(21), params: serde_json::from_value(json!({
            "cwd": workspace.path(), "ephemeral": true, "sandbox": "read-only", "approvalPolicy": "untrusted", "config": overrides,
            "developerInstructions": "Bounded plan diagnostic: use update_plan once as requested; do not read files, execute commands, browse, delegate or use other tools."
        }))?,
    })).await??;
    if !started.thread.ephemeral {
        let _ = timeout(
            Duration::from_secs(10),
            client.request_typed::<serde_json::Value>(ClientRequest::ThreadArchive {
                request_id: RequestId::Integer(24),
                params: serde_json::from_value(json!({"threadId": started.thread.id}))?,
            }),
        )
        .await;
        anyhow::bail!("server did not acknowledge an ephemeral diagnostic; no model turn started");
    }
    let owner = ThreadId::from_string(&started.thread.id)?;
    let turn: TurnStartResponse = timeout(Duration::from_secs(30), client.request_typed(ClientRequest::TurnStart {
        request_id: RequestId::Integer(22), params: serde_json::from_value(json!({"threadId": started.thread.id,
            "input": [{"type": "text", "text": format!("Call update_plan exactly once with one step named {MARKER} and status in_progress, then reply done. Use no other tool.")}]}))?,
    })).await??;
    let handle = client.request_handle();
    let observed = timeout(Duration::from_secs(90), async {
        let mut record = None;
        let mut legacy = None;
        loop {
            match client.next_event().await {
                Some(AppServerEvent::ServerNotification(notification)) => match *notification {
                    ServerNotification::ItemCompleted(item) if item.thread_id == owner.to_string() && item.turn_id == turn.turn.id => {
                        if let ThreadItemPayload::FunctionCallOutput { name, namespace, output: codex_protocol::models::FunctionCallOutputBody::Text(output), .. } = &item.item.payload {
                            if let Some(snapshot) = TodoSnapshot::decode(name, namespace.as_deref(), output)? {
                                anyhow::ensure!(record.is_none(), "one requested operation produced multiple canonical todo records");
                                anyhow::ensure!(snapshot.args.plan.len() == 1 && snapshot.args.plan[0].step == MARKER
                                    && snapshot.args.plan[0].status == StepStatus::InProgress, "canonical accepted plan differs from the diagnostic");
                                record = Some(item);
                            }
                        }
                    }
                    ServerNotification::TurnCompleted(done) if done.thread_id == owner.to_string() && done.turn.id == turn.turn.id => {
                        anyhow::ensure!(done.turn.status == AppServerTurnStatus::Completed, "diagnostic turn failed");
                        let record = record.ok_or_else(|| anyhow::anyhow!("diagnostic completed without canonical capture"))?;
                        let legacy = legacy.ok_or_else(|| anyhow::anyhow!("diagnostic completed without compatible legacy fanout"))?;
                        return Ok((record, legacy));
                    }
                    ServerNotification::TurnPlanUpdated(plan) if plan.thread_id == owner.to_string() && plan.turn_id == turn.turn.id => {
                        anyhow::ensure!(legacy.is_none(), "one requested operation produced duplicate legacy fanout");
                        legacy = Some(plan);
                    }
                    _ => {}
                },
                Some(AppServerEvent::ServerRequest(request)) => client.reject_server_request(request.id().clone(),
                    codex_app_server_protocol::JSONRPCErrorError { code: -32000, message: "diagnostic rejects non-plan approvals".to_owned(), data: None }).await?,
                Some(AppServerEvent::Disconnected { .. }) | None => anyhow::bail!("diagnostic connection ended"),
                _ => {}
            }
        }
    }).await;
    if !matches!(&observed, Ok(Ok(_))) {
        let _ = timeout(
            Duration::from_secs(10),
            handle.request_typed::<serde_json::Value>(ClientRequest::TurnInterrupt {
                request_id: RequestId::Integer(23),
                params: serde_json::from_value(
                    json!({"threadId": owner.to_string(), "turnId": turn.turn.id}),
                )?,
            }),
        )
        .await;
    }
    let (item, legacy) = observed??;
    let ThreadItemPayload::FunctionCallOutput {
        name,
        namespace,
        output: codex_protocol::models::FunctionCallOutputBody::Text(output),
        ..
    } = &item.item.payload
    else {
        unreachable!()
    };
    let recorded = TodoSnapshot::decode(name, namespace.as_deref(), output)?
        .expect("validated canonical record");
    let legacy_args = UpdatePlanArgs {
        explanation: legacy.explanation.clone(),
        plan: legacy
            .plan
            .iter()
            .map(|step| codex_protocol::plan_tool::PlanItemArg {
                step: step.step.clone(),
                status: match step.status {
                    codex_app_server_protocol::TurnPlanStepStatus::Pending => StepStatus::Pending,
                    codex_app_server_protocol::TurnPlanStepStatus::InProgress => {
                        StepStatus::InProgress
                    }
                    codex_app_server_protocol::TurnPlanStepStatus::Completed => {
                        StepStatus::Completed
                    }
                },
            })
            .collect(),
    };
    anyhow::ensure!(
        recorded.args == legacy_args,
        "canonical and legacy accepted results differ"
    );
    peer.verify()?;
    let (mut widget, _, mut events, _ops) =
        crate::chatwidget::tests::make_chatwidget_manual_with_sender().await;
    widget.thread_id = Some(owner);
    widget.begin_todo_restore(owner, Some(1));
    // Feed both notifications actually observed from the executing peer. A
    // capable client must render only the canonical accepted operation.
    widget.handle_server_notification(ServerNotification::ItemCompleted(item.clone()), None);
    widget.handle_server_notification(ServerNotification::TurnPlanUpdated(legacy), None);
    let mut cells: Vec<Arc<dyn HistoryCell>> = vec![Arc::new(history_cell::new_user_prompt(
        "Connected canonical capture check".to_owned(),
        vec![],
        vec![],
        vec![],
    ))];
    let mut ordinary = crate::exec_cell::new_active_exec_command(
        "ordinary".to_owned(),
        vec!["echo".to_owned(), "fixture".to_owned()],
        vec![],
        codex_app_server_protocol::CommandExecutionSource::Agent,
        None,
        false,
    );
    ordinary.complete_call(
        "ordinary",
        crate::exec_cell::CommandOutput::new(
            0,
            "CONNECTED_ORDINARY_OUTPUT_MUST_REMAIN_COLLAPSED".to_owned(),
        ),
        std::time::Duration::ZERO,
    );
    cells.push(Arc::new(ordinary));
    while let Ok(event) = events.try_recv() {
        if let AppEvent::InsertHistoryCell(cell) = event {
            cells.push(Arc::from(cell));
        }
    }
    anyhow::ensure!(
        cells
            .iter()
            .filter(|cell| cell.as_any().is::<history_cell::PlanUpdateCell>())
            .count()
            == 1,
        "canonical and legacy live delivery did not render exactly once"
    );
    let area = ratatui::layout::Rect::new(0, 0, 80, 28);
    let mut buffer = ratatui::buffer::Buffer::empty(area);
    let mut view = crate::transcript_view::TranscriptView::default();
    view.sync_turn_details(&cells, true, None);
    view.render(area, &mut buffer, &cells);
    let frame = (0..area.height)
        .map(|y| {
            (0..area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    anyhow::ensure!(
        frame.contains(MARKER),
        "canonical native checklist was not visible"
    );
    anyhow::ensure!(
        !frame.contains("CONNECTED_ORDINARY_OUTPUT_MUST_REMAIN_COLLAPSED"),
        "ordinary tool output was exposed"
    );
    peer.verify()?;
    client.shutdown().await?;
    let mut rendered = std::fs::File::create_new(evidence.with_extension("frame.txt"))?;
    rendered.write_all(frame.as_bytes())?;
    let file = std::fs::File::create_new(evidence)?;
    serde_json::to_writer_pretty(
        file,
        &json!({"schema": 2, "kind": "connected-todo-continuity",
        "server_version": server_version, "server_home": server_home, "server_pid": peer.pid,
        "server_process_created": peer.created.to_string(), "server_executable": peer.executable,
        "server_executable_sha256": peer.sha256, "todo_snapshot_version": 1, "canonical_capture": true,
        "plan_rendered": true, "tools_collapsed": true, "canonical_legacy_deduplicated": true, "ephemeral_acknowledged": true,
        "probe_control_commit": option_env!("STABLE_GIT_COMMIT"), "frame_sha256": format!("{:x}", Sha256::digest(frame.as_bytes()))}),
    )?;
    Ok(())
}
