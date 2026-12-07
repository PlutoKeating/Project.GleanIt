# Peer engine — fix round 1 handoff

## Task5a ACK-extension — frozen for independent review

ACK-extension review fix1 addresses the missing installed-history lower bound. Only `ack_extension.rs` and the existing adoption fixture changed: the installed signed log must contain the entire original approved prefix, remain a prefix of the current proof, and contain the actual local DeviceId/Ed25519/X-Wing record as active. Both checks precede pin/journal/network ACK mutation. A later valid prefix still does not require reinstalling every subsequent Add.

The new dedicated real QUIC/SQLite regression truncates `[AddA, AddC, RevokeC(epoch2), AddB]` to its first three signed changes while retaining epoch2 key, identity and Committed journal. RED (`sh_2504452ff001FDr6YQLv442kGq`): old code accepted the invalid installation. GREEN (`sh_25045e841001bSDlKJUyyp4ACR`): **1/1 passed**; pin, journal and source's persisted ACK bytes remain unchanged, then restoring the original membership file permits the same later-checkpoint ACK without reinstalling identity/data. Existing fork/revocation/TTL/two-write-failure tests are retained.

Final fix1 pipeline `sh_250474172001aMT4ZuwKbsfakn` passed, with shared target and `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`:
- `cargo test --locked --offline -p gleanit-daemon --test peer_onboarding`: **17 passed**, 0 failed/ignored, exit 0.
- `cargo clippy --locked --offline -p gleanit-daemon --lib --bins --test peer_onboarding -- -D warnings`: exit 0.
- `cargo check --locked --offline -p gleanit-daemon`: exit 0.
- `rustfmt --edition 2024 --config skip_children=true --check` on the two changed Rust files: exit 0.
- `git diff --check`: exit 0.
This fix is frozen for the original reviewer's incremental review; no Task5a approval is claimed.

Exact baseline: `/tmp/opencode/peer-ack-extension-fix1-baseline`. Incremental patch: `/tmp/opencode/peer-ack-extension-fix1.patch` (5352 bytes), SHA-256 `95287ac71dab54439a32d8bc00ec238768441e7b85d8a51a353de69196cdedfa`; reverse dry-run and diff check pass. No controller or ordinary-key code changed.

Owned scope for this bounded unit: `src/pair_adopt.rs`, `src/pair_adopt/{candidate,journal,ack_extension}.rs`, and the existing `tests/peer_onboarding/adoption.rs`. No daemon/controller/fabric/ordinary-readiness edits, dependencies, subagents, commits or production access.

New controller entry:
```rust
pub async fn acknowledge_adoption_with_history(
    home: &Path,
    account: &AccountSession,
    channel: &mut PeerKeyChannel,
    root_page: &KeyPage,
    entries: &[RosterEntry], // complete v2 history starting at genesis
) -> Result<AdoptionStatus>;
```

This requires an already Committed/Acked installation. It verifies the original approved checkpoint, current persisted pin, previous saved ACK floor and actual root-page checkpoint against complete same-root/A/U history; both original public Device records must remain authorized at the reply checkpoint and latest proven tip. It checks the actual installed identity, signed membership prefix and epoch-key commitments without installing/changing any of them. The pin advances only through the existing compare-and-swap API after full proof/page validation. Original signed intent/materials/source provenance are not overwritten; an optional device-protected ACK evidence record saves the full proof and exact root page only after actual ACK delivery and successful atomic journal persistence. Original TTL is checked throughout, never renewed. Existing `acknowledge_adoption` remains evidence-limited for old callers; the controller must use the new entry when a later roster is involved.

The original `commit_adoption` installation path remains unchanged. The new ACK API does not require rewriting an installed member ring merely for a later Add: that ring must be an exact signed prefix of the full proof, retain its genuine keys, and have the latest proven current epoch key with matching commitments. No absent member record/key is manufactured. Root-page validation uses the actual page's verified prefix, while the latest full proof must also keep the original parties authorized. The pin floor can already have advanced; no height alone is trusted.

