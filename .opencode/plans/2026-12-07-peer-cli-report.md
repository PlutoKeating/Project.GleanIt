# Task5a peer CLI — implementation evidence

Status: implementation in progress, **not complete or releasable**. No commit, subagent, production access, real home, installation or real-browser login. Cargo commands use shared target, `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode` and `--locked`.

## Current wiring

- Normal daemon dependency enables `gleanit-fabric/direct-objects`; pack transport no longer requires the runtime `local-acceptance` flag. No changes to the root lockfile were made by this worker.
- Account Actor owns the node, Registry, reviewed peer engine and tracked local sync/discovery tasks on its existing Runtime/LocalSet. The former RegistryDirect-owned second runtime was removed.
- New public `pair start/join/approve/status/resume/cancel/revoke` entry uses master account IPC. Invitations bind complete public deployment configuration and signed Start with the actual Device signature. State retains signed exact Start/Join/Add and the independent approval fingerprint.
- Root/Members/Epoch reception uses reviewed APIs; `Prepared` causes CLI to close the original daemon, observe release of the actual fixed home lock, restart, commit the journal/pin, and ACK through the original pairing. Actual Device seeds and account AAD are retained.
- Ordinary data uses the reviewed sync engine and verified Registry membership. Key-channel targets receive only observed DirectIp addresses, never relay fallback. Local replay runs independently of a remote response.
- Revoke persists the original signed CAS body and a locally device-sealed candidate epoch key, confirms the winning chain before installation, and does not self-revoke. Obsolete public short-code/Hub-restart CLI implementations were removed; the latest increment also removes legacy start/join/approve IPC and runtime branches. The protected legacy Complete implementation, its remaining IPC, old exported DTOs, and mixed LegacyHub group/channel/recovery callers still require scoped cleanup/migration.
- Existing `tests/account_controller/fixture.mjs <service-root> <fixture-home>` contract is retained. Rust helpers now live in `tests/account_controller/common.rs`; there is no second metadata service fixture. QAD uses a fixture-owned non-answering UDP socket to avoid probing a real service at the standard port.

## Executed evidence so far

| Command/scenario | Result |
|---|---|
| Fresh `cargo build --locked -p gleanit-daemon --bins`, independent copies, public `pair start` after real fixture OAuth/enrollment | RED exit 101: old command required `--fabric-hub`; `/tmp/opencode/task5a-cli-red.log` |
| `cargo test --locked -p gleanit-daemon --test account_controller public_pair_start_uses -- --nocapture` | GREEN 1/1 in current-source test build |
| `cargo test --locked -p gleanit-daemon --test account_controller public_pair_transfers -- --nocapture` | GREEN 1/1: both actual DirectIp edges, Root/material transfer, close/restart/adopt/ACK, preserved Device seeds, and newly imported readable peer body; `/tmp/opencode/task5a-pair-sync.log` |
| Same public-pair test extended with v2 revoke | GREEN 1/1; `/tmp/opencode/task5a-pair-revoke.log`. This is a targeted observation, not a stable full-matrix pass. |
| `cargo test --locked -p gleanit-daemon --test peer_cli -- --nocapture` | RED exit 101: all four homes pair, but some ordinary key readiness calls return `keys rejected`, so the mesh correctly remains non-synced; `/tmp/opencode/task5a-four-peer.log` |
| `cargo clippy --locked -p gleanit-daemon --all-targets -- -D warnings` | exit 0 at this checkpoint; `/tmp/opencode/task5a-clippy.log` |
| Full account controller regression after default node enablement | exit 101, 23 passed/2 failed: fixture incorrectly tried to parse Authorization on bootstrap `/ping`, and the ordinary-key readiness failure recurred in the two-peer scenario. The fixture header guard was corrected without changing its entry contract; `/tmp/opencode/task5a-account-regression.log`. |
| Targeted account 401 regression after fixture correction | exit 101 at the existing `<1s` shutdown assertion. A real node now exists and its shutdown exceeds that prior budget; the assertion was retained. `/tmp/opencode/task5a-account-401.log`. |

These early green pair observations were not independent final-matrix evidence. The later vendor-backed independent default run recorded at the end of this report passes the existing four-peer main test; it does not close all remaining Task5a acceptance scenarios.

## Open work / precise boundary requests

1. The earlier 3/4-peer ordinary-key readiness blocker is now followed by one passing vendor-backed independent-default main matrix, without changing its assertions or deadlines. Preserve that result and proceed to the remaining public scenarios/legacy callers; do not substitute it for those missing acceptance items.
2. ACK retry after a later legitimate roster extension now uses the independently approved `acknowledge_adoption_with_history` entry. The controller-only integration and public CLI regression are recorded below; no pin rollback, second Add, renewed permit or private helper copy was introduced. The main session confirmed independent approval of the controller delta and its fresh default-artifact regression.
3. Default public offline-author/persistent-replica catch-up and current revocation rejection now have passing evidence below, alongside migrated public pair/erase/revoke cases. Remaining work includes unknown-Add and other invitation/authority/owner adversarial combinations, the still-mixed legacy callers, and final affected-scope checks; do not reopen approved ACK/shutdown merely to repeat evidence.
4. Shutdown's original combined `<1s` assertion conflicted with normal QUIC drain. The authorized split into HTTP cancellation and complete resource drain, plus endpoint fix1, were independently approved by the main session. That unchanged base is frozen; final Task5a acceptance will use the two approved contracts. No detached task, shortened join, QUIC-parameter change or second runtime was introduced here.

The root Cargo.lock changed under the authorized dependency owner's work. This worker used `--locked` throughout and did not overwrite or roll it back; existing WS/prost/OAuth/Inbox packages are retained. Source/Node setup remains entirely synthetic. New post-integration independent default binaries and a passing existing four-peer main test are recorded below; complete Task5a acceptance and release remain unfinished.

## Explicitly unverified

Public NAT traversal/QAD, Internet bootstrap reachability and production issuer registration are not verified. Same-host/LAN DirectIp results do not establish those properties. Group and source/Inbox runtime are outside this task.

## Focused shutdown investigation (ordinary key binding/refresh frozen)

At the initial diagnostic checkpoint only shutdown boundaries were instrumented with fixed stage labels and integer elapsed microseconds; no identity/address/token/payload is logged. Peer transport and adoption ACK were not edited. That checkpoint was **RED**; the subsequent authorized contract correction is recorded separately below.

