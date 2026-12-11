//! Retained hook prompts use the same compact/full boundary as live hook feedback.

use super::HistoryCell;
use super::activity_preview::clipped_line;
use super::handoff_envelope::routine_handoff;
use super::hook_instructions::audit_instructions;
use super::plain_lines;
use crate::terminal_hyperlinks::HyperlinkLine;
use ratatui::style::Stylize;
use ratatui::text::Line;

#[derive(Debug)]
pub(crate) struct HookPromptCell {
    text: String,
    run_id: String,
}

impl HookPromptCell {
    pub(crate) fn new(text: String, run_id: String) -> Self {
        Self { text, run_id }
    }
}

pub(super) fn routine_summary(width: u16) -> Vec<HyperlinkLine> {
    vec![clipped_line(
        Line::from("• HANDOFF instructions".dim()),
        width,
    )]
}

impl HistoryCell for HookPromptCell {
    fn display_lines(&self, _width: u16) -> Vec<Line<'static>> {
        let mut source = self.text.trim().lines();
        let mut lines = vec![
            vec![
                "hook prompt: ".dim(),
                source.next().unwrap_or_default().to_owned().into(),
            ]
            .into(),
        ];
        lines.extend(source.map(|line| Line::from(line.to_owned())));
        lines
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        plain_lines(self.display_lines(u16::MAX))
    }

    fn compact_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        if routine_handoff(&self.text, &self.run_id).is_some() {
            routine_summary(width)
        } else if let Some(audit) = audit_instructions(&self.text, &self.run_id) {
            audit.compact_lines(width)
        } else {
            self.display_hyperlink_lines(width)
        }
    }

    fn activity_ids(&self) -> Vec<String> {
        if let Some(request) = routine_handoff(&self.text, &self.run_id) {
            vec![format!("hook:{}:{request}", self.run_id)]
        } else if let Some(audit) = audit_instructions(&self.text, &self.run_id) {
            vec![audit.id]
        } else {
            Vec::new()
        }
    }
}
