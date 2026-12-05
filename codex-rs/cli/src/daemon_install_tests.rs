use super::*;

#[test]
fn no_restart_cli_accepts_explicit_stopped_backend_policy() {
    use clap::Parser;

    assert!(
        crate::MultitoolCli::try_parse_from([
            "codex",
            "app-server",
            "daemon",
            "update",
            "--from-cli",
            "--yes",
            "--no-restart",
        ])
        .is_ok()
    );
}

#[test]
fn no_restart_cli_requires_from_cli() {
    use clap::Parser;

    assert!(
        crate::MultitoolCli::try_parse_from([
            "codex",
            "app-server",
            "daemon",
            "update",
            "--no-restart",
        ])
        .is_err()
    );
}

#[test]
fn no_restart_refuses_running_backend_even_with_yes() {
    let request = InstallRequest {
        source: "/cli/package".into(),
        version: "0.0.0".into(),
        destination: "/home/packages/app-server-daemon".into(),
        installed_version: Some("0.152.0".into()),
        restart_required: true,
    };

    assert!(confirm_install(&request, true, true).is_err());
    assert!(confirm_install(&request, true, false).unwrap());
}

#[test]
fn no_restart_allows_stopped_backend_without_prompt() {
    let request = InstallRequest {
        source: "/cli/package".into(),
        version: "0.0.0".into(),
        destination: "/home/packages/app-server-daemon".into(),
        installed_version: Some("0.152.0".into()),
        restart_required: false,
    };

    assert!(confirm_install(&request, true, true).unwrap());
}

#[test]
fn running_daemon_replacement_prompt() {
    let request = InstallRequest {
        source: "/cli/package".into(),
        version: "0.0.0".into(),
        destination: "/home/packages/app-server-daemon".into(),
        installed_version: Some("0.152.0".into()),
        restart_required: true,
    };
    insta::assert_snapshot!(describe_install(&request), @r"
    Replace installed daemon version 0.152.0 with CLI version 0.0.0 from /cli/package.
    The daemon package will be installed in /home/packages/app-server-daemon.
    The selected package will be pinned. Run `codex app-server daemon update` to return to production updates.
    The running daemon will restart; active or queued work may be interrupted.
    ");
}