- Fresh `cargo build --locked -p gleanit-daemon --bins`, then `objcopy --strip-debug` into independent copies (debug-symbol removal only): `/tmp/opencode/task5a-shutdown-diag-bins.UFeN4K/{glit,gleanitd}`. Hashes: `/tmp/opencode/task5a-shutdown-diag-bins.sha256`.
- Existing `concurrent_rejections_refresh_once_and_forbidden_does_not_refresh` with those copies: exit 101 at the unchanged `<1s` assertion. Total CLI wait **1,038,652us**; sync/discovery join **249us**, handler uninstall **24us**, combined bootstrap/data endpoint close **1,000,371us**, account thread join **1,001,604us**, IPC **47us**, gateway **4,069us**, periodic workers **134us**, SQLite/core **1,788us**, final paths/lock release **28us**. Log: `/tmp/opencode/task5a-shutdown-diag-red.log`.
- Control with a real default node but no pending account HTTP: exit 101 at the same unchanged limit. Total **1,032,107us**, endpoint close **1,001,005us**. Log: `/tmp/opencode/task5a-shutdown-no-http-red.log`. This excludes pending OAuth/metadata HTTP as the cause of the one-second wait.
- The measured boundary is `FabricNode::shutdown()` joining its two private `Endpoint::close()` futures. A fixed-category timing split was requested from the endpoint owner. Which internal endpoint/close substage consumes that second is not yet established; no timeout, detach, skipped join, stack/runtime workaround, ordinary-key refresh change or acceptance relaxation was applied.
- Guard regression commands used `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`. Integration runs set `GLEANIT_ACCOUNT_TEST_GLIT` and `GLEANIT_ACCOUNT_TEST_DAEMON` to the above independent diagnostic copies; library tests used current source:
  - `cargo test --locked -p gleanit-daemon --test account_controller seams:: -- --nocapture`: **8/8**, exit 0, 17.76s; fixed-home contention, IPC/gateway drain, syscall-paused SQLite/path cleanup, restart/adoption gate. `/tmp/opencode/task5a-shutdown-seams.log`.
  - `cargo test --locked -p gleanit-daemon --lib daemon:: -- --nocapture`: **8/8**, exit 0, 2.87s; includes external Core Arc ownership retention and cleanup-failure retry. `/tmp/opencode/task5a-shutdown-core.log`.
  - `cargo test --locked -p gleanit-daemon --test account_controller cancel -- --nocapture`: **6/6**, exit 0, 13.42s. `/tmp/opencode/task5a-shutdown-cancel.log`.
  - `cargo clippy --locked -p gleanit-daemon --all-targets -- -D warnings`: exit 0; `/tmp/opencode/task5a-shutdown-clippy.log`. `git diff --check`: exit 0. Scoped Rust files formatted with `rustfmt --edition 2024 --config skip_children=true`.
- These passes preserve lifecycle guards; they do **not** turn the default-node shutdown assertion or Task5a matrix green. Shared worktree modifications remain uncommitted as requested; status snapshot: `/tmp/opencode/task5a-shutdown-status.txt`.

## Authorized shutdown contract correction and fresh default evidence

The main session confirmed the endpoint owner's diagnosis and authorized two independent contracts. `iroh 1.5 Endpoint::close` documents waiting for QUIC close acknowledgement/timeout (normally up to about 3s for an unresponsive connection), with UDP release requiring all clones to be dropped. The pinned `iroh-relay 1.5.0/src/quic.rs:283-293` sets QAD initial RTT to 111ms and documents its 999ms close timeout. The observed one-second node close is normal protocol drain, **not a performance regression to eliminate**. The previous whole-daemon `<1s` assertion was a proxy for account HTTP cancellation before a real QUIC node was enabled.

The endpoint owner added abort-handle awaits outside locks. This worker did not change endpoint/transport code or ordinary key binding/refresh. This round changes only `tests/account_controller.rs`, `tests/account_controller/{shutdown.rs,fixture.mjs}` and this report:

- The fixture keeps the original `<service-root> <fixture-home>` entry contract. It records receipt of actual QAD datagrams from two distinct source ports without answering, and records the held HTTPS `ServerResponse` close event without itself sending/ending that response.
- The cancellation test waits until the HTTPS request is actually held, then asserts response closure **<1s from starting public `glit down`**, independently of node drain. At that point `down` must still be running and the fixed home lock must still be owned.
- Both default-node scenarios require actual QAD probes before shutdown. Complete drain has the authorized **4s** test upper bound (documented protocol budget plus local cleanup). At the first successfully acquired home lock, all fixed runtime paths must be gone, every observed daemon-owned UDP inode must have disappeared (Linux), both QAD source ports must be bindable, and incomplete IPC/gateway requests must be closed. Public `down` must finish successfully within the same overall bound. Existing join/lifetime tests remain intact; no protocol timing parameter was changed.

Fresh default artifacts (no features added to the build command):

```sh
export CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode
cargo build --locked -p gleanit-daemon --bins
bins=$(mktemp -d /tmp/opencode/task5a-shutdown-contract-bins.XXXXXX)
objcopy --strip-debug target/debug/glit "$bins/glit"
objcopy --strip-debug target/debug/gleanitd "$bins/gleanitd"
sha256sum "$bins/glit" "$bins/gleanitd"
export GLEANIT_ACCOUNT_TEST_GLIT="$bins/glit" GLEANIT_ACCOUNT_TEST_DAEMON="$bins/gleanitd"
```

Actual directory: `/tmp/opencode/task5a-shutdown-contract-bins.WzFECx`. Debug symbols alone were stripped when copying. Hashes:

- `glit`: `d0c44831534d2e52110ac05bc7df662c0849e2b551bc1b8362c96fb7f6f04eea`
- `gleanitd`: `8fcae3109f4e2b208fd46ff5ac0c43f2e142c925a63fc4f841666b07b6e7a120`

All commands below exited 0. Integration tests use those independent copies; library tests use current source.

