//! Observe only the bottom pane: an inline history cell cannot satisfy these checks.
use super::*;
use crate::bottom_pane::ComposerRenderOptions;
use codex_app_server_protocol::TurnPlanStep;
use codex_app_server_protocol::TurnPlanStepStatus::{Completed, InProgress, Pending};
use codex_app_server_protocol::TurnPlanUpdatedNotification;

fn notification(
    chat: &ChatWidget,
    turn: &str,
    steps: &[(&str, TurnPlanStepStatus)],
) -> ServerNotification {
    ServerNotification::TurnPlanUpdated(TurnPlanUpdatedNotification {
        thread_id: chat.thread_id.expect("bound thread").to_string(),
        turn_id: turn.into(),
        explanation: Some("history only".into()),
        plan: steps
            .iter()
            .map(|(step, status)| TurnPlanStep {
                step: (*step).into(),
                status: *status,
            })
            .collect(),
    })
}

fn update(chat: &mut ChatWidget, steps: &[(&str, TurnPlanStepStatus)]) {
    chat.handle_server_notification(notification(chat, "first", steps), None);
}

fn pane(chat: &ChatWidget, width: u16) -> String {
    frame(chat, width, 30)
}

fn frame(chat: &ChatWidget, width: u16, height: u16) -> String {
    let bottom = chat.bottom_pane_renderable(ComposerRenderOptions {
        plan_viewport: Some(ratatui::layout::Size::new(width, height)),
        ..Default::default()
    });
    let area = Rect::new(0, 0, width, bottom.desired_height(width));
    let mut buf = Buffer::empty(area);
    bottom.render(area, &mut buf);
    buf.content
        .chunks(usize::from(width))
        .map(|row| {
            // Buffer uses a continuation cell for the second column of wide glyphs.
            let mut text = String::new();
            let mut col = 0;
            while col < row.len() {
                let glyph = row[col].symbol();
                text.push_str(glyph);
                col += crate::width::display_width(glyph).max(1);
            }
            text.trim_end().to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn start(chat: &mut ChatWidget) {
    chat.thread_id = Some(ThreadId::new());
    handle_turn_started(chat, "first");
}

#[tokio::test]
async fn pinned_plan_space() {
    let (mut chat, _tx, _rx, _ops) = make_chatwidget_manual_with_sender().await;
    start(&mut chat);
    chat.handle_paste("visible draft".into());
    let baseline = frame(&chat, 80, 8);
    update(
        &mut chat,
        &[
            ("t1", Completed),
            ("t2", Completed),
            ("t3", Completed),
            ("t4", InProgress),
            ("t5", Pending),
            ("t6", Pending),
        ],
    );
    let tall = frame(&chat, 80, 24);
    let short = frame(&chat, 80, 12);
    let tiny = frame(&chat, 80, 8);
    assert!(tall.contains("▸ t4") && tall.contains("3/6"), "{tall}");
    assert_eq!(
        tall.lines()
            .filter(|l| l.contains(" t") && l.contains(['✓', '▸', '□']))
            .count(),
        5
    );
    assert!(
        short.contains("▸ t4") && short.contains("visible draft"),
        "{short}"
    );
    assert!(
        short.lines().count() <= 9 && short.lines().count() < tall.lines().count(),
        "{short}"
    );
    assert!(tiny.contains("visible draft"));
    assert_eq!(tiny.lines().count(), baseline.lines().count());
    assert!(!tiny.contains("t4"));
    assert!(frame(&chat, 80, 24).contains("▸ t4"));
}

#[tokio::test]
async fn pinned_plan_live_replacement() {
    let (mut chat, _tx, _rx, _ops) = make_chatwidget_manual_with_sender().await;
    start(&mut chat);
    chat.handle_paste("keep my draft".into());
    let before = pane(&chat, 80);
    assert!(before.contains("keep my draft"));
    update(
        &mut chat,
        &[
            ("read files", Completed),
            ("review implementation", InProgress),
            ("ship", Pending),
        ],
    );
    chat.bottom_pane.hide_status_indicator();
    let frame = pane(&chat, 80);
    assert!(
        frame.contains("1/3") && !frame.contains("history only"),
        "{frame}"
    );
    let indices = [
        "read files",
        "review implementation",
        "ship",
        "keep my draft",
    ]
    .map(|label| frame.find(label).expect("missing label"));
    assert!(indices.windows(2).all(|pair| pair[0] < pair[1]), "{frame}");
    update(&mut chat, &[("different plan", Pending)]);
    let replaced = pane(&chat, 80);
    assert!(replaced.contains("different plan") && replaced.contains("0/1"));
    assert!(!replaced.contains("read files") && !replaced.contains('▸'));
    update(&mut chat, &[]);
    let cleared = pane(&chat, 80);
    assert!(!cleared.contains("different plan") && cleared.contains("keep my draft"));
}

#[tokio::test]
async fn pinned_plan_lifecycle() {
    let (mut chat, _tx, _rx, _ops) = make_chatwidget_manual_with_sender().await;
    start(&mut chat);
    update(&mut chat, &[("unfinished work", InProgress)]);
    assert!(pane(&chat, 80).contains("unfinished work"));
    handle_turn_interrupted(&mut chat, "first");
    let stopped = pane(&chat, 80);
    assert!(
        stopped.contains("unfinished work") && !stopped.contains('▸'),
        "{stopped}"
    );
    handle_turn_started(&mut chat, "second");
    assert!(!pane(&chat, 80).contains("unfinished work"));
    let done = notification(&chat, "second", &[("new goal", Completed)]);
    chat.handle_server_notification(done, None);
    update(&mut chat, &[("obsolete", InProgress)]);
    let current = pane(&chat, 80);
    assert!(
        current.contains("new goal") && !current.contains("obsolete"),
        "{current}"
    );
    handle_turn_completed(&mut chat, "second", None);
    assert!(!pane(&chat, 80).contains("new goal"));
}

#[tokio::test]
async fn pinned_plan_window() {
    let (mut chat, _tx, _rx, _ops) = make_chatwidget_manual_with_sender().await;
    start(&mut chat);
    let long = "check 東京\nline ".repeat(20);
    update(
        &mut chat,
        &[
            ("oldest", Completed),
            ("two", Completed),
            ("three", Completed),
            ("four", Completed),
            ("five", Completed),
            ("six", Completed),
            (&long, InProgress),
            ("last", Pending),
        ],
    );
    let narrow = pane(&chat, 38);
    assert!(
        narrow.contains("check 東京") && narrow.contains('…') && narrow.contains("6/8"),
        "{narrow}"
    );
    assert!(!narrow.contains("oldest") && narrow.contains("last"));
    assert_eq!(narrow.lines().filter(|l| l.contains("check")).count(), 1);
    let wide = pane(&chat, 108);
    assert_eq!(narrow.lines().count(), wide.lines().count());
    assert!(wide.matches("check").count() > narrow.matches("check").count());
}

#[tokio::test]
async fn pinned_plan_background() {
    let (mut a, _tx, _rx, _ops) = make_chatwidget_manual_with_sender().await;
    let (mut b, _tx2, _rx2, _ops2) = make_chatwidget_manual_with_sender().await;
    start(&mut a);
    start(&mut b);
    update(&mut a, &[("first conversation", InProgress)]);
    update(&mut b, &[("second conversation", Pending)]);
    assert!(pane(&a, 80).contains("first conversation"));
    let next = notification(&a, "first", &[("background update", InProgress)]);
    a.apply_parked_notification(next);
    let first = pane(&a, 80);
    let second = pane(&b, 80);
    assert!(first.contains("background update") && !first.contains("first conversation"));
    assert!(second.contains("second conversation") && !second.contains("background update"));
    a.reset_after_prompt_revert(None, &[]);
    assert!(!pane(&a, 80).contains("background update"));
}
