# Todo-visible Codex maintenance

The maintained behavior is native checklist contents/status in the rich terminal
conversation while ordinary tool activity remains collapsible. Long plans retain
their normal preview and expansion; normal scrolling is unchanged.

## Protect the existing accepted package

Use the newest installed Python via `py` on Windows. This command accepts only the
already installed downstream baseline, with its independently checked CLI digest:

```powershell
py -B maintenance/todo-visible/maintain.py protect --expected-sha256 <accepted-cli-sha256> --expected-current <inspected-package-directory>
py -B maintenance/todo-visible/maintain.py status
```

`--home` before the subcommand selects an explicit Codex home; otherwise CODEX_HOME
or the normal user home applies. Protection takes the stock installer's
`packages/standalone/install.lock`, verifies the selected package, copies all files
into a new `custom/` package, verifies every copied file, and retargets `current`
once. It preserves the original package and never restarts a terminal. Custom
packages remain outside `releases/`, so the checked stock ownership guards refuse
replacement. Future upstream installer behavior must still be checked.

Status reports the selected client and separately managed server. It does not
claim the terminal is connected to that server. Without connected visibility
evidence the pairing is unqualified; without a configured channel freshness is
unknown. The command never changes daemon selection or global environment flags.

Package and selection records are newly created immutable files. Existing package
files are never overwritten or deleted. A lock timeout, unexpected selection,
identity mismatch or conflicting package-manager override stops the operation.
An interrupted retarget is diagnosed by status/readback; no power-loss guarantee
or automatic database restoration is claimed.

Focused filesystem checks use disposable packages and real Windows junctions:

```powershell
py -B maintenance/todo-visible/test_maintain.py
```

Fixtures remain under repository `scratch/todo-visible-tests/` for inspection.
They contain synthetic bytes, never an executable copied from the user's home.