| Actual command | Result / log under `/tmp/opencode/` |
|---|---|
| `cargo test --locked -p gleanit-daemon --test account_controller concurrent_rejections_refresh_once -- --nocapture` | **1/1**; HTTP response closed **40,796us**, complete drain **1,047,854us**, endpoint close **1,000,456us**. `task5a-shutdown-contract-default-http.log` |
| `cargo test --locked -p gleanit-daemon --test account_controller default_node_shutdown_without_pending -- --nocapture` | **1/1**; complete drain **1,069,940us**, endpoint close **1,000,943us**. `task5a-shutdown-contract-default-idle.log` |
| `cargo test --locked -p gleanit-daemon --test account_controller seams:: -- --nocapture` | **8/8**, 17.94s. `task5a-shutdown-contract-seams.log` |
| `cargo test --locked -p gleanit-daemon --test account_controller cancel -- --nocapture` | **6/6**, 13.24s. `task5a-shutdown-contract-cancel.log` |
| `cargo test --locked -p gleanit-daemon --lib daemon:: -- --nocapture` | **8/8**, 2.95s. `task5a-shutdown-contract-core.log` |
| `cargo clippy --locked -p gleanit-daemon --all-targets -- -D warnings` | `task5a-shutdown-contract-clippy.log` |

Scoped `rustfmt --edition 2024 --config skip_children=true --check`, `node --check crates/gleanit-daemon/tests/account_controller/fixture.mjs`, and `git diff --check` also exited 0. The first source test run passed with HTTPS cancellation **20,603us** and complete drain **1,048,928us** (`task5a-shutdown-contract-first.log`). The historical RED evidence remains above; these results validate the corrected contracts, not an optimization of node drain.

No full peer matrix was rerun during the freeze. Task5a remains incomplete; ordinary-key diagnosis, ACK interface work, and endpoint owner review are separate. No commit, installation or production operation occurred. Shared uncommitted changes and the new test helper are retained for review; status snapshot: `/tmp/opencode/task5a-shutdown-contract-status.txt`.

## One authorized ENOENT-context matrix run

The previously supplied 17-line experiment log did not identify the failing filesystem operation. Fixed stage/operation names were added to `tests/peer_cli.rs` and the existing `tests/account_controller/common.rs`; IO errors retain their kind without including arguments, identifiers or payloads. No catch/retry/ignore-missing behavior or matrix assertion was added/removed.

At this run the ACK production wiring had **not** changed. The separate ACK test and fixture's opt-in `holdLeaseDevice` gate/append counter had been added, but the original matrix supplies `{}` and never enables that gate. Those inputs were frozen for the run. The exact context-only pre-edit snapshot path is stored in `/tmp/opencode/task5a-enoent-context-baseline.path`.

Exactly one requested matrix command was run:

```sh
env -u GLEANIT_ACCOUNT_TEST_GLIT -u GLEANIT_ACCOUNT_TEST_DAEMON TMPDIR=/tmp/opencode CARGO_INCREMENTAL=0 cargo test --locked -p gleanit-daemon --test peer_cli -- --nocapture
```

Result: **exit 101**, 87.97s, `/tmp/opencode/task5a-peer-cli-enoent-context.log`. **ENOENT did not reproduce.** Pairing/adoption and the two-peer mesh completed; the third peer completed pairing/adoption, then `mesh ordinal=2` failed on two ordinary-key edges reporting `keys readiness timeout`, despite actual DirectIp paths. The fourth peer and later content/correction/erase/restart checks were not reached. This does not locate the old ENOENT, validate the selected-path hypothesis, or prove that the old ENOENT was environmental.

The original matrix failure branch still printed synthetic status identifiers during that run; it has since been replaced with ordinal/boolean/fixed-reason diagnostics only. No second matrix run was performed. The final diagnostic source passed all-targets clippy and scoped formatting checks below.

## ACK-only current-history wiring — RED to GREEN

The main session supplied independent Spec/Quality approval for the helper extension/fix1 (patch SHA-256 `95287ac71dab54439a32d8bc00ec238768441e7b85d8a51a353de69196cdedfa`). This controller delta changes only `network_account/pairing.rs::ack_pair`: refresh the existing checked Registry, reopen the original unexpired pairing permit at its current checkpoint, install its complete checked history for that restricted channel, fetch the original recipient Root ciphertext page, then pass that page and history to `acknowledge_adoption_with_history`. The helper verifies prefix/pin/device/epoch/TTL and actual installed material. `paired` is saved only after successful helper completion; timeout/error keeps the original protected material and approval. No ordinary node refresh/bind code, old helper semantics, identity/key installation or adoption directory move changed.

The new `tests/peer_ack_cli.rs` scenario uses the existing synthetic HTTPS/production Node adapter and public CLI for all three devices. Its fixture gate pauses the recipient's real lease POST after Committed adoption, then uses the existing atomic-file-write fault injection to lose local ACK completion. It asserts that the source persisted the actual ACK while the recipient stayed Committed. A third independent public Join/Approve proves DirectIp possession and writes its legitimate Add. Both original parties explicitly refresh to height 3 before the original recipient resumes ACK. No peer mesh success is assumed for this ACK-only scenario.

Assertions include: exactly two roster append POSTs throughout retries (one per newly added device), one enrollment, unchanged original Device seeds and installed identity/keys, byte-identical original backup tree, credentials/config/session sealed rows, source protected Root file, and original invitation/Start/Join/fingerprint/checkpoint/history/TTL fields. Repeated final resume stays paired/Acked. Failed retry leaves the original journal byte-identical. Sensitive comparisons report only fixed failure labels, not compared bytes.

Exact pre-edit snapshot: `/tmp/opencode/task5a-ack-wiring-baseline.LisvYW`. Production change is confined to `ack_pair`; SHA-256 comparison confirms `network_account/{node,controller}.rs` remain byte-identical to this snapshot. The ACK-only patch includes `pairing.rs`, the additive fixture gate/counter, and the new `peer_ack_cli.rs`; ENOENT contexts are a separate patch.

All commands use shared target, `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`, `--locked`, and cleared `GLEANIT_ACCOUNT_TEST_GLIT` / `GLEANIT_ACCOUNT_TEST_DAEMON` overrides:

