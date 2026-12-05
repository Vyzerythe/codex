//! Compact known audit instructions without changing their model or raw text.

use super::activity_preview::clipped_line;
use crate::terminal_hyperlinks::HyperlinkLine;
use crate::terminal_hyperlinks::plain_hyperlink_lines;
use ratatui::style::Stylize;
use ratatui::text::Line;

pub(super) struct AuditInstructions {
    pub id: String,
    notices: Vec<String>,
}

impl AuditInstructions {
    pub fn compact_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        let mut lines = vec![clipped_line(
            Line::from("• Hook audit instructions".dim()),
            width,
        )];
        for notice in &self.notices {
            lines.extend(plain_hyperlink_lines(
                notice
                    .lines()
                    .map(|line| Line::from(line.to_owned()))
                    .collect(),
            ));
        }
        lines
    }
}

/// Only the managed initial audit packet has this layout. Retries, unknown packets,
/// and other hooks keep their original display. Unknown sections are never elided.
pub(super) fn audit_instructions(text: &str, run_id: &str) -> Option<AuditInstructions> {
    let (order, source) = run_id.strip_prefix("stop:")?.split_once(':')?;
    if order.parse::<u64>().is_err()
        || source.rsplit(['/', '\\']).next() != Some("hooks-codex.json")
        || text
            .bytes()
            .any(|byte| byte.is_ascii_control() && !matches!(byte, b'\t' | b'\r' | b'\n'))
    {
        return None;
    }
    let normalized = text.replace("\r\n", "\n");
    let mut body = normalized.trim();
    if body.starts_with("[HOOK OUTPUT TRUNCATED FOR TRANSPORT]\n") {
        let (prefix, rest) = body.split_once("\n\n")?;
        let rows: Vec<_> = prefix.lines().collect();
        if rows.len() != 4
            || !rows[1].starts_with("Read the complete audit before responding: ")
            || rows[2]
                .strip_prefix("Original characters: ")?
                .parse::<usize>()
                .is_err()
            || !hex_token(rows[3].strip_prefix("SHA-256: ")?, 64)
        {
            return None;
        }
        body = rest.trim_start();
    }
    let mut sections = body
        .split("\n\n------------------------------------------------------------------------\n\n");
    let header = sections.next()?;
    let mut lines = header.lines();
    if lines.next()? != "[REPLY COMPOSITION]" {
        return None;
    }
    let token = lines
        .next()?
        .strip_prefix("[AUDIT REPLY ROUND ")?
        .strip_suffix(']')?;
    let instructions: Vec<_> = lines.collect();
    if !hex_token(token, 32) || instructions.is_empty() {
        return None;
    }
    // A recognized round never authorizes eliding new diagnostic text in its header.
    let header_notices = instructions
        .into_iter()
        .filter(|line| !composition_instruction(line))
        .collect::<Vec<_>>()
        .join("\n");
    let mut notices = Vec::new();
    if !header_notices.trim().is_empty() {
        notices.push(header_notices);
    }
    notices.extend(
        sections
            .filter(|section| !instruction_section(section.trim_start()))
            .map(|section| section.trim().to_owned())
            .filter(|section| !section.is_empty()),
    );
    Some(AuditInstructions {
        id: format!("hook:{run_id}:audit:{token}"),
        notices,
    })
}

