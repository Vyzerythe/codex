//! Downstream feature contract. Exercise the production viewport, not raw tool text.
use super::*;
use codex_app_server_protocol::CommandExecutionSource;
use codex_protocol::models::MessagePhase;
use codex_protocol::plan_tool::{PlanItemArg, StepStatus, UpdatePlanArgs};
use crossterm::event::KeyCode;
use ratatui::style::Modifier;
use std::io::Write as _;

fn prompt() -> Arc<dyn HistoryCell> {
    Arc::new(crate::history_cell::new_user_prompt(
        "Check the maintained behavior".into(),
        vec![],
        vec![],
        vec![],
    ))
}

fn plan(items: &[(&str, StepStatus)]) -> Arc<dyn HistoryCell> {
    Arc::new(crate::history_cell::new_plan_update(UpdatePlanArgs {
        explanation: None,
        plan: items
            .iter()
            .map(|(step, status)| PlanItemArg {
                step: (*step).into(),
                status: status.clone(),
            })
            .collect(),
    }))
}

fn command(label: &str) -> Arc<dyn HistoryCell> {
    let mut command = crate::exec_cell::new_active_exec_command(
        label.into(),
        vec!["echo".into(), label.into()],
        vec![],
        CommandExecutionSource::Agent,
        None,
        false,
    );
    command.complete_call(
        label,
        crate::exec_cell::CommandOutput::new(0, "UNEXPANDED_OUTPUT_SENTINEL".into()),
        std::time::Duration::ZERO,
    );
    Arc::new(command)
}

fn completed(cells: &mut Vec<Arc<dyn HistoryCell>>) {
    cells.push(Arc::new(
        crate::history_cell::AgentMarkdownCell::new(
            "Final result".into(),
            std::path::Path::new("."),
        )
        .with_phase(Some(MessagePhase::FinalAnswer)),
    ));
    cells.push(Arc::new(crate::history_cell::FinalMessageSeparator::new(
        None, None,
    )));
}

fn frame(view: &mut TranscriptView, cells: &[Arc<dyn HistoryCell>], width: u16) -> Buffer {
    // The second negative control changes this setting without editing expectations.
    let collapse = std::env::var_os("TODO_VISIBILITY_CONTROL_UNCOLLAPSED").is_none();
    view.sync_turn_details(cells, collapse, None);
    let buffer = super::tests::render(view, cells, width, 28);
    if let Some(directory) = std::env::var_os("TODO_VISIBILITY_FRAMES") {
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!("{}.txt", uuid::Uuid::new_v4()));
        let mut file = std::fs::File::create_new(path).unwrap();
        writeln!(
            file,
            "[todo-frame width={width}]\n{}",
            super::tests::text(&buffer)
        )
        .unwrap();
    }
    buffer
}

fn text(buffer: &Buffer) -> String {
    super::tests::text(buffer)
}

#[test]
fn todo_visibility_native_steps_and_statuses() {
    let cells = vec![
        prompt(),
        plan(&[
            ("done-step", StepStatus::Completed),
            ("active-step", StepStatus::InProgress),
            ("waiting-step", StepStatus::Pending),
        ]),
    ];
    let buffer = frame(&mut TranscriptView::default(), &cells, 80);
    let output = text(&buffer);
    assert!(
        output.contains("Updated Plan") && output.contains("1/3 complete"),
        "{output}"
    );
    for step in ["done-step", "active-step", "waiting-step"] {
        assert!(output.contains(step), "missing {step}: {output}");
    }
    let done_row = output
        .lines()
        .position(|row| row.contains("done-step"))
        .unwrap() as u16;
    assert!((0..80).any(|x| {
        buffer[(x, done_row)]
            .modifier
            .contains(Modifier::CROSSED_OUT)
    }));
    let step_style = |label: &str| {
        let (y, line) = output
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains(label))
            .unwrap();
        let byte = line.find(label).unwrap();
        let x = line[..byte].chars().count() as u16;
        buffer[(x, y as u16)].modifier
    };
    assert!(step_style("active-step").contains(Modifier::BOLD));
    assert!(!step_style("active-step").contains(Modifier::DIM));
    assert!(step_style("waiting-step").contains(Modifier::DIM));
    assert!(!step_style("waiting-step").contains(Modifier::BOLD));
}