| Actual command | Result / log under `/tmp/opencode/` |
|---|---|
| `cargo test --locked -p gleanit-daemon --test peer_ack_cli -- --nocapture` before production edit | **RED**, exit 101, 43.10s. Lost local ACK and third-peer Add reached; original resume repeatedly failed `pairing checkpoint differs from installed scope`. `task5a-ack-cli-red.log` |
| Same test after ACK wiring | **GREEN 1/1**, exit 0, 16.03s. `task5a-ack-cli-green.log` |
| Same test after final safe failure-label edits | **GREEN 1/1**, exit 0, 16.04s. `task5a-ack-cli-current.log` |
| `cargo build --locked -p gleanit-daemon --bins` | exit 0. `task5a-ack-build.log` |
| `cargo test --locked -p gleanit-daemon --test account_controller public_pair_start_uses -- --nocapture` | **1/1**, exit 0, 2.20s. `task5a-ack-start-regression.log` |
| `cargo test --locked -p gleanit-daemon --test account_controller cancel -- --nocapture` | **6/6**, exit 0, 13.25s. `task5a-ack-cancel-regression.log` |
| `cargo clippy --locked -p gleanit-daemon --all-targets -- -D warnings` | exit 0. `task5a-ack-clippy.log` |

Scoped `rustfmt --check`, `node --check` on the shared fixture, and `git diff --check` passed. An attempted independent binary copy failed at `objcopy --strip-debug` with `No space left on device` (`/tmp/opencode/task5a-ack-bins.FM9Fnn`); no new independent artifact/hash is claimed. The passing ACK tests use actual current default-feature Cargo binaries with overrides cleared. Earlier approved copies were not removed or substituted. This does not complete the final independent-default 2/3/4 peer matrix. Next: review the isolated ACK controller/test delta; continue ordinary-key diagnosis and locate the historical ENOENT when its actual stage reproduces. No commit/subagent/production/real-home activity occurred.

Incremental review artifacts generated from the saved pre-edit snapshots (both `git apply --reverse --check` validations passed):

- `/tmp/opencode/task5a-ack-wiring.patch` — SHA-256 `21f7a2e7627fdc87ff7dabca4fdbf70d32b401a691d9e0ee3410a3c5cf0356f1`; only `pairing.rs`, `fixture.mjs`, new `peer_ack_cli.rs`.
- `/tmp/opencode/task5a-enoent-context.patch` — SHA-256 `1a810e09592fbca36d39a117e5b629b41c949d678a6ca45d9d4511ef3adef654`; only `peer_cli.rs`, `common.rs`.
- This report is excluded from both patches. Shared uncommitted status: `/tmp/opencode/task5a-ack-current-status.txt`.

### ACK independent default artifact after authorized space recovery

After the main session reclaimed obsolete `/tmp` artifacts, this worker ran the normal default build and made new independent copies (debug symbols stripped only). No implementation/test source changed, and the four-peer matrix was not rerun.

```sh
export CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode
cargo build --locked -p gleanit-daemon --bins
bins=$(mktemp -d /tmp/opencode/task5a-ack-independent-bins.XXXXXX)
objcopy --strip-debug target/debug/glit "$bins/glit"
objcopy --strip-debug target/debug/gleanitd "$bins/gleanitd"
sha256sum "$bins/glit" "$bins/gleanitd"
GLEANIT_ACCOUNT_TEST_GLIT="$bins/glit" GLEANIT_ACCOUNT_TEST_DAEMON="$bins/gleanitd" cargo test --locked -p gleanit-daemon --test peer_ack_cli -- --nocapture
```

Actual copies: `/tmp/opencode/task5a-ack-independent-bins.DwbPUM`.

- `glit`: SHA-256 `452d27897157dc25136006fb8687759c73b5ef109288320497aca74c509927ae`.
- `gleanitd`: SHA-256 `6fb6814a55e6c6fc977b5dc3bf75de30786bfc4c5aa9fbc7cad4806fcabc1a01`.
- Build exit **0**; `/tmp/opencode/task5a-ack-independent-build.log`.
- Single public ACK regression: **1 passed / 0 failed / 0 ignored**, exit **0**, **15.70s**; `/tmp/opencode/task5a-ack-independent-regression.log`.
- Machine-readable paths/hashes: `/tmp/opencode/task5a-ack-independent-bins.{path,sha256}`.

This closes the independent-copy evidence gap for the ACK wiring only. The main session subsequently confirmed independent approval of the ACK wiring. Ordinary-key refresh remains unchanged; the third-peer readiness timeouts remain under diagnosis. Historical ENOENT remains **not reproduced and not located**, not fixed. Task5a's overall matrix remains incomplete.

## Capture fix and community+fix1 production candidate approved; GleanIt integration pending

The single authorized trace matrix exited **101** after **94.29s**, last business stage `mesh ordinal=2`. Its actual file `/tmp/opencode/task5a-peer-cli-path-trace.log` contains **659 lines / 129413 bytes**, ending in a partial node-1 diagnostic followed by the Rust backtrace hint/FAILED footer; node 2 was not retained. This was not tool-preview truncation. The collector's `eprintln!`-during-Drop failure mechanism was reproduced with a full nonblocking stderr pipe: original returned error became exit 101 with neither original error nor panic body visible. The historical run's exact errno remains unobserved.

The capture-only patch writes strictly allowlisted records into private per-node files and a manifest with observed/written counts, explicit missing/no-prefix/incomplete states and fixed IO error kinds. Terminal output is limited to bounded paths/count summaries; a terminal write failure is recorded in the manifest without preventing later nodes from being captured or panicking over the original test failure. No raw daemon log, identity, address or arbitrary remote reason is retained.

- Patch: `/tmp/opencode/task5a-peer-capture-fix.patch`.
- SHA-256: `45e39247199ffec19c24a7333323156b20e5052191aeae2fe5508a5136e36a2b`.
- Producer evidence: `/tmp/opencode/task5a-peer-capture-fix-evidence.md`, with writer-failure regressions **3/3**, scoped clippy/fmt/diff and reverse-patch checks passing.
- **Main-session independent acceptance:** read the patch and executed `env CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode cargo test --locked -p gleanit-daemon --test peer_cli diagnostic_ -- --nocapture`: **exit 0 / 3 passed / 1 matrix filtered / 0.02s**. The local collector fix is accepted; no further collector framework, tests or independent review is requested.
- `/tmp/opencode` is intentionally the isolated evidence location for this round. Release-test portability is deferred to removal of the final temporary diagnostics, not expanded into another workstream.

The main session reports that the read-only architect has closed **at least one real local causal chain** using the existing node-0 SERVER `conn_seq=29` trace: handshake and wait show path/ip/selected `1/1/0`, other-selected count `2` with tuple-present `false`, `BI_ACCEPTED`/wait remaining `4999ms`, then `DIRECT_CLOSED` remaining `998ms`. This does not identify all cross-node connection pairs or prove full mesh convergence. No further matrix run is needed merely to recover node-2 logs.

