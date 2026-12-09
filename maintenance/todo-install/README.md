# Preserving native todos through updates

This is the personal Windows x64 maintenance path for `Vyzerythe/codex`.
It preserves visible native checklist contents and status while ordinary tool
activity remains collapsed. The normal `codex` launcher is unchanged.

Implementation qualification is not yet complete. The downstream continuity
candidate includes native persistence and cold-reopen checks, but complete
package/pair qualification and automatic shared update delivery remain unfinished.
The `continuity-candidate` label alone never qualifies a package. Selection also
requires the complete identity-bound native, cold, rendering, compatibility and
capture/context-control evidence; partial evidence is rejected before selection.

Requirements: Windows x64, current Python (`py`, 3.14 or newer), and native Git
with existing noninteractive GitHub credentials. No sign-in window is opened.
The command can run directly from this checkout:

```powershell
py -B maintenance/todo-install/command.py status
py -B maintenance/todo-install/command.py prepare --version 0.175.0-alpha.27
py -B maintenance/todo-install/command.py discover --channel stable
py -B maintenance/todo-install/command.py prepare-latest --channel stable
```

To prepare a private controller review snapshot from committed source:

```powershell
py -B maintenance/todo-install/command.py freeze-controller --build-control <exact-reviewed-build-commit> --output <new-directory>
```

This records the installer source revision separately from the accepted build
producer identity. Native source and qualification inputs must still match that
producer. It copies tracked maintenance source and required gate/ownership inputs
into a new directory, verifies their bytes and publishes a digest-bound manifest
last. It neither installs the controller nor qualifies a package. No account home
or credentials are copied. Failed partial snapshots remain inspectable.

`prepare` dispatches the accepted Windows qualification workflow for exactly that
upstream version. It creates no Git refs and never selects the candidate. The
remote control branch must match the locally accepted controller revision. A
persisted request ID distinguishes two versions built from that same revision;
repeated calls reconcile it rather than launch duplicate builds, including when
the dispatch acknowledgement was lost. A failed or ambiguous request can be
retried explicitly with `prepare --version <version> --retry`; ordinary polling
does not retry failures. The existing noninteractive GitHub credential needs
Actions write permission to dispatch. Requests and status reconcile actual
workflow outcomes rather than claiming a dispatch is a completed build.
There is no implicit channel selection,
schedule, background agent or automatic installation policy.
The director's production policy is stable releases newer than the accepted
baseline. The working maintained baseline currently derives from an alpha;
stable tracking does not authorize downgrading it. An explicitly requested
isolated newer-upstream rehearsal is separate from production activation.

`discover` reports the newest observed published version in the explicit stream,
using semantic version order across the available release pages. Drafts are not
candidates. Alpha and stable remain separate streams. `prepare-latest` feeds that
exact observed version into the same correlated build request; it still does not
select a package. An unavailable/incomplete release listing is an error, not a
claim that the installation is current.

After the intended fork workflow finishes successfully:

```powershell
py -B maintenance/todo-install/command.py install --version <exact-version> --run <successful-run-id>
py -B maintenance/todo-install/command.py qualify-pair
py -B maintenance/todo-install/command.py status
```

GitHub builds the release package and runs native component, rendering and cold
persistence checks. Its Windows machines run as administrators; the positive
authenticated socket checks require a normal user. Those runtime checks run
locally in private homes with a loopback provider, without using a model account
or selecting the package. They reuse the exact compiled package and probe.
The automatic standalone component build is disabled because the package build
already includes that same component gate; manual component dispatch remains.

For qualification and review without installation:

```powershell
py -B maintenance/todo-install/command.py qualify-candidate --version <exact-version> --run <successful-build-run-id> --output <new-directory>
```

Run under a normal, non-elevated user token. The original authenticated build
evidence stays unchanged; a new bundle binds it to all local runtime reports and
frames. A build-only candidate is never eligible for selection. `install` performs
this qualification before selection when needed. Existing terminals and the
default daemon are not stopped or updated by these private checks.