Original approval, Start/Join signatures, fingerprint, material pages, source Agent/root/public Device and approved timestamp remain byte-equivalent after decoding the protected journal. New optional `ack` evidence is separately device-signed/sealed with the journal; its recorded verification time allows later offline journal reads without extending the original TTL for a new ACK. Final state becomes Acked only after successful transport ACK and atomic journal save. A pin-advance/save-failure window remains Committed and is retried idempotently from complete proof.

### ACK-extension evidence

- RED: new test initially failed to compile for the missing `acknowledge_adoption_with_history` export. The actual scenario also confirms the evidence-limited old API refuses the later checkpoint.
- GREEN: `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode cargo test --locked --offline -p gleanit-daemon --test peer_onboarding lost_ack_extends -- --nocapture` — **1 passed**, exit 0. Two real pair nodes commit adoption and lose local ACK completion; a third real Device/node proves DirectIp possession and is added by a valid signed v2 entry. Root delivery is restored at the new head using the original ciphertext and original expiry. Another journal write failure advances the real pin but leaves Committed; retry against the already advanced pin reaches Acked without another Add.
- The same scenario rejects wrong A/U signatures, replaced approver/installed-device keys, wrong recipient/root pages, changed epoch commitment or installed same-epoch key, revocation of either original party, and a **longer correctly signed fork** that omits the persisted pin. Rejected calls leave pin and journal bytes unchanged. It waits for the original real TTL to expire, then confirms explicit `pairing_expired` with no pin/state mutation.
- It checks unchanged original/target identity and key files, membership file, fixed original spine backup, original AccountSession sealing Agent and byte-identical account config/session sealed rows; only the authorized pin row changes. Decoded protected journals confirm original signed intent/provenance is unchanged and the ACK evidence contains the exact verified root page and full chain. Source Add count is unchanged by every retry.
- `cargo test --locked --offline -p gleanit-daemon --test peer_onboarding` — **16 passed**, 0 failed/ignored, exit 0.
- `cargo clippy --locked --offline -p gleanit-daemon --lib --bins --test peer_onboarding -- -D warnings` — exit 0.
- `cargo check --locked --offline -p gleanit-daemon` — exit 0.
- `cargo fmt --all -- --check` and `git diff --check` — exit 0.
- All Cargo commands used the shared target and `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`. Full final pipeline evidence: `sh_25039a2fe001izXDdtpbRXdvcE`. No ordinary-readiness code was changed or diagnosed here.

Exact incremental baseline: `/tmp/opencode/peer-ack-extension-baseline`.
Patch: `/tmp/opencode/peer-ack-extension.patch` (30040 bytes), SHA-256 `9516fc35c4ba94be0a8807a0ce79dda12dc3ee32bfb5f3c7f3ae84179af61b3f`; reverse dry-run passes. Only the five owned Rust files/new module are included; this report is separate. Files are uncommitted and frozen. Next: original reviewer independently reviews this ACK-only delta, then controller owner consumes the new API. No Task5a completion or approval is claimed.

The sections below are historical handoffs for earlier peer-engine work.

Status: fix1 issues and authorized replicas were accepted by re-review. Fix2 implementation/targeted regressions are frozen; final wider verification is blocked by concurrent Inbox compile errors outside owned files. Prior full-suite checks below describe fix1, not fix2 completion. No commit, subagent, production access, real-home experiment or dependency change.

## Fix round 2 — bounded history ingest/local replay

The bounded history path returned/yielded after a nonempty ingested page before local replay, incorrectly depending on a later remote empty page.