The architect's upstream match is issue **4695**, Draft PR **4717**, fixed revision `3a09947cf53e6a75500ab8e7970a620385cbb08d`; the PR remains **unmerged and unreviewed upstream**. Upgrading to **1.6 does not fix this issue**. The unmodified draft was initially rejected locally; the subsequent **community+fix1 pure-production candidate is now independently approved for integration**. **GleanIt integration and its matrix have not passed.** ACK/shutdown remain accepted within their scopes, historical ENOENT remains unlocated, and **overall Task5a remains incomplete and unreleased**. This documentation update ran no daemon/matrix and changed no implementation or commit.

### Isolated iroh candidate: observed scheduling evidence and open review

Evidence report: `/tmp/opencode/iroh-selected-experiment-1x1ali/REPORT.md`, from owner `ses_daf74c1a9ffe937FaU3RI49Mn5`. The experiment actually applied the fixed Draft #4717 revision's **two production-file changes** to a private iroh 1.5.0 copy; it did not implement the earlier SERVER-only proposal or import the draft's additional tests. Both sides use the same real-QUIC harness and the same read-only PathStatus probe. Formal Cargo dependencies/lockfile and shared registry sources remain unchanged. `candidate-verification.log` records exit 0 for exact candidate production-code matching and dependency version/source/checksum preservation; `protected-after.log` records exit 0 for protected hashes. These are producer evidence, not commands rerun by this documentation worker.

| Final isolated run | Observed evidence | Limit |
|---|---|---|
| `red-final.log:13-16`, exit **1** | Original SERVER path/ip/selected **1/1/0**, actual `Backup`, other selected tuple absent | Default paths subsequently migrated; final failure involved a STREAM-count assertion and the global timeout. This run must **not** be described as sustained readiness timeout for the whole run. Earlier `red.log` readiness timeouts are separate observations. |
| `green-final.log:9-29`, exit **0** | Three connections actually `Available`, selected **1**, readiness succeeded; each same PathId showed STREAM **0 → 1 → 2**, measured after sends were acknowledged | This is the isolated synthetic protocol's scheduling evidence, not GleanIt authorization/ALPN or full peer-matrix acceptance. |
| `green-final.log:30-32`, exit **0** | All three closed connections rejected readiness | Whole-connection closure does not cover the missing live-zero-path or individual-path-close cases. |

The final harness uses its own synthetic ALPN, a 2s readiness observation window and 15s global guard; no GleanIt deadline or policy changed. Its run script forces recompilation of the chosen isolated source and confirms `BUILD_SOURCE_CONFIRMED`, avoiding the previously observed shared-target un-hashed library reuse. It did not run the full community regression suite or the GleanIt matrix.

At the initial experiment handoff, coverage was still missing for **a live connection with zero paths, an individual-path closure race, and `set_status` failure**. The later fix1 evidence below narrows the setter-failure gap only. The isolated GREEN is **not a product-fix claim**.

### Initial independent ruling: local experiment APPROVE; unmodified fixed candidate adoption REJECT

Reviewer **`ses_daf6a7c02ffe1vIcYvNKdk3GWj`** returned **Spec/Quality APPROVE for the bounded experiment** and **REJECT for formal adoption of the fixed candidate**. The reviewer independently ran `verify_candidate.py` and one `run.sh green`, both exit **0**, with source/lock/protected hashes consistent. Those runs validate the local evidence boundary, not formal GleanIt integration or its matrix.

The blocking **P1** is in candidate `remote_state.rs:703-750` and `1033-1055`: failure to set `Available` only emits a warning, after which pruning/demotion and `record_selected` can still proceed. The actual noq driver discard path can return `ClosedPath`, and a `Backup` path can send; the watcher can therefore publish a selected state inconsistent with actual sending. The main session checked the calling code. **At that review the race was source-derived, not dynamically reproduced**; the subsequent fix1 experiment is recorded separately below.

The original isolated owner `ses_daf74c1a9ffe937FaU3RI49Mn5` has been assigned only the failed-state-commit path and internal deterministic discard/status-failure RED→GREEN coverage. Preserve the original candidate evidence, deliver a separate **fix1 incremental patch**, then return it to independent review. Formal GleanIt Cargo files and shared registry remain unchanged; ACK/shutdown are not reopened. **No formal matrix evidence, approved adoption, product repair or release is claimed.**

### Isolated fix1 producer handoff and subsequent independent approval

Report: `/tmp/opencode/iroh-selected-experiment-1x1ali/fix1/REPORT.md`. Production-only incremental patch: `/tmp/opencode/iroh-selected-experiment-1x1ali/fix1.patch`, SHA-256 **`7e31ce87d6ae186083681a54ef851f81b1d73c2bbc02404f421c73bcd175cce5`**. Test instrumentation is separate in `fix1-instrumentation.patch`; the original community candidate and its original red/green evidence are preserved. The production delta changes only the isolated candidate's `remote_state.rs`.

Producer evidence now uses a deterministic barrier on the **real noq driver `Discarded` event** after the chosen handle is obtained and before promotion. The still-held handle's real `set_status(Available)` returns `ClosedPath`; no error return or actor event is fabricated, and queued actor cleanup events remain unconsumed during the assertions.

- Original candidate: `fix1/red-retain.log` and `red-reselect.log` exit **101**, observing discarded A being incorrectly published selected. `red-single.log` exits **0**, preserving the nonmultipath-already-Available compatibility baseline.
- Fixed candidate: `fix1/green-final.log` exits **0**, all **three** retain-old/reselect-without-event/nonmultipath cases pass. Failed promotion does not publish A or prune/demote R; a genuinely Available old selection is retained, otherwise immediate reselection occurs without another actor event. Each real selected path sends verified STREAM data and advances **0→1** after acknowledgement.
- Producer's original three-connection QUIC harness: `fix1/quic-green.log` exits **0**, each selected path advances STREAM **0→1→2**, with readiness rejected after whole-connection closure. The independent rerun below has different final STREAM counts and must not be summarized as exactly 2 on every connection.
- Nonmultipath `MultipathNotNegotiated` is accepted only when a fresh actual status read already equals the requested state. `verify_candidate.py` now verifies the preserved **pre-fix** snapshot against upstream, not upstream identity of the modified current actor.