fn hex_token(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn instruction_section(section: &str) -> bool {
    let heading = section.lines().next().unwrap_or_default();
    matches!(
        heading,
        "[SELF-REVIEW CHECKPOINT]"
            | "[READ-BEFORE-ASSERT AUDIT]"
            | "[SEARCH-COVERAGE AUDIT]"
            | "[PURPOSE-AUDIT]"
            | "[PLAN-LIVENESS]"
            | "[TODO-SPINE]"
            | "[RECORD-AUDIT]"
            | "Approved scope retained by the hooks, beside your task rows since it."
            | "Task rows closed or changed since the last purpose audit (original beside now, with the closing text):"
    )
}

fn composition_instruction(line: &str) -> bool {
    line.trim().is_empty()
        || line == "[HANDOFF OWNER finalizer-v1]"
        || [
            "Your previous reply already shown to the director stands as the deliverable.",
            "## self-review — ", "## read-audit — ", "## search-audit — ", "## purpose-audit — ",
            "In ## self-review, name at least one changed file verbatim:",
            "Complete the audit reconciliations first. Reserve HANDOFF for the separate finalization request",
        ].iter().any(|prefix| line.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use codex_app_server_protocol::{
        HookEventName, HookExecutionMode, HookHandlerType, HookOutputEntry, HookOutputEntryKind,
        HookRunStatus, HookRunSummary, HookScope, HookSource,
    };

    const RUN: &str = "stop:25:C:\\hooks\\hooks-codex.json";

    fn packet() -> String {
        let separator = format!("\n\n{}\n\n", "-".repeat(72));
        [
            "[REPLY COMPOSITION]\n[AUDIT REPLY ROUND 0123456789abcdef0123456789abcdef]\nComplete the audit reconciliations.\n[CODEX-HOOKS ERROR] Unexpected header failure.",
            "[CODEX-HOOKS ERROR] A source could not be acquired.",
            "[READ-BEFORE-ASSERT AUDIT]\nInventory: sample.txt was read whole.\nRead the required sources before responding.",
            "[PURPOSE-AUDIT]\nCompare the governing request with the result.",
            "[NEW HOOK NOTICE]\nThis unrecognized notice must remain visible.",
        ].join(&separator)
    }

    fn live(text: &str, id: &str, warning: bool) -> HookCell {
        let mut entries = vec![HookOutputEntry {
            kind: HookOutputEntryKind::Feedback,
            text: text.into(),
        }];
        if warning {
            entries.push(HookOutputEntry {
                kind: HookOutputEntryKind::Warning,
                text: "An independent warning needs attention.".into(),
            });
        }
        new_completed_hook_cell(HookRunSummary {
            id: id.into(),
            event_name: HookEventName::Stop,
            handler_type: HookHandlerType::Command,
            execution_mode: HookExecutionMode::Sync,
            scope: HookScope::Turn,
            source_path: test_path_buf("/hooks/hooks-codex.json").abs().into(),
            source: HookSource::User,
            display_order: 25,
            status: HookRunStatus::Blocked,
            status_message: None,
            started_at: 1,
            completed_at: Some(2),
            duration_ms: Some(1),
            entries,
        })
    }

    fn compact(cell: &dyn HistoryCell) -> String {
        cell.compact_hyperlink_lines(80)
            .iter()
            .map(|line| line.line.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn quiet_hook_audit_live_and_replay_keep_details_and_prominent_notices() {
        let body = packet();
        let transport = format!(
            "[HOOK OUTPUT TRUNCATED FOR TRANSPORT]\nRead the complete audit before responding: C:/state/audit.txt\nOriginal characters: 30000\nSHA-256: {}\n\n{body}\n...[transport truncated; read the complete audit above]",
            "0".repeat(64),
        );
        let inventory = (0..1000)
            .map(|index| format!("Inventory: sample-{index}.txt was read whole."))
            .collect::<Vec<_>>()
            .join("\n");
        let long = body.replace("Inventory: sample.txt was read whole.", &inventory);
        for body in [body.clone(), body.replace('\n', "\r\n"), transport, long] {
            let cells: Vec<Box<dyn HistoryCell>> = vec![
                Box::new(live(&body, RUN, false)),
                Box::new(HookPromptCell::new(body.clone(), RUN.into())),
            ];
            for cell in &cells {
                let short = compact(cell.as_ref());
                assert!(short.contains("Hook audit instructions"));
                assert!(!short.contains("Inventory:"));
                assert!(!short.contains("Compare the governing request"));
                assert!(short.contains("A source could not be acquired"));
                assert!(short.contains("Unexpected header failure"));
                assert!(short.contains("This unrecognized notice must remain visible"));
                assert!(!cell.activity_ids().is_empty());
                let raw: Vec<_> = cell
                    .raw_lines()
                    .iter()
                    .map(|line| line.to_string())
                    .collect();
                let expanded: Vec<_> = cell
                    .expanded_hyperlink_lines(80)
                    .iter()
                    .map(|line| line.line.to_string())
                    .collect();
                for source in body.lines().filter(|line| !line.is_empty()) {
                    assert!(
                        raw.iter()
                            .any(|line| line.trim_end_matches('\r').ends_with(source)),
                        "missing raw line: {source:?}"
                    );
                    assert!(
                        expanded
                            .iter()
                            .any(|line| line.trim_end_matches('\r').ends_with(source)),
                        "missing expanded line: {source:?}"
                    );
                }
            }
            assert_eq!(cells[0].activity_ids(), cells[1].activity_ids());
        }
    }

    #[test]
    fn quiet_hook_audit_unknown_packets_and_warning_entries_stay_full() {
        let body = packet();
        for (text, run, warning) in [
            (body.clone(), "stop:25:C:\\foreign.json", false),
            (
                body.replace("AUDIT REPLY ROUND", "UNKNOWN REPLY ROUND"),
                RUN,
                false,
            ),
            (
                body.replace("0123456789abcdef0123456789abcdef", "invalid-token"),
                RUN,
                false,
            ),
            (body.clone(), RUN, true),
        ] {
            let cell = live(&text, run, warning);
            assert!(compact(&cell).contains("Inventory: sample.txt"));
            assert!(cell.activity_ids().is_empty());
            if warning {
                assert!(compact(&cell).contains("An independent warning needs attention"));
            }
        }
    }
}