- Production changes are confined to `fabric/peer_engine/{drive,sync}.rs`: replay immediately after a successful nonempty history ingest; sync entry points process durable local history before peer validation/network work, including `sync_all` without discoverable peers. A stopped engine still rejects calls. SQLite's verified history is the retry source; no volatile success flag, extra persistence format or new daemon startup seam.
- New tests in `fabric/peer_engine/production_replay_tests.rs` use a real daemon's `SharedDaemonCore`, file SQLite and real QUIC. Five I/O operations leave the tombstone page as the last allowed operation, then the provider closes. The second case makes memory DELETE fail after key deletion; after removing the trigger, a fresh engine with both endpoints closed must clear key/body/FTS and update live conscience before its network error.
- **RED**: `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode GLEANIT_DIRECT_OBJECTS=local-acceptance cargo test --locked --offline -p gleanit-daemon --lib production_replay_tests -- --nocapture` — exit 101, old regression 1 passed/new regressions 2 failed: retained key and SQL cleanup failure hidden as Syncing (`sh_24fa8e449001fbL33LKWvIUM63`).
- **GREEN**: identical command after the narrow change — exit 0, **3 passed**, 0 failed/ignored (`sh_24faa248e001LFDNdM7cDNcQdd`). The two new unit cases also support normal unit-test invocation by running their exact named child with the existing direct-object test feature/environment; no tests are ignored.
- Full verification was attempted with both peer-onboarding modes, fabric lib tests, all-target daemon clippy, default check and workspace fmt. The first test build exited 101 in `gleanit-channels/src/inbox`: missing `material::Material` and `storage::{get,visit,object,put,LIVE}` (21 errors). Later commands in that chained run did not execute. These are another owner's files; they were neither patched nor bypassed, and no old binary was substituted.
- Owned `rustfmt --check`, `git diff --check`, and reverse `git apply --check` of the fix2 patch pass. No replication, authorization, fairness or core tombstone-cleanup semantics were changed beyond local replay scheduling.

Fix2 baseline: `/tmp/opencode/peer-engine-fix2-baseline` (only the above three Rust files).
Incremental patch: `/tmp/opencode/peer-engine-fix2.patch` (16552 bytes), SHA-256 `9e7187bb6922362ad11fa0c29bb9e43b50f805099e5cc3bb96a6e12321085938`.
Next: Inbox owner restores compilability; rerun the recorded wider checks and submit this exact fix2 delta to the same reviewer. This section is not a claim that blocked checks or fix2 review passed.

## Current product contract

The user's latest decision is **authorized persisted replica recovery**. A current authorized same-Agent device can directly serve history it has persisted and verified, even when the original author is offline. The supplying TLS device is not substituted for each pack's original author. Original signatures, epoch authorization and content scope remain mandatory. No operational-cloud payload, transparent network relay, cross-Agent/group expansion or alternative origin-only switch exists here. The old origin-only filter and its test were replaced.

## Fixes and owned changes

1. **Pin/journal admission window (P1)** — `pair_adopt/{journal,candidate}.rs`, re-export in `pair_adopt.rs`.
   - A present pin does not grant admission while the authenticated journal is `AwaitingPin`.
   - New checked gate/recovery APIs below. Recovery rechecks the existing pin, persists `Committed`, then rereads the disk gate; a save failure remains pending across restart.
   - Actual daemon test writes the real pin, injects journal failure, closes/reopens the daemon using the same account database, and observes `adoption_awaiting_pin`, no data endpoint/witness, and no Registry/lease requests. Only after durable commit recovery does a new daemon perform Registry verification.
   - Daemon/Actor gating and the test-only real-core accessor are the daemon owner's implementation; this worker did not edit those files.

2. **Restart-safe plaintext/FTS erasure (P1)** — newly authorized narrow change in `sea_sync.rs`; real-core unit test in `fabric/peer_engine/production_replay_tests.rs`.
   - Key removal and `delete_memory` are independently idempotent. Missing key is never a reason to skip memory/FTS cleanup.
   - The test uses a real running daemon's `SharedDaemonCore`, file SQLite and a `BEFORE DELETE ON memories` trigger. First replay removes the key and fails the memory/FTS transaction; retry after removing the trigger clears key, memory and FTS. No substitute replay host is used for this regression.