#[test]
fn todo_visibility_ordinary_tools_stay_collapsed() {
    let cells = vec![
        prompt(),
        command("before"),
        plan(&[("visible-step", StepStatus::InProgress)]),
        command("after"),
    ];
    let mut view = TranscriptView::default();
    let output = text(&frame(&mut view, &cells, 80));
    assert!(output.contains("visible-step"), "{output}");
    assert!(
        output.contains("before") && output.contains("after"),
        "{output}"
    );
    assert!(output.contains('▸'), "missing tool disclosure: {output}");
    assert!(
        !output.contains("UNEXPANDED_OUTPUT_SENTINEL"),
        "tool output leaked: {output}"
    );
    // Opening the ordinary group still works; the negative assertion is not a missing-data pass.
    view.handle_key(KeyCode::F(4).into(), &cells);
    view.handle_key(KeyCode::Enter.into(), &cells);
    let expanded = text(&frame(&mut view, &cells, 80));
    assert!(
        expanded.contains('▾'),
        "tool disclosure did not open: {expanded}"
    );
}

#[test]
fn todo_visibility_completion_does_not_hide_checklist() {
    let mut cells = vec![
        prompt(),
        command("before"),
        plan(&[("completed-visible-step", StepStatus::Completed)]),
        command("after"),
    ];
    completed(&mut cells);
    let output = text(&frame(&mut TranscriptView::default(), &cells, 80));
    assert!(output.contains("completed-visible-step"), "{output}");
    assert!(output.contains("Final result"), "{output}");
    assert!(!output.contains("UNEXPANDED_OUTPUT_SENTINEL"), "{output}");
}

#[test]
fn todo_visibility_later_updates_refresh_progress() {
    let mut cells = vec![prompt(), plan(&[("first-stage", StepStatus::InProgress)])];
    let mut view = TranscriptView::default();
    assert!(text(&frame(&mut view, &cells, 80)).contains("0/1 complete"));
    cells.push(plan(&[("second-stage", StepStatus::Completed)]));
    let output = text(&frame(&mut view, &cells, 80));
    assert!(
        output.contains("second-stage") && output.contains("1/1 complete"),
        "{output}"
    );
}

#[test]
fn todo_visibility_reconstructed_cells_remain_visible() {
    let args: UpdatePlanArgs =
        serde_json::from_str(r#"{"plan":[{"step":"restored-step","status":"in_progress"}]}"#)
            .unwrap();
    let mut cells: Vec<Arc<dyn HistoryCell>> = vec![
        prompt(),
        command("restored-command"),
        Arc::new(crate::history_cell::new_plan_update(args)),
    ];
    completed(&mut cells);
    cells.push(prompt());
    let output = text(&frame(&mut TranscriptView::default(), &cells, 80));
    assert!(output.contains("restored-step"), "{output}");
    assert!(!output.contains("UNEXPANDED_OUTPUT_SENTINEL"), "{output}");
}

#[test]
fn todo_visibility_long_plan_expands_and_reflows() {
    let cells = vec![
        prompt(),
        plan(&[
            (
                "active words active words active words active words active words active words",
                StepStatus::InProgress,
            ),
            ("second-step", StepStatus::Pending),
            ("third-step", StepStatus::Pending),
            ("fourth-step", StepStatus::Pending),
            ("fifth-step", StepStatus::Pending),
            ("tail-step", StepStatus::Pending),
        ]),
    ];
    let mut view = TranscriptView::default();
    let compact = text(&frame(&mut view, &cells, 32));
    assert!(compact.contains("Updated Plan"), "{compact}");
    assert!(
        !compact.contains("tail-step"),
        "preview unexpectedly expanded: {compact}"
    );
    view.handle_key(KeyCode::F(4).into(), &cells);
    view.handle_key(KeyCode::Enter.into(), &cells);
    let expanded = text(&frame(&mut view, &cells, 32));
    assert!(
        expanded.contains("tail-step"),
        "long plan did not expand: {expanded}"
    );
    let wider = text(&frame(&mut view, &cells, 80));
    assert!(
        wider.contains("tail-step") && wider.contains("active words"),
        "{wider}"
    );
}

#[test]
fn todo_visibility_no_plan_keeps_normal_tool_behavior() {
    let cells = vec![prompt(), command("ordinary-command")];
    let output = text(&frame(&mut TranscriptView::default(), &cells, 80));
    assert!(output.contains("ordinary-command"), "{output}");
    assert!(!output.contains("Updated Plan"), "{output}");
    assert!(!output.contains("UNEXPANDED_OUTPUT_SENTINEL"), "{output}");
}
