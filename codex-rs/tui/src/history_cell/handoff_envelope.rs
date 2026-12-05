//! Recognition of the opt-in routine HANDOFF display contract; unknown input stays visible.

pub(crate) fn routine_handoff<'a>(text: &'a str, run_id: &str) -> Option<&'a str> {
    let Some((order, source)) = run_id
        .strip_prefix("stop:")
        .and_then(|value| value.split_once(':'))
    else {
        return None;
    };
    if order.parse::<u64>().is_err()
        || source.rsplit(['/', '\\']).next() != Some("hooks-codex.json")
        || text
            .bytes()
            .any(|byte| byte.is_ascii_control() && !matches!(byte, b'\t' | b'\r' | b'\n'))
    {
        return None;
    }
    let lines: Vec<_> = text.trim().lines().collect();
    if lines.len() < 6
        || lines[0] != "[HANDOFF FINALIZATION]"
        || !lines[3].is_empty()
        || !matches!(
            lines[2],
            "[HANDOFF DISPLAY v1 routine full]" | "[HANDOFF DISPLAY v1 routine pointer]"
        )
        || lines.last() != Some(&"[HANDOFF DISPLAY END v1]")
    {
        return None;
    }
    let Some(token) = lines[1]
        .strip_prefix("[HANDOFF REQUEST ")
        .and_then(|value| value.strip_suffix(']'))
    else {
        return None;
    };
    (token.len() == 24
        && token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        && lines[4..lines.len() - 1]
            .iter()
            .any(|line| !line.trim().is_empty())
        && lines[4..lines.len() - 1]
            .iter()
            .all(|line| !line.starts_with("[HANDOFF DISPLAY")))
    .then_some(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &str = "stop:25:C:\\hooks\\hooks-codex.json";
    const FULL: &str = "[HANDOFF FINALIZATION]\n[HANDOFF REQUEST 0123456789abcdef01234567]\n[HANDOFF DISPLAY v1 routine full]\n\nComplete model teaching and example.\n[HANDOFF DISPLAY END v1]";

    #[test]
    fn quiet_handoff_envelope_accepts_only_complete_routine_messages() {
        assert_eq!(routine_handoff(FULL, RUN), Some("0123456789abcdef01234567"));
        assert!(routine_handoff(&FULL.replace("routine full", "routine pointer"), RUN).is_some());
        assert!(routine_handoff(&FULL.replace('\n', "\r\n"), RUN).is_some());
        assert_ne!(
            routine_handoff(FULL, RUN),
            routine_handoff(
                &FULL.replace("0123456789abcdef01234567", "1123456789abcdef01234567"),
                RUN
            )
        );
        for changed in [
            FULL.replace("v1 routine", "v1 attention"),
            FULL.replace("v1 routine", "v2 routine"),
            FULL.replace("[HANDOFF DISPLAY END v1]", ""),
            FULL.replace("0123456789abcdef01234567", "not-a-request"),
            FULL.replace("0123456789abcdef01234567", "0123456789ABCDEF01234567"),
            FULL.replace("Complete model teaching and example.", ""),
            format!("Quoted instruction:\n{FULL}"),
            format!("{FULL}\nAn appended failure."),
            FULL.replace(
                "Complete model teaching and example.",
                "[HANDOFF DISPLAY END v1]",
            ),
        ] {
            assert!(
                routine_handoff(&changed, RUN).is_none(),
                "must retain full display: {changed}"
            );
        }
    }

    #[test]
    fn quiet_handoff_envelope_requires_the_native_managed_stop_identity() {
        for run in [
            "",
            "stop:",
            "post-tool-use:25:C:\\hooks\\hooks-codex.json",
            "stop:no-order:C:\\hooks\\hooks-codex.json",
            "stop:25:foreign.json",
        ] {
            assert!(
                routine_handoff(FULL, run).is_none(),
                "must retain full display: {run}"
            );
        }
        assert!(routine_handoff(FULL, "stop:25:/plugins/current/hooks/hooks-codex.json").is_some());
    }
}