3. **Bounded/fair peer work (P2)** — `fabric/peer_engine/{drive,progress,sync}.rs`, wiring in `peer_engine.rs`.
   - `PeerSyncLimits { request_timeout, max_requests, page_items }`; defaults: 5-second I/O timeout, 16 I/O operations per turn, 64 items/page. Values are validated; no new dependencies/runtime.
   - New I/O starts only within a turn quantum of `request_timeout`. Each started I/O has its own timeout, so network waiting per turn is bounded by twice that timeout, also capped by operation count and existing wire-size limits. A healthy page is not cut merely at a work-quantum boundary.
   - Work exhaustion retains the authenticated key channel, pending request/cursor and validated collection prefix for the next turn. Members/epochs publish only complete validated candidates. Entry keys publish atomically per checked page. History resumes from durable SQLite chain heads.
   - True timed-out key channels are dropped; timed-out history futures drop/cancel their QUIC request streams. Timeout is `WaitingDirect`, never `Synced`; later active peers are still attempted. Peer starting order rotates between rounds.
   - If a received key page needs more history, its exact request/channel is retained while history is caught up; the retry goes through mandatory live authorization/cache revalidation before installation.
   - Collections cannot stream unbounded duplicate material: members/epochs are bounded by the verified roster, repeated accepted entry names are rejected. Pair reception is bounded by the original pairing expiry and verified member/epoch collection sizes. Stop/uninstall/changed checkpoint drops saved channels; unchanged verified checkpoints preserve continuation.

4. **Authorized replicas** — `fabric.rs`, `fabric/peer_engine/{drive,sync}.rs`; `tests/peer_onboarding/replicas.rs` and updated history unit test.
   - Registry history reads persisted replicas without filtering to the serving device's author ID; it rejects another Agent's stored pack.
   - Receiving preflight uses the complete verified v2 log to resolve each original author's authorization/public key at the pack's epoch. Unknown/revoked-for-that-epoch authors and foreign Agent/epoch slots are rejected. Proven historical public keys are retained for the existing audited ingest primitive; received transport identity is never used as the pack author.
   - Actual decrypt/hash-chain/event-signature checking remains in `SpineSyncActor::ingest_packfiles_and_rehydrate`/Spine primitives, using each pack's epoch key and real author key.
   - Tests cover offline author → verified persistent replica → receiver, byte-preserved original event/signature, foreign Agent, validly encrypted unauthorized-epoch author, forged author, changed event signature, and revoked replica provider. Existing 3/4-device traversal still attempts every active peer; no proxy connection or cloud fallback is introduced.

Additional owned test changes: `tests/peer_onboarding/{mod,adoption,transport,registry}.rs`. Earlier authorized `gleanit-fabric/src/lib.rs` EndpointAddr re-export is unchanged in this fix round. No Cargo/controller/CLI edits.

## Actor stage contract

```rust
pub enum AdoptionGate {
    NoAdoption,
    Pending(AdoptionStatus),
    Committed(AdoptionStatus), // durable Committed or Acked
}
impl AdoptionGate {
    pub fn permits_normal_network(&self) -> bool;
}
pub fn adoption_gate(home: &Path) -> Result<AdoptionGate>;
pub fn recover_adoption_commit(home: &Path, account: &AccountSession)
    -> Result<AdoptionGate>;
```

Startup holds the unique fixed `home/daemon.lock`, executes `resume_adoption`, then retains the checked gate. A corrupt journal or observed disappearance during recovery fails closed. `Pending` permits account authentication/control-plane reads and recovery, but not ordinary RPC, objects, RegistryDirect or lease admission. The Actor must not infer completion from the pin. It calls recovery using its original AccountSession under the same home lock; only a successful durable gate reread releases admission. No extra session, runtime, identity format or lock scheme was added.