Installation authenticates the repository, workflow, branch, source commit and
successful run, checks GitHub's artifact digest, then checks the exact candidate's
scenario inventory, positive and negative controls, package, helpers, probe and
logs against the independently accepted local controller and gate revision. A
new controller must be reviewed and deployed deliberately before its candidates
are eligible. The requested upstream tag must resolve to the recorded commit.
The stock ownership function and its actual selection call must pass their
refusal/positive control. Changed ownership mechanisms block pending review.
Missing/expired evidence, a failed build, ignored tests, a corrupt file, a stale
selection or a conflicting package-manager override stops selection.

Complete packages are copied into new immutable `packages/standalone/custom/`
directories. Selection uses the stock `install.lock`, a single junction retarget
and readback. It preserves old packages, running executable paths and the ordinary
launcher. Native startup, bundled search and stock-update refusal are checked
before selection with a separate synthetic home. New selection affects future
launches; no terminal is restarted. Interrupted operations are inspected with
`status`; no unconditional power-loss durability is claimed.

Continuity acceptance binds the entire personal feature inventory, native patch
and recipe, required component groups, all four packaged cold cases, real stock
capture/context controls, stock/custom served terminal restoration, and actual
stock frontend delivery through the custom backend. Client and executing helper
hashes must agree with the package. This produces a package-qualified receipt;
it does not certify an existing daemon or any already-open terminal connection.

Continuity builds materialize the complete declared native delta and rebuild the
CLI, execution server and Code Mode host together, retaining verified matching
official resources. The authenticated historical baseline remains required for
future-version gates. Upstream equivalence must satisfy the complete accepted
behavior contract before a personal patch can be retired.

## Local build producer

GitHub's hosted Windows build stops at its four-hour job limit before packaging,
and its administrator runners cannot run the normal-user checks. The local
producer runs the same `build.py` gates and the same runtime qualification on
this machine, under a normal non-elevated user token, and selects nothing:

```powershell
py -B maintenance/todo-install/local_build.py start --root D:\codex-builds\r\<8-hex> --cache D:\codex-builds\c --jobs <n> [--version <exact-version>] [--cargo-home D:\c]
py -B maintenance/todo-install/local_build.py qualify --root D:\codex-builds\r\<8-hex> --request-sha256 <printed-digest>
```