Boundary: the deterministic discard tests run on SERVER. **CLIENT multipath pruning has no independent fault matrix**; the early failure `continue` precedes that branch and is explicitly left for reviewer code assessment. This covers setter-already-failed handling, not atomic consistency against every later closure, and does not supply full upstream or GleanIt matrix acceptance.

Original reviewer **`ses_daf6a7c02ffe1vIcYvNKdk3GWj`** has now returned **APPROVE for both the bounded fix1 and the community+fix1 pure-production candidate**; the P1 is closed. Independent evidence: all **three** fault cases exit **0**; the three-connection QUIC run exits **0**, with **two** STREAM progressions **0→1→2** and the **third 0→1→3**; source/lock/protected-hash verification exits **0**. These observations do not establish exact final count 2 on every path, nor do they constitute GleanIt integration or matrix acceptance.

### Formal iroh integration approved; fixture migration is a separate track

Owner **`ses_daf5a59c2ffe3LvQvL0C9Yqfpi`** completed formal source integration, and the main session subsequently confirmed dual APPROVE of the vendor integration review. Its scope is root `Cargo.toml` / `Cargo.lock`, `vendor/iroh`, vendor documentation, root README, and the iroh-integration brief/report. The **iroh 1.5.0 release source plus the two reviewed production patches** is pinned through **`[patch.crates-io]`**, without experimental APIs, preserving license/provenance. Formal vendor source has changed; shared registry sources have not. Unknown-git deny remains unchanged, no version upgrade occurred, and the other **677 lock entries are unchanged**. This repairs the existing dependency implementation; it adds no product scope or blanket full-gate approval.

Integration evidence: [iroh integration report](2026-12-07-iroh-integration-report.md). Incremental patch `/tmp/opencode/iroh-integration-1ck8sgch/integration.patch`, SHA-256 **`e8f2a740d4efc0c13390344a85522845a2f75727858bdf8d5a44bdbe9e14a80e`**. Producer reports metadata/deny/default-bin build/patch replay/link/diff checks exit **0**, keys **23+23**, Ingress **12+12**, and **4 data regressions** passing. Across both configurations the limited regression result is **74 passed / 8 failed / 0 ignored**, not an all-green gate.

The eight failures are the **four path-wait tests in each configuration**, all stopping at the old `Fixture::new` assertion in `peer_keys/transport.rs:1558` that requires the second real connection to have `selected=0`. The patched dependency selects that established path, so the fixture assertion fails. **The later deadline, actual-close, authority-revocation and observation assertions were not executed and must not be counted as passing.** No test was deleted, ignored or weakened by the integration owner.

The main session explicitly **cancelled fixture migration/re-review as a prerequisite for the next default matrix**, because it was not a demonstrated blocker to that user scenario. The keys owner retains transport-test migration ownership and its deadline/real-close/real-revocation obligations; this passing matrix does not sign off those eight historical fixture failures. The read-only acceptance-planning pass was stopped without adding a new report/planning workstream.

### One vendor-backed independent default main matrix — PASS

The authorized command chain used the existing shared target, `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`, and `--locked`. Exactly one main-test run was made; no fallback to current-source Cargo binaries, no retry to select a green outcome, no deadline/assertion changes, and no ACK/shutdown reruns.

```sh
export CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode
umask 077
cargo build --locked -p gleanit-daemon --bins
bins=$(mktemp -d /tmp/opencode/task5a-vendor-default-bins.XXXXXX)
for name in glit gleanitd; do
  grep -Fq '/vendor/iroh/' "target/debug/$name.d"
  cp "target/debug/$name.d" "$bins/$name.d"
  objcopy --strip-debug "target/debug/$name" "$bins/$name"
  chmod 700 "$bins/$name"
done
sha256sum "$bins/glit" "$bins/gleanitd"
GLEANIT_ACCOUNT_TEST_GLIT="$bins/glit" GLEANIT_ACCOUNT_TEST_DAEMON="$bins/gleanitd" cargo test --locked -p gleanit-daemon --test peer_cli four_default_cli_peers_pair_in_either_direction_and_converge_actual_edges_and_bodies -- --exact --nocapture
```

- Build: **exit 0**, 22.65s; explicitly compiled `iroh v1.5.0 (.../vendor/iroh)`. Both `.d` files contain vendor sources and were copied alongside the independent artifacts.
- Private independent directory: `/tmp/opencode/task5a-vendor-default-bins.jfsznz` (mktemp under umask 077; binaries mode 0700, debug symbols stripped only).
- `glit` SHA-256: **`2d86aff679dc5502fa24e30959954323e8316b270c0821130c59b51866341c92`**.
- `gleanitd` SHA-256: **`935ddd24ecbfea8a17f0bd94b9316d53e5316dd26de523d995ca1e0c6992c5f2`**.
- Test: **exit 0 / 1 passed / 0 failed / 0 ignored / 3 diagnostic tests filtered**, **105.81s**. Both artifact hashes verified unchanged after the test.
- Actual stages completed: sequential public pair/adoption and **2/3/4-peer mesh** (each node sees 1/2/3 actual DirectIp synced peers); four independent body imports and all-node readability; node-0 correction with original text absent everywhere; node-0 erasure absent everywhere; all four daemons down/up; final **`restart_mesh`** and one-enrollment assertion.
- The restart portion asserts mesh, **not a second post-restart body-content read**. This test does not exercise an offline original author's authorized-replica recovery, disconnected-peer catch-up, slow-peer fairness, missing historical-epoch/late-key recovery, or revocation. Existing source/library coverage for some of those is not converted into new independent-default evidence by this pass.
- The existing capture guard remained enabled. This successful run did not enter failure capture, so it created no per-node failure-diagnostic directory; no synthetic replacement logs are claimed. The bounded full test transcript is preserved.

Evidence under `/tmp/opencode/`:

- `task5a-vendor-default-build.log` / `.exit` — build output and **0**.
- `task5a-vendor-default-provenance.log` — both binary dependency files verified vendor-backed.
- `task5a-vendor-default-bins.path` / `.sha256` — frozen artifact directory and hashes.
- `task5a-vendor-default-matrix.log` / `.exit` — complete stage transcript and **0**.