Original installation phases remain:
`Prepared → OriginalMembershipSaved → IdentityMoved → SpineMoved → MarkerWritten → MembershipWritten → AwaitingPin → Committed → Acked`.
Fixed original backup, original Device/double seeds, account.sqlite and its original Agent sealing AAD remain unchanged. Marker and original signed membership/current key precede target identity/empty-spine startup; epoch1 can be absent. Stop the original writer/node before advancing, then bind a new target-Agent endpoint. ACK still requires local committed state and pin; same-pair retries never Add again or extend the original permit.

The approved helper APIs remain `PreparedPairRoot::export_local(spine, material, scope)` and `restore_local(spine, material, current_scope, original_approval, sealed)`. Engine storage uses those opaque sender-protected bytes, preserves recipient ciphertext, and independently verifies original checkpoint/deadline. It does not copy helper-private encoding.

## Actual red/green evidence

- Journal gate regression: initial test failed to compile for missing gate/recovery APIs; after implementation the real AccountSession/SQLite/QUIC pin-before-journal-failure case passed. The added real-daemon restart test also passes with the daemon owner's gate wiring; no fake pin/status setup.
- Production tombstone test: before the narrow change, retry left `memories` count **1** instead of **0** after key deletion; after the change, the actual-core test passes and both memory/FTS are zero.
- Peer starvation: actual three-device test first failed after the outside 5-second guard because the first live QUIC peer hung after Members/Epochs at history. With bounded peer I/O, the first result is `WaitingDirect` and the later peer's complementary key is installed.
- Continuation: a 65+key collection with **two I/O operations/turn and one item/page** verifies incomplete members are not published, then finishes real channel pagination and late-key replay across turns. It does not repeatedly restart the prefix.
- Replica authorization: the new test first failed because a previously known but revoked-for-the-pack-epoch author could reach ingest. Checked historical-author preflight now rejects it. Offline-author copy recovery and all tamper/scope cases pass.

## Final commands and results

Rust commands used `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`, shared target and only synthetic disposable homes/HTTPS/QUIC endpoints. Final executed pipeline: `sh_24f90e8c4001kGyHCAKVRib6Er`.

| Command | Result |
|---|---|
| `cargo test --locked --offline -p gleanit-daemon --test peer_onboarding` | exit 0; **15 passed**, 0 failed/ignored |
| `GLEANIT_DIRECT_OBJECTS=local-acceptance cargo test --locked --offline -p gleanit-daemon --features gleanit-fabric/direct-objects --test peer_onboarding` | exit 0; **15 passed**, 0 failed/ignored |
| `cargo test --locked --offline -p gleanit-daemon --lib fabric::` | exit 0; **8 passed** including real-core erasure and updated persisted-replica history |
| `cargo clippy --locked --offline -p gleanit-daemon --all-targets -- -D warnings` | exit 0 |
| `cargo check --locked --offline -p gleanit-daemon` | exit 0, ordinary default/non-test build graph |
| `cargo fmt --all -- --check` | exit 0 |
| `git diff --check` | exit 0 |

The existing daemon **dev-dependency enables direct-objects**. The first test command proves its environment gate is closed; it is not a feature-free product binary test. The second explicitly exercises real pack transfer. Ordinary default compilation is verified separately by `cargo check`. Public CLI completion, production rollout and cross-Agent group semantics are not claimed.

## Incremental patch / next action

- Baseline: `/tmp/opencode/peer-engine-fix1-baseline` (owned Rust files captured before fix1 edits).
- Patch: `/tmp/opencode/peer-engine-fix1.patch` — only this worker's incremental Rust changes/new tests; excludes daemon/controller/other-owner changes and this report.
- SHA-256: `3f39fdde9689733fb8b221b8bf860cd365a6695fbe3031d68373e99d5c02a410` (75327 bytes).
- Files remain uncommitted for review; no unrelated edits were reverted. Full workspace/production/public-CLI acceptance was not run by this worker.
- Next: same reviewer performs fix1 incremental re-review; only afterward proceed with serial public-controller/CLI integration. Saved pairing checkpoint conflicts still fail closed; the Actor must refresh verified scope rather than regenerate Add or extend permits.
