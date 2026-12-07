# Default ingress controller — implementation evidence

Status: **in progress**. Public configuration and same-Actor source lifecycle have limited source-build evidence; stable core admission/managed dispatch, complete takeover/restart scenarios and independent-default acceptance are not complete. The bounded plan is `2026-12-07-ingress-controller-brief.md`.

Exact pre-edit copy: `/tmp/opencode/ingress-controller-before.xWpUlN`; protected hashes include all approved ingress-runtime files and root Cargo files. The previous peer-review patch is not modified by this task; its current source is the new before baseline.

Read the approved runtime hook contract and ingress design. Confirmed the existing spine has atomic signed append plus private CAS, while kernel run creation still chooses a random RunId. A precise idempotent caller-supplied RunId API request has been sent to the main session; no kernel/spine file or private helper encoding has been copied/edited.

The new core module path is recorded in the brief before creation: `src/daemon/ingress_admission.rs`. Next: add the public configuration and same-Actor lifecycle wiring with focused combination tests, then attach true core admission and managed dispatch once the required durable run seam is supplied/authorized. Old cloud ingress will not be deleted before its replacement actually works.

## Configuration slice checkpoint

- Added `glit channel ingress configure --config-stdin`, named status and disable under the existing channel surface; explicit supported/unsupported source help. Configuration replies contain public identity, stable source ID and honest waiting/disabled state, never credentials.
- Source configuration is sealed to the actual local device/Agent/name and stored through the existing core spine private-blob writer. IDs are created once, retained for identical named identity, and distinct names cannot silently alias one source ID. An explicitly supplied existing opaque source ID supports the same source's separately authorized peer setup; no outbound credentials are read or inherited.
- `src/network_account/ingress.rs` holds configuration commands/views; `src/daemon/ingress_admission.rs` currently holds protected configuration methods only. No pretend accept/lookup or host sink was added. Runtime source tasks, lease-watch integration and actual admission remain pending.
- RED: on the previously frozen normal default pair binaries, `cargo test --locked -p gleanit-daemon --test ingress_cli public_ingress_configuration_is_stable_and_does_not_inherit_outbound_credentials -- --exact --nocapture` exited 101 at the missing `configure` public command. `/tmp/opencode/ingress-controller-config-red.log`.
- GREEN: the same test with both binary overrides cleared and current source exited 0, **1/1**, 2.49s; verifies public configure/reconfigure/restart keeps one ID, remains waiting_credentials despite an existing outbound token, rejects unsupported kinds, and preserves existing channel status. `/tmp/opencode/ingress-controller-config-source.log`. This is **source-build evidence**, not a new independent-bin or source-message/host-dispatch acceptance.
- Shared target, `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`, `--locked` used. No component suites, production endpoints, commits or subagents. Kernel API request remains open; reviewed runtime/Cargo/vendor/channels crates were not edited.

## Same-Actor source lifecycle checkpoint

- The existing Actor's single AccountSession is now held in an Arc, not reopened for source tasks. One installed IngressRouter and one runtime/Inbox per configured source use the Actor's existing Registry-verified node. Authorized standby peers retain their Inbox/router when source lease acquisition is refused, so they can still serve durable materials.
- Actual Registry grant and monotonic request instant feed `verify_lease`; renewals update each source watch without stopping on transient RegistryView clear. Actual lease refusal sends None and awaits source tasks; reconfiguration, account reconciliation failure, revoked membership and shutdown reset the router only after those joins. JoinHandle ownership stays in Actor slots while awaiting, so cancelling the waiting future cannot discard the owned source task. No abort or second runtime was added.
- WaitingMaterial uses only current authorized observed DirectIp candidates and the reviewed recovery helper, with a bounded Actor recovery turn and fresh lease/state verification before restart. This path is wired but **public takeover/floor scenarios are not yet exercised**.
- Added a minimal `Fixture::with_server` constructor to the existing account harness. The WSS combination reuses the unchanged approved `tests/ingress_runtime/fixture.mjs`, which itself reuses the account issuer/production metadata adapter; no service or connector implementation was copied.
- Real public configure → lease → DingTalk synthetic WSS → Inbox durable event/exact authenticated Receipt → two transport ACKs for one business event is observed. A real metadata 403 stops the source and the fixture observes WS closure; `down` releases the home lock and runtime file. Credentials are absent from daemon log and persisted spine bytes. **No spine business admission or host execution is claimed by this source-I/O test.**

Latest executed commands (shared target, `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`, no binary overrides):

| Command | Result / evidence |
|---|---|
| `cargo check --locked -p gleanit-daemon --all-targets` | exit 0; `/tmp/opencode/ingress-controller-lifecycle-check.log` |
| `cargo test --locked -p gleanit-daemon --test ingress_cli -- --nocapture` | **2/2**, exit 0, 5.43s; `/tmp/opencode/ingress-controller-source-checkpoint-tests.log` |
| `cargo clippy --locked -p gleanit-daemon --lib --bins --test ingress_cli -- -D warnings` | exit 0; `/tmp/opencode/ingress-controller-checkpoint-clippy.log` |
| `cargo test --locked -p gleanit-daemon --test channels_e2e channel_runtime_is_opt_in_by_default_and_persists_only_enabled_ids -- --exact --nocapture` | **1/1**, exit 0; `/tmp/opencode/ingress-controller-channel-regression.log` |
| `cargo test --locked -p gleanit-daemon --lib product_token_recovery_boundary_tests -- --nocapture` | **1/1**, exit 0, 2.70s; `/tmp/opencode/ingress-controller-zip-regression.log` |

`git diff --check` passed. All approved ingress-runtime files plus Cargo.toml/lock match the saved protected SHA-256 values. A test compile mismatch (SQLite count queried as unsupported u64) was corrected to i64 without changing its assertion. No component-wide rerun, private test business sink, or old cloud ingress deletion occurred.

## Open exact interface dependency

The daemon admission can use existing atomic signed-event/private-CAS storage. The remaining run-creation seam is in **gleanit-kernel**, outside the explicit path ownership: `spawn_commit_run` creates an internal random ID; `runs().get_run()` and signed rehydration already exist. Requested `ensure_commit_run(run_id, title, workspace_dir, now_ms) -> Result<RunRecord>` must return the original durable run/checkpoint for the same immutable binding after reopen, reject a conflicting binding, and reconcile a checkpoint/signed-RunUpserted/materialized-run interruption without creating a second run. No duplicated private kernel event encoding or second writer will be used. Await main-session scope/API decision while keeping the rest of this ingress task explicitly unfinished; old cloud call entries remain until the real business replacement is verified.