Next work follows the original implementation goal: address the concrete remaining public scenarios and replaced legacy callers, reusing the existing fixture/CLI entries rather than repeating this green run or reopening approved foundations. Read-only inspection already confirmed that `account_controller::public_pair_transfers_material_restarts_adopts_and_acknowledges_without_identity_copy` contains public wrong-fingerprint/body/revoke assertions, while the old `fabric_integration` login test and `fabric_membership_and_shutdown` pairing tests still call `--hub` / `--code` / PIN-token routes. Reuse/migrate those actual paths; do not delete unrelated group/channel/recovery coverage. The authorized-replica case remains a public-entry gap even though its peer-engine test exists. **Task5a as a whole and the full new release are not complete.** No implementation changes, real-home/production actions, commits or subagents were made for this run.

## Public persistent-replica acceptance and bounded old-pair removal

This increment closes the public-entry replica gap described in the preceding historical handoff. It reuses `tests/account_controller/common.rs`'s one synthetic issuer/production Node adapter/fake browser and explicitly selected independent default binaries. No database, identity, pack or key is copied into another home; no new framework/dependency/Actor was added. The already-green four-peer main matrix was **not rerun**.

### New real user flow

`peer_cli::public_offline_author_persisted_replica_catches_up_lagging_peer_and_revocation_refuses_it` uses three independently initialized/login/paired homes. The lagging peer stops before the author writes a new marker. The replica must first read that body, then stops; the author stops; only the replica restarts from its actual durable store and then the lagging peer restarts. The lagging peer must read the body with the author still unreachable through local IPC, and must have a synced actual DirectIp edge to the replica. The replica then publicly revokes the lagging peer. That peer becomes revoked, cannot start pairing, remains revoked after restart/refresh, and does not read a subsequent marker; previously authorized local history is retained. Exactly two Adds plus one Revoke and one enrollment are asserted.

The migrated runtime-authorization test separately proves a real positive Ping before revocation and a rejected/closed reconnect afterward. Its probe reuses the publicly paired receiver's actual device only after that receiver daemon has closed; it does not generate a surrogate joiner or copy identity files. The migrated erasure test retains imported-body convergence, explicit `SeaEntryErase`, post-revocation write non-propagation, and absence of erased plaintext in the stopped receiver's spine/identity files.

### Removal / replacement map

| Old path | Actual change / retained boundary |
|---|---|
| `FabricPairStart`, `FabricPairJoin`, `FabricPairApprove` requests/responses and daemon dispatch | Deleted. JSON using the three old method names must fail decoding; unconfigured new Account Pair calls still explicitly reject. No compatibility mapping to the new API. |
| `DaemonFabricRuntime::{pair_start,pair_join,pair_approve}` | Deleted, including the old Hub Root/epoch/entry-key upload path. Public `network_account::PairCommand` is the start/join/approve/resume route. |
| `load_or_create_joiner_identity`, tracked short-code session index/validation, old HPKE DTO conversion | Deleted after their production callers were removed. Public pairing retains the real spine device seeds. |
| `glit_login_pair_nodes_and_status_against_live_go_hub_through_daemon_ipc` | Replaced by `glit_login_pair_nodes_and_status_via_public_registry`: synthetic OAuth, persisted account restart, signed invitation tamper rejection, independently obtained full fingerprint/wrong-F rejection, real adoption/resume, actual nodes/status, one enrollment/Add, and no legacy Hub session. The shared `public_pair.rs` is only a CLI sequence helper over the existing fixture. |
| `a_paired_device_becomes_the_same_agent_and_an_erase_reaches_it` | Same existing test migrated from PIN/short-code/CLI Hub-restart to the public account/pair route. Body, erase, revoked-write exclusion and plaintext removal assertions retained. |
| `paired_device_is_authorized_locally_and_revocation_refuses_it_at_runtime` | Existing real handshake, epoch rotation, signed revocation, denied reconnect and revoked-node exclusion assertions retained; setup/revoke now use public account/pair CLI. |
| `revoke_of_unknown_device_is_a_typed_error_not_a_silent_ack` | Public `pair revoke` now must return typed `PERMISSION_DENIED`, no success output, no membership mutation and zero append POSTs. |
| Legacy self-capability/lease/restart assertions formerly embedded in the login/pair test | Preserved separately in `legacy_runtime_node_capabilities_and_persisted_lease_are_preserved`, using the existing internal `FabricLogin` fixture. This does not revive PIN/token CLI compatibility; local capability tags, worker capacity, holder/epoch, restart persistence and token non-disclosure remain asserted for the not-yet-replaced runtime. |
| `sea_archive::collect_device_bootstrap_secrets` | After removal of old approve: zero production callers, one test caller. Under the main session's explicit follow-up authorization, deleted this wrapper and its exclusive imports. Retargeted the existing security assertion to production `collect_entry_keys`; kept all Product-token/ciphertext/management-row exclusions and real sealed ZIP export/open checks. No ZIP/recovery export was removed. |

### Two actual controller-state failures found by retained assertions

- The migrated singleton pre-pair assertion found non-null `last_direct_sync_ms` with zero peers. `node.rs` had accepted `rows.iter().all(...)` on an empty set. Completion now requires nonempty rows; an empty round remains `waiting_direct`. No key/path/auth/deadline policy changed.
- After unconfigured public pair rejection, the existing offline regression observed `unavailable` instead of `auth_required`. `Actor::failed` now preserves `auth_required` when no session exists, after the existing cancellation/adoption gates. The original assertion remains.

### Actual command evidence

All Cargo commands used `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`, `--locked`, the shared target, and the exact filters below. Public subprocess tests explicitly used `GLEANIT_ACCOUNT_TEST_GLIT` / `GLEANIT_ACCOUNT_TEST_DAEMON`; in-process library/offline/legacy-runtime tests are identified separately. Each listed green is a targeted result, not an all-suite claim.

