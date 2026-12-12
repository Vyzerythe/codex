//! A bounded view of the latest reported checklist, independent of scrolling history.
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::render::renderable::Renderable;
use codex_protocol::plan_tool::PlanItemArg;
use codex_protocol::plan_tool::StepStatus;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::Widget;

pub(crate) struct Plan {
    steps: Vec<PlanItemArg>,
    anchor: usize,
    completed: usize,
}

impl Plan {
    pub(crate) fn new(steps: &[PlanItemArg]) -> Option<Self> {
        let last = steps.len().checked_sub(1)?;
        let anchor = steps
            .iter()
            .position(|s| matches!(s.status, StepStatus::InProgress))
            .or_else(|| {
                steps
                    .iter()
                    .position(|s| matches!(s.status, StepStatus::Pending))
            })
            .unwrap_or(last);
        let completed = steps
            .iter()
            .filter(|s| matches!(s.status, StepStatus::Completed))
            .count();
        let steps = steps
            .iter()
            .map(|s| PlanItemArg {
                step: crate::history_cell::sanitize_user_text(s.step.as_str().into())
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
                status: s.status.clone(),
            })
            .collect();
        Some(Self {
            steps,
            anchor,
            completed,
        })
    }

    pub(crate) fn preview(&self, running: bool, budget: u16, right: u16) -> Option<Preview<'_>> {
        if budget == 0 || (!running && self.completed == self.steps.len()) {
            return None;
        }
        Some(Preview {
            plan: self,
            running,
            rows: usize::from(budget.min(5)).min(self.steps.len()) as u16,
            right,
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Preview<'a> {
    plan: &'a Plan,
    running: bool,
    rows: u16,
    right: u16,
}

impl Renderable for Preview<'_> {
    fn desired_height(&self, width: u16) -> u16 {
        if width.saturating_sub(self.right) < 8 {
            0
        } else {
            self.rows
        }
    }

    fn render(&self, mut area: Rect, buf: &mut Buffer) {
        area.height = area.height.min(self.desired_height(area.width));
        area.width = area.width.saturating_sub(self.right);
        if area.is_empty() {
            return;
        }
        let plan = self.plan;
        let total = plan.steps.len();
        let rows = usize::from(area.height);
        // Allow one preceding step when there is still room for the next one.
        let start = plan
            .anchor
            .saturating_sub(usize::from(rows >= 3))
            .min(total - rows);
        for (offset, row) in area.rows().enumerate() {
            let index = start + offset;
            let item = &plan.steps[index];
            let (mark, style) = match item.status {
                StepStatus::Completed => ("✓", Style::default().dim().crossed_out()),
                StepStatus::InProgress if self.running => {
                    ("▸", crate::style::accent_style().bold())
                }
                StepStatus::InProgress => ("◌", Style::default().dim()),
                StepStatus::Pending => ("□", Style::default().dim()),
            };
            let mut width = usize::from(row.width);
            if index == plan.anchor {
                let count = format!("{}/{total}", plan.completed);
                if width >= count.len() + 12 {
                    width -= count.len() + 2;
                    Widget::render(Line::from(count).dim().right_aligned(), row, buf);
                }
            }
            let label = Line::from(format!("  {mark} {}", item.step)).style(style);
            Widget::render(
                truncate_line_with_ellipsis_if_overflow(label, width),
                row,
                buf,
            );
        }
    }
}
