# Personal Codex preservation

This is the feature inventory and ownership entry for the personal Windows x64
Codex fork. The existing controller remains
`maintenance/todo-install/command.py`; this folder adds no second updater.

`inventory.json` owns the complete native downstream path catalog, exact upstream
baseline and origin identities, required personal behaviors, behavior gates,
component ownership and accepted baseline evidence scope. The materialization
recipe remains `maintenance/todo-continuity/recipe.json`. Build and installer
eligibility must bind the inventory and validator identities along with the
existing gate inputs. A source-only catalog pass never qualifies a package.

From the repository root:

```powershell
py -B maintenance/personal-preservation/inventory.py
py -B maintenance/personal-preservation/test_inventory.py
py -B maintenance/todo-install/command.py status
```

The inventory check compares every committed `codex-rs` path changed from the
declared original upstream baseline. Unknown personal paths, stale removed
patches, missing features or gates, abbreviated source identities and dirty
native source reject the catalog. Add or reconcile ownership and requirements
in the same reviewed change as a new personal patch. Shared files may belong to
more than one behavior. Stock upstream code is outside the personal delta;
upstream supplying a feature is a qualification result, not permission to silently
drop its behavior requirement. Rebaselining the controller requires reviewing
the resulting complete inventory.

Native fork code, hook policy, personal configuration and shared backends have
different owners. Basecamp owns `ledger/handoff_finalization.py` and its generated
Codex projection plus the adapter runtime. Native client materialization does not
copy that policy into the fork. Existing Codex-home configuration, plugins,
skills, rules, credentials and conversation storage remain in their owning home;
the updater must preserve them and bind relevant non-secret identity digests.
Native package replacement is not a harness-home restore operation.

Keep three identities distinct:

- The development checkout and source commit, which can contain an unqualified candidate.
- The accepted controller revision and its frozen gate/ownership inputs, which decide eligibility.
- The selected immutable client/backend packages and identity-bound evidence, which describe actual acceptance.

The source entry in Basecamp names the stable local checkout. Its Git directory
must be independent of historical scratch worktrees; retain the exact original
upstream tree and personal history. Existing scratch worktrees and running paths
are preserved. No source checkout becomes an accepted controller merely by being
cloned, and no accepted controller automatically becomes an installed client.

Evidence remains under the existing Codex-home
`packages/standalone/todo-visible-downloads`, `todo-visible-receipts`,
`todo-visible-pairings`, `todo-visible-requests` and `custom` directories. Retain
downloaded archives, authoritative acquisition identities, complete packages,
logs, frames, native probes and immutable receipts beyond hosted artifact expiry.
Do not replace evidence of the director-accepted quiet frontend with a fabricated
continuity certificate. Its explicit scope is recorded in `accepted_frontend`.

The full adopted finish line includes real native direct/nested persistence,
effective history/compaction/revert/fork/child ownership, live and restored UI and
assistant context, automatic Latest recorded plan outside loaded history,
foreign-reader/writer and mixed-version behavior, real capture/context negative
controls, exact complete packages and connected runtime identity, a newer-upstream
preservation demonstration, automatic qualified delivery and Basecamp/Lighthouse/
Reckoning readers. The metadata and component gates alone do not complete it.

Activation preserves immutable rollback packages and running executable paths,
takes the existing install lock, rechecks current selection and backend safety
under that lock and affects only eligible future launches. Never restart working
clients or the shared backend, restore older databases over newer work or select
an unqualified candidate. Release-stream policy belongs to the director.