| Command after `cargo test --locked -p gleanit-daemon` | Result / log under `/tmp/opencode/` |
|---|---|
| `--test fabric_integration glit_login_pair_nodes_and_status_against_live_go_hub_through_daemon_ipc -- --exact --nocapture` before migration | **RED 101**, obsolete `login --token` rejected by the actual new CLI; `task5a-legacy-pair-red.log` |
| `--test peer_cli public_offline_author_persisted_replica_catches_up_lagging_peer_and_revocation_refuses_it -- --exact --nocapture` | **1/1**, 59.25s on the prior approved vendor-default copy; after removal/status work **1/1**, 55.75s on `task5a-replica-legacy-bins.PytXjP`. `task5a-public-replica-first.log`, `task5a-public-replica-final.log` |
| `--test fabric_integration glit_login_pair_nodes_and_status_via_public_registry -- --exact --nocapture` | The migrated null-timestamp assertion first failed (`task5a-public-pair-migrated.log`); after the real empty-round fix **1/1**, 15.45s. Final-source independent default copy **1/1**, 14.00s; `task5a-public-pair-migrated-green.log`, `task5a-public-pair-final-default.log` |
| `--test fabric_membership_and_shutdown a_paired_device_becomes_the_same_agent_and_an_erase_reaches_it -- --exact --nocapture` | **1/1**, 35.08s on the prior approved vendor-default copy; `task5a-public-erase-migrated.log`. Initial migration had a test command's dangling `--soul-dir` argument; corrected argument construction, not production parsing or assertions. |
| `--test fabric_membership_and_shutdown paired_device_is_authorized_locally_and_revocation_refuses_it_at_runtime -- --exact --nocapture` | **1/1**, 18.39s on PytXjP plus the current-source raw transport probe; `task5a-public-auth-revoke-green.log`. Initial fixture kept a loopback-only bind while using a discovered non-loopback address and failed `waiting_direct` (`task5a-public-auth-revoke.log`); changed the probe to the default bind, retaining positive and negative network assertions. |
| `--test fabric_membership_and_shutdown revoke_of_unknown_device_is_a_typed_error_not_a_silent_ack -- --exact --nocapture` | **1/1**, 2.10s on PytXjP; `task5a-public-unknown-revoke.log` |
| `--test fabric_integration default_offline_start_preserves_membership_without_creating_network_sessions -- --exact --nocapture` | In-process current source **1/1**, 0.21s after the no-session state fix; `task5a-offline-migrated-green.log`. Includes old-method decode rejection and the retained signed-membership/offline persistence checks. |
| `--test fabric_integration legacy_runtime_node_capabilities_and_persisted_lease_are_preserved -- --exact --nocapture` | In-process current source **1/1**, 8.99s; `task5a-retained-legacy-capabilities.log` |
| `--lib product_token_recovery_boundary_tests -- --nocapture` | **1/1**, 2.80s; `task5a-export-boundary-regression.log`. Real local ZIP sealed export/open and Product token exclusion retained. |
| `--test web_console_e2e web_rpc_enforces_method_allowlist_and_web_token_cannot_touch_admin_ipc -- --exact --nocapture` | **1/1**, 0.16s; `task5a-retired-pair-web-boundary.log` |

`cargo clippy --locked -p gleanit-daemon --all-targets -- -D warnings` initially failed solely on the orphan bootstrap wrapper; after authorized cleanup it exited **0** (`task5a-replica-legacy-clippy-final.log`). Scoped formatting and `git diff --check` passed. No ignore or reduced network deadline was added. The main session independently confirmed `cargo clippy --locked -p gleanit-daemon --lib --test ingress_runtime -- -D warnings` exit0/3.60s after cleanup; this worker did **not** rerun or edit ingress runtime.

### Independent default artifacts and exact review delta

`cargo build --locked -p gleanit-daemon --bins`, `.d` vendor-source check, `objcopy --strip-debug`, and private directory/binary permissions were used for both new copies. Both binary hashes were checked again after their test runs.

- Intermediate tested copy: `/tmp/opencode/task5a-replica-legacy-bins.PytXjP`; glit `953812c3138020f7426a90d8669ba5088e38635868444d13e7b84b02dbe0cad6`, daemon `ae886237fcb14f61a84825819f930cc6266f874aca04932f5e73d8c747515349`. This predates the final no-session state label and unused-wrapper cleanup; test rows above identify exactly where it was used.
- Final-source copy: `/tmp/opencode/task5a-replica-legacy-final-bins.onb6cP`; glit **`d94e962d2b3976fd8dd767c29666c4cde5c0bae0c788ee1110ab0742262eb09f`**, daemon **`cdcaec062d7e319245c0e0dccfeeb96753d6402aedf3e4d1356874cdecdf22ad`**. Build log `task5a-replica-legacy-final-build.log`, hashes `task5a-replica-legacy-final-bins.sha256`; public migrated pairing passes on these exact copies.
- Exact pre-edit snapshot: `/tmp/opencode/task5a-replica-legacy-baseline.xo17X4`; later-added Owned file snapshots were taken immediately before their first edit, including the explicitly authorized `sea_archive.rs` cleanup.
- Incremental code/test patch: `/tmp/opencode/task5a-replica-legacy.patch`, SHA-256 **`6749d0166d55f02639cedad309333c9232df4f5c758c2200041176abbe4054d0`**. Ten source/test files only; this report is excluded. Reverse apply check passes. `pair_adopt.rs`, Cargo.toml and Cargo.lock match the saved protected hashes. This worker did not edit lib.rs, ingress_runtime, vendor, fabric transport, peer_engine or the reviewed adoption modules; lib.rs's separately owned module registration is not folded into this patch.

### Remaining legacy boundary — not silently deleted or declared green

- `FabricPairComplete` dispatch still calls the old `pair_adopt.rs` Hub completion implementation. Removing that implementation requires its owner's scope; it was not modified. The old start/join/approve result DTOs remain re-exported from `lib.rs`, which was explicitly excluded from this worker's edit scope. They no longer have those deleted IPC methods behind them. Finish this coordinated cleanup rather than introduce a compatibility adapter.
- `fabric_membership_and_shutdown` still has mixed LegacyHub scenarios: `sample_reacquire_tick` (and its diagnostic tests), `graceful_shutdown_hands_lease_off_to_online_peer`, and `two_idle_daemons_dial_via_hub_discovery_and_converge_peer_only_after_hub_loss` (includes channel-holder/partition rules). Their old pair/PIN-token setup remains; these are **not migrated or counted green** here. Replacing the peer setup must preserve their not-yet-replaced lease/channel behavior.
- `fabric_integration::login_with_token` still supports the not-yet-migrated group tests. The emergency-code/PIN recovery test and recovery CLI remain untouched; no disaster-recovery design or blanket deletion was undertaken. Group/Ingress replacement must finish before removing their shared LegacyHub login/runtime/client support. Negative tests intentionally rejecting `--token` are not compatibility callers.

The bounded public-replica flow, four focused test migrations, and three old executable pair branch deletions are delivered; **all legacy removal and overall Task5a/release are not complete**. Hand back this real delta before the separately scoped ingress Actor/core idempotency wiring. No real home, production, deployment, commit, extra target or subagent was used.