`start` requires committed, clean source. It freezes the controller, writes an
immutable `request.json` binding the control commit, upstream version and
commit, gate and ownership inputs, controller snapshot, compiler, MSVC setup,
output and cache paths and compile job count, and passes that request's digest
to `build.py`, which refuses any other request, output, cache, version or
upstream commit. Output and cache must be new/inside `D:\codex-builds`, not
behind a link, not inside each other, and not overlapping this checkout or the
Codex home. The candidate source lands at `<root>\build\source\`; that prefix,
separator included, must stay at or under 66 characters so the longest tracked
upstream path fits Windows' path limit. Cargo's download cache is the one
exception to the build base: cargo checks git dependencies out with libgit2,
which enforces the legacy 259-character path limit, and rusty_v8's deepest
checked-out file needs cargo home + 49 + 199 characters, so the cargo home may
use at most 11 characters. It defaults to `D:\c` (the hosted workflow's own cargo home, chosen by
the director) and must not overlap the build output, cache, this checkout or
the Codex home. The build runs at below-normal priority
and is stopped, with its log retained, if free space under the cache falls
below 10 GiB. `producer-record.json` records elapsed time, storage and job count;
`build-provenance.json` records each phase's time.

The local evidence carries `producer: {kind: local, build_id, request_sha256}`
and no run ID; the consumer refuses any other producer shape and binds the
acquisition to the pinned request and original build manifest. For every
candidate the consumer requires the exact runtime peer matrix (`custom` and
`stock`, plus `current-stock` when the candidate is newer than the target) and
derives each stock peer's executable hash from its retained official archive,
whose digest the build anchored.

Recovery: a failed build keeps `<root>` for inspection; start a new root. A
failed runtime qualification keeps its attempt; `qualify` retries in the next
`qualified-<n>` directory and never rewrites the build evidence. Accept a
result by running the frozen snapshot's consumer (`<root>\controller`), which
stays valid after later commits. `build.py` adds a detached worktree at the
candidate source; remove a discarded one with `git worktree remove`.

`qualify-pair` is an explicit live diagnostic, separate from candidate isolation.
It uses the compiled candidate's native client SDK to attach to the existing
default local server, verifies its local peer and reported identity/home, requests
one ephemeral read-only turn and asks only for a plan update. Acknowledged
ephemerality is required before starting a model turn. It requires the plan event
and turn completion, renders that actual notification through ChatWidget and the
production viewport, and records the frame and identity-bound receipt. Unknown
identity, incompatible protocol, absent plan, timeout or changed inputs fails
closed. Failure may leave diagnostic evidence; it never updates, pins or restarts
the daemon. It rejects approval requests and only interrupts its own diagnostic
turn on failure. No claim is made about the backend used by an already-open
terminal. Server selection can change independently after a check.

For continuity packages this uses the authenticated canonical-capture probe,
requires the selected backend's complete package to match, and binds its actual
socket peer image/hash and lifetime. Canonical capture, compatible legacy fanout
and single rendering must agree. A visibility-only receipt retains its narrower
scope. Changing a package selection never certifies that an old running daemon
has started executing the replacement.

Status reports the selected client, full package integrity, launcher resolution,
environment conflicts, last requested candidate, selected daemon and updater
eligibility. Pairing qualification is invalidated by changes to the client,
daemon, configuration, overrides or retained evidence. Without a deliberately
configured channel, upstream freshness remains unknown.

Manual package rollback is explicit and requires an intact prior acceptance
receipt:

```powershell
py -B maintenance/todo-install/command.py select-retained --package <retained-custom-directory> --expected-current <inspected-selected-directory>
py -B maintenance/todo-install/command.py select-retained --package <retained-custom-directory> --expect-missing
```

This only reselects a retained package. It never restores a database or certifies
arbitrary upstream downgrades. Check known release migration restrictions before
choosing a different upstream version. The baseline `protect` command remains
available for the already director-accepted installation; it is not a bypass for
accepting a newly downloaded candidate.

The explicit `--expect-missing` repair accepts only an absent/dangling selection
or an empty ordinary directory left by an older interrupted selection,
an ordinary protected package and its intact prior acceptance record under the
same lock. It preserves an old empty placeholder at a sibling path, and publishes
new junctions only after staging and readback. It preserves existing package paths.
Acceptance records are fully written and synced before publication, before
switching, and older interrupted baseline protection can reconcile its missing
record against the independently preserved original package. Known release
restrictions are recorded in `activation-policy.json`; a restricted candidate is
blocked from ordinary activation and surfaced in status.

Downloads, qualification logs, rendered frames, immutable receipts and packages
are retained locally beyond GitHub's artifact expiry. No credentials are written
into those records. Hosted artifacts alone are not a permanent package registry.
If a new version breaks a test adapter, ownership guard, dependency/build boundary
or behavior assertion, retain the accepted package and repair the candidate.
When upstream supplies the behavior, retain qualification and prefer removing the
presentation patch; do not change expected behavior merely to obtain a green run.

Focused Windows checks:

```powershell
py -B maintenance/todo-visible/test_maintain.py
py -B maintenance/todo-install/test_install.py
py -B maintenance/todo-install/test_local_build.py
```

These use synthetic packages and disposable real junctions. They cannot replace
the off-desktop native rendering/build qualification or the explicit connected
check.
