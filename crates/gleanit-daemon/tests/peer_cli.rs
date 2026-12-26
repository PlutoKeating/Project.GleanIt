//! Public CLI and actual body/DirectIp acceptance; never clones an identity home.
#[path = "account_controller/common.rs"]
mod common;
use common::*;
use gleanit_daemon::{IpcClient, IpcRequest, IpcResponse};
use std::{
    fs,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

// This guard runs before its Home fields are dropped, including on `?` and
// assertion unwinding. Diagnostics cannot replace the original test failure.
#[derive(Default)]
struct FailureLogs {
    homes: Vec<Home>,
    complete: bool,
}
impl Drop for FailureLogs {
    fn drop(&mut self) {
        if self.complete {
            return;
        }
        let homes: Vec<_> = self.homes.iter().map(|home| home.0.as_path()).collect();
        if let Err(error) = capture_diagnostics(&homes, &mut io::stderr().lock()) {
            // Artifact/manifest failure must not panic during Drop or replace
            // the test's original error. If both terminal sinks are unavailable,
            // no completion is claimed; the original test failure still escapes.
            let _ = writeln!(
                io::stdout().lock(),
                "[peer-cli-artifacts] stage=CAPTURE_IO_ERROR kind={:?}",
                error.kind()
            );
        }
    }
}

#[derive(Default, Debug)]
struct CaptureCount {
    observed: usize,
    written: usize,
    read_error: Option<io::ErrorKind>,
    write_error: Option<io::ErrorKind>,
}
impl CaptureCount {
    fn status(&self) -> &'static str {
        if self.read_error.is_some() || self.write_error.is_some() {
            "INCOMPLETE"
        } else if self.observed == 0 {
            "NO_ALLOWLISTED_DIAGNOSTICS"
        } else {
            "COMPLETE"
        }
    }
}

fn write_diagnostic_records(
    input: impl BufRead,
    output: &mut impl Write,
    ordinal: usize,
) -> CaptureCount {
    let mut count = CaptureCount::default();
    for line in input.lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                count.read_error = Some(error.kind());
                break;
            }
        };
        if let Some(fields) = readiness_diagnostic(&line) {
            count.observed += 1;
            if let Err(error) = writeln!(output, "node_ordinal={ordinal} {fields}") {
                count.write_error = Some(error.kind());
                break;
            }
            count.written += 1;
        }
    }
    if let Err(error) = output.flush() {
        count.write_error.get_or_insert(error.kind());
    }
    count
}

fn private_diagnostic_dir() -> io::Result<PathBuf> {
    let path = PathBuf::from("/tmp/opencode")
        .join(format!("peer-cli-diagnostics-{}", uuid::Uuid::new_v4()));
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&path)?;
    Ok(path)
}

fn private_diagnostic_file(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn capture_node(home: &Path, file: &Path, ordinal: usize) -> CaptureCount {
    let mut output = match private_diagnostic_file(file) {
        Ok(file) => file,
        Err(error) => {
            return CaptureCount {
                write_error: Some(error.kind()),
                ..Default::default()
            };
        }
    };
    let input = match fs::File::open(home.join("run/daemon.log")) {
        Ok(file) => io::BufReader::new(file),
        Err(error) => {
            return CaptureCount {
                read_error: Some(error.kind()),
                ..Default::default()
            };
        }
    };
    let mut count = write_diagnostic_records(input, &mut output, ordinal);
    if let Err(error) = output.sync_all() {
        count.write_error.get_or_insert(error.kind());
    }
    count
}

fn capture_diagnostics(homes: &[&Path], terminal: &mut impl Write) -> io::Result<PathBuf> {
    let directory = private_diagnostic_dir()?;
    let manifest_path = directory.join("manifest.txt");
    let mut manifest = private_diagnostic_file(&manifest_path)?;
    let mut total_written = 0;
    let mut incomplete = 0;
    for (ordinal, home) in homes.iter().enumerate() {
        let file = directory.join(format!("node-{ordinal}.log"));
        let count = capture_node(home, &file, ordinal);
        total_written += count.written;
        incomplete += usize::from(count.status() == "INCOMPLETE");
        let summary = format!(
            "node_ordinal={ordinal} file={} status={} observed_count={} written_count={} read_error={:?} write_error={:?}",
            file.display(),
            count.status(),
            count.observed,
            count.written,
            count.read_error,
            count.write_error
        );
        writeln!(manifest, "{summary}")?;
        if let Err(error) = writeln!(terminal, "[peer-cli-artifacts] {summary}") {
            writeln!(
                manifest,
                "node_ordinal={ordinal} stage=SUMMARY_WRITE_ERROR kind={:?}",
                error.kind()
            )?;
        }
    }
    writeln!(
        manifest,
        "node_count={} written_count={total_written} incomplete_nodes={incomplete}",
        homes.len()
    )?;
    if let Err(error) = writeln!(
        terminal,
        "[peer-cli-artifacts] manifest={} node_count={} written_count={total_written} incomplete_nodes={incomplete}",
        manifest_path.display(),
        homes.len()
    ) {
        writeln!(
            manifest,
            "stage=SUMMARY_WRITE_ERROR kind={:?}",
            error.kind()
        )?;
    }
    manifest.sync_all()?;
    Ok(directory)
}

fn readiness_diagnostic(line: &str) -> Option<String> {
    let (prefix, body) = line.split_once(' ')?;
    if !matches!(
        prefix,
        "gleanit_keys_readiness" | "gleanit_keys_path_compare"
    ) {
        return None;
    }
    let mut fields = Vec::new();
    for token in body.split_whitespace() {
        let Some((name, value)) = token.split_once('=') else {
            continue;
        };
        let safe = match name {
            "site" => matches!(value, "OPEN" | "SERVE" | "HANDSHAKE"),
            "stage" => matches!(
                value,
                "PATH_WAIT_BEGIN"
                    | "PATH_WAIT_TIMEOUT"
                    | "READINESS_TIMEOUT"
                    | "AUTH_DENIED"
                    | "DIRECT_NO_SELECTED"
                    | "DIRECT_CLOSED"
                    | "DIRECT_NOT_IP"
                    | "DIRECT_STATE_CHANGED"
                    | "READ_TIMEOUT"
                    | "READ_ERROR"
                    | "READY_WRITE_ERROR"
                    | "OPEN_BI_TIMEOUT"
                    | "OPEN_REPLY_TIMEOUT"
                    | "OPEN_AFTER_REPLY_DEADLINE"
                    | "BI_ACCEPTED"
                    | "PATH_READY"
                    | "HANDSHAKE_SNAPSHOT"
                    | "READINESS_SNAPSHOT"
                    | "PATH_READY_OBSERVATION_CHANGED"
            ),
            "side" => matches!(value, "CLIENT" | "SERVER"),
            "conn_seq"
            | "path_count"
            | "ip_count"
            | "selected_count"
            | "other_selected_count"
            | "remaining_ms" => {
                !value.is_empty()
                    && value.bytes().all(|b| b.is_ascii_digit())
                    && value.parse::<u64>().is_ok()
            }
            "other_selected_tuple_present" => matches!(value, "true" | "false"),
            _ => false,
        };
        if safe {
            fields.push(format!("{name}={value}"));
        }
    }
    (!fields.is_empty()).then(|| format!("prefix={prefix} {}", fields.join(" ")))
}

#[test]
fn diagnostic_filter_keeps_only_fixed_fields_and_values() {
    assert_eq!(readiness_diagnostic("gleanit_keys_readiness site=OPEN stage=OPEN_REPLY_TIMEOUT side=CLIENT conn_seq=9 path_count=2 ip_count=2 selected_count=1 other_selected_count=1 other_selected_tuple_present=true remaining_ms=0 addr=127.0.0.1:1234 reason=REMOTE_CANARY public_key=IDENTITY_CANARY trace=7 conn=8"),
        Some("prefix=gleanit_keys_readiness site=OPEN stage=OPEN_REPLY_TIMEOUT side=CLIENT conn_seq=9 path_count=2 ip_count=2 selected_count=1 other_selected_count=1 other_selected_tuple_present=true remaining_ms=0".into()));
    assert_eq!(readiness_diagnostic("gleanit_keys_path_compare side=SERVER site=HANDSHAKE conn_seq=3 path_count=1 ip_count=1 selected_count=1 other_selected_count=0 other_selected_tuple_present=false remaining_ms=4000 local_addr=ADDRESS_CANARY"),
        Some("prefix=gleanit_keys_path_compare side=SERVER site=HANDSHAKE conn_seq=3 path_count=1 ip_count=1 selected_count=1 other_selected_count=0 other_selected_tuple_present=false remaining_ms=4000".into()));
    assert_eq!(
        readiness_diagnostic("unrelated site=OPEN stage=PATH_READY"),
        None
    );
    assert_eq!(
        readiness_diagnostic("prefix gleanit_keys_readiness site=OPEN stage=PATH_READY"),
        None
    );
    assert_eq!(
        readiness_diagnostic("gleanit_keys_readiness stage=REMOTE_CANARY"),
        None
    );
    assert_eq!(
        readiness_diagnostic(
            "gleanit_keys_readiness site=SERVE stage=BI_ACCEPTED conn_seq=IDENTITY_CANARY remaining_ms=127.0.0.1:1234 selected_count=-1 path_count=18446744073709551616 other_selected_tuple_present=REMOTE_CANARY side=SECRET_CANARY"
        ),
        Some("prefix=gleanit_keys_readiness site=SERVE stage=BI_ACCEPTED".into())
    );
    for stage in [
        "OPEN_BI_TIMEOUT",
        "OPEN_REPLY_TIMEOUT",
        "OPEN_AFTER_REPLY_DEADLINE",
        "BI_ACCEPTED",
        "PATH_READY",
        "HANDSHAKE_SNAPSHOT",
        "READINESS_SNAPSHOT",
        "PATH_READY_OBSERVATION_CHANGED",
    ] {
        assert_eq!(
            readiness_diagnostic(&format!("gleanit_keys_readiness stage={stage}")),
            Some(format!("prefix=gleanit_keys_readiness stage={stage}"))
        );
    }
}

struct FailingDiagnosticWriter {
    remaining: usize,
    kind: io::ErrorKind,
}
impl Write for FailingDiagnosticWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            return Err(io::Error::from(self.kind));
        }
        let n = bytes.len().min(self.remaining);
        self.remaining -= n;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn diagnostic_record_write_failure_is_incomplete_not_a_panic() {
    for kind in [
        io::ErrorKind::WouldBlock,
        io::ErrorKind::BrokenPipe,
        io::ErrorKind::StorageFull,
    ] {
        let count = write_diagnostic_records(
            io::Cursor::new(
                b"gleanit_keys_readiness site=OPEN stage=OPEN_REPLY_TIMEOUT conn_seq=7\n",
            ),
            &mut FailingDiagnosticWriter {
                remaining: 12,
                kind,
            },
            0,
        );
        assert_eq!(count.status(), "INCOMPLETE");
        assert_eq!(count.observed, 1);
        assert_eq!(count.written, 0);
        assert_eq!(count.write_error, Some(kind));
    }
}

#[test]
fn diagnostic_artifacts_survive_terminal_failure_without_losing_other_nodes() -> TestResult {
    // Plain synthetic paths, not Home: this test never starts a daemon/CLI.
    let home = private_diagnostic_dir()?;
    let empty = private_diagnostic_dir()?;
    let missing = private_diagnostic_dir()?;
    fs::create_dir(home.join("run"))?;
    fs::create_dir(empty.join("run"))?;
    let line = "gleanit_keys_readiness site=OPEN stage=OPEN_REPLY_TIMEOUT conn_seq=7 remaining_ms=0 addr=ADDRESS_CANARY reason=SECRET_CANARY\n";
    fs::write(home.join("run/daemon.log"), line.repeat(2048))?;
    fs::write(empty.join("run/daemon.log"), b"UNRELATED_CANARY\n")?;
    let directory = std::panic::catch_unwind(|| {
        capture_diagnostics(
            &[&home, &empty, &missing],
            &mut FailingDiagnosticWriter {
                remaining: 8,
                kind: io::ErrorKind::WouldBlock,
            },
        )
    })
    .map_err(|_| "diagnostic writer panic would replace original failure")??;
    let manifest = fs::read_to_string(directory.join("manifest.txt"))?;
    assert!(manifest.contains("node_count=3 written_count=2048 incomplete_nodes=1"));
    assert!(manifest.contains("stage=SUMMARY_WRITE_ERROR kind=WouldBlock"));
    assert!(
        manifest.contains("status=NO_ALLOWLISTED_DIAGNOSTICS observed_count=0 written_count=0")
    );
    assert!(
        manifest.contains(
            "status=INCOMPLETE observed_count=0 written_count=0 read_error=Some(NotFound)"
        )
    );
    let saved = fs::read_to_string(directory.join("node-0.log"))?;
    assert_eq!(saved.lines().count(), 2048);
    assert!(
        saved.len() > 129_413,
        "fixture must exceed the previous interrupted output size"
    );
    assert!(!saved.contains("CANARY"));
    assert!(!manifest.contains("CANARY"));
    assert!(fs::read(directory.join("node-1.log"))?.is_empty());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&directory)?.permissions().mode() & 0o777,
            0o700
        );
        for name in ["manifest.txt", "node-0.log", "node-1.log", "node-2.log"] {
            assert_eq!(
                fs::metadata(directory.join(name))?.permissions().mode() & 0o777,
                0o600
            );
        }
    }
    // A second read with a working terminal still prints only four summaries,
    // regardless of the number of records stored in the per-node files.
    let mut terminal = Vec::new();
    let second = capture_diagnostics(&[&home, &empty, &missing], &mut terminal)?;
    let terminal = String::from_utf8(terminal)?;
    assert_eq!(terminal.lines().count(), 4);
    assert!(terminal.len() < 2048);
    assert!(!terminal.contains("conn_seq"));
    assert!(!terminal.contains("CANARY"));
    for path in [home, empty, missing, directory, second] {
        fs::remove_dir_all(path)?;
    }
    Ok(())
}

fn pair(source: &Home, receiver: &Home) -> TestResult {
    eprintln!("[peer-cli] stage=pair_read_original_keys");
    let before: serde_json::Value = serde_json::from_slice(&io_context(
        "pair_read_original_keys",
        fs::read(receiver.0.join("identity/keys.json")),
    )?)?;
    eprintln!("[peer-cli] stage=pair_start");
    let start = successful(source.cli(&["pair", "start", "--json"])?)?;
    let path = receiver.0.join("invitation.json");
    io_context(
        "pair_write_invitation",
        fs::write(&path, serde_json::to_vec(&start["invitation"])?),
    )?;
    eprintln!("[peer-cli] stage=pair_join");
    let joined = successful(io_context(
        "pair_join_spawn_output",
        receiver
            .command(&["pair", "join", "--json"])
            .arg("--invitation")
            .arg(path)
            .output(),
    )?)?;
    let fingerprint = joined["fingerprint"]
        .as_str()
        .ok_or("missing independent receiver fingerprint")?;
    eprintln!("[peer-cli] stage=pair_approve");
    until(Duration::from_secs(40), || {
        let output = source.cli(&["pair", "approve", "--fingerprint", fingerprint, "--json"])?;
        if !output.status.success() {
            return Ok(false);
        }
        Ok(serde_json::from_slice::<serde_json::Value>(&output.stdout)?["state"] == "approved")
    })?;
    eprintln!("[peer-cli] stage=pair_resume");
    until(Duration::from_secs(40), || {
        let output = receiver.cli(&["pair", "resume", "--json"])?;
        if !output.status.success() {
            return Ok(false);
        }
        Ok(serde_json::from_slice::<serde_json::Value>(&output.stdout)?["state"] == "paired")
    })?;
    eprintln!("[peer-cli] stage=pair_read_adopted_keys");
    let after: serde_json::Value = serde_json::from_slice(&io_context(
        "pair_read_adopted_keys",
        fs::read(receiver.0.join("identity/keys.json")),
    )?)?;
    assert_eq!(before["ed25519_seed_hex"], after["ed25519_seed_hex"]);
    assert_eq!(before["xwing_seed_hex"], after["xwing_seed_hex"]);
    Ok(())
}
fn until(limit: Duration, mut condition: impl FnMut() -> TestResult<bool>) -> TestResult {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if condition()? {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("public peer condition did not converge".into())
}
fn mesh(homes: &[Home]) -> TestResult {
    until(Duration::from_secs(60), || {
        for home in homes {
            let state = successful(home.cli(&["login", "--status", "--json"])?)?;
            let Some(peers) = state["network"]["peers"].as_array() else {
                return Ok(false);
            };
            if state["network"]["state"] != "synced"
                || peers.len() != homes.len() - 1
                || peers
                    .iter()
                    .any(|p| p["path"]["kind"] != "direct_ip" || p["sync"] != "synced")
            {
                return Ok(false);
            }
        }
        Ok(true)
    })
}
fn texts(home: &Home) -> TestResult<Vec<String>> {
    let client = IpcClient::connect_from_home(&home.0)?.ok_or("daemon missing")?;
    match client.call(&IpcRequest::SeaMemories {
        query: None,
        state: None,
        cursor: None,
        limit: Some(100),
    })? {
        IpcResponse::SeaMemories(page) => Ok(page
            .items
            .into_iter()
            .filter(|m| m.valid_until_ms.is_none())
            .map(|m| m.text)
            .collect()),
        other => Err(format!("unexpected memory response: {other:?}").into()),
    }
}
fn watch(home: &Home, text: &str) -> TestResult {
    let notes = home.0.join("notes");
    io_context("watch_create_notes", fs::create_dir_all(&notes))?;
    io_context("watch_write_note", fs::write(notes.join("note.md"), text))?;
    io_context(
        "watch_write_note",
        fs::write(notes.join("other.md"), "这一篇一直都在，不参与核对。"),
    )?;
    let output = io_context(
        "bring_watch_spawn_output",
        home.command(&["bring"]).arg("--watch").arg(notes).output(),
    )?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn public_offline_author_persisted_replica_catches_up_lagging_peer_and_revocation_refuses_it()
-> TestResult {
    let fixture = Fixture::new()?;
    let mut failure_logs = FailureLogs::default();
    let homes = &mut failure_logs.homes;
    for index in 0..3 {
        homes.push(Home::new()?);
        let home = &homes[index];
        assert!(home.cli(&["up"])?.status.success());
        assert_eq!(
            successful(fixture.login(home)?)?["state"],
            if index == 0 {
                "registry_active"
            } else {
                "pairing_required"
            }
        );
        if index > 0 {
            pair(&homes[0], home)?;
        }
    }
    mesh(homes)?;
    let author = &homes[0];
    let replica = &homes[1];
    let lagging = &homes[2];
    let replica_id = successful(replica.cli(&["status", "--json"])?)?["device_id"].clone();
    let lagging_id = successful(lagging.cli(&["status", "--json"])?)?["device_id"].clone();
    eprintln!("[peer-cli] stage=replica_lagging_offline");
    assert!(lagging.cli(&["down"])?.status.success());
    let body = format!("offline-author-body-{}", uuid::Uuid::new_v4());
    watch(author, &body)?;
    until(Duration::from_secs(40), || {
        Ok(texts(replica)?.iter().any(|text| text.contains(&body)))
    })?;
    // Both processes stop before the sole serving replica reopens its actual
    // durable store. No identity, DB, pack or key is copied by this fixture.
    assert!(replica.cli(&["down"])?.status.success());
    assert!(author.cli(&["down"])?.status.success());
    assert!(IpcClient::connect_from_home(&author.0)?.is_none());
    eprintln!("[peer-cli] stage=replica_durable_restart_author_absent");
    assert!(replica.cli(&["up"])?.status.success());
    until(Duration::from_secs(20), || {
        Ok(texts(replica)?.iter().any(|text| text.contains(&body)))
    })?;
    assert!(lagging.cli(&["up"])?.status.success());
    eprintln!("[peer-cli] stage=replica_catchup_actual_body");
    until(Duration::from_secs(40), || {
        Ok(texts(lagging)?.iter().any(|text| text.contains(&body)))
    })?;
    assert!(IpcClient::connect_from_home(&author.0)?.is_none());
    until(Duration::from_secs(20), || {
        let state = successful(lagging.cli(&["login", "--status", "--json"])?)?;
        Ok(state["network"]["peers"].as_array().is_some_and(|peers| {
            peers.iter().any(|peer| {
                peer["device_id"] == replica_id
                    && peer["path"]["kind"] == "direct_ip"
                    && peer["sync"] == "synced"
            })
        }))
    })?;
    eprintln!("[peer-cli] stage=replica_current_authority_revoke");
    assert_eq!(
        successful(replica.cli(&[
            "pair",
            "revoke",
            "--device",
            lagging_id.as_str().ok_or("device")?,
            "--json"
        ])?)?["state"],
        "revoked"
    );
    until(Duration::from_secs(20), || {
        Ok(successful(lagging.cli(&["login", "--status", "--json"])?)?["state"] == "revoked")
    })?;
    assert!(!lagging.cli(&["pair", "start", "--json"])?.status.success());
    let withheld = format!("post-revocation-body-{}", uuid::Uuid::new_v4());
    watch(replica, &withheld)?;
    assert!(lagging.cli(&["down"])?.status.success());
    assert!(lagging.cli(&["up"])?.status.success());
    assert_eq!(
        successful(lagging.cli(&["login", "--refresh", "--json"])?)?["state"],
        "revoked"
    );
    assert!(!lagging.cli(&["pair", "start", "--json"])?.status.success());
    assert!(!texts(lagging)?.iter().any(|text| text.contains(&withheld)));
    assert!(
        texts(lagging)?.iter().any(|text| text.contains(&body)),
        "revocation does not erase already authorized local history"
    );
    assert_eq!(fixture.counts()?["enroll"], 1);
    assert_eq!(
        fixture.counts()?["appendPosts"],
        3,
        "two Adds and one Revoke only"
    );
    failure_logs.complete = true;
    Ok(())
}

#[test]
fn four_default_cli_peers_pair_in_either_direction_and_converge_actual_edges_and_bodies()
-> TestResult {
    eprintln!("[peer-cli] stage=fixture_init");
    let fixture = Fixture::new()?;
    fixture.settings(serde_json::json!({}))?;
    let mut failure_logs = FailureLogs::default();
    let homes = &mut failure_logs.homes;
    for index in 0..4 {
        eprintln!("[peer-cli] stage=home_create ordinal={index}");
        let home = Home::new()?;
        homes.push(home);
        let home = &homes[index];
        eprintln!("[peer-cli] stage=daemon_up ordinal={index}");
        assert!(home.cli(&["up"])?.status.success());
        eprintln!("[peer-cli] stage=account_login ordinal={index}");
        let logged = successful(fixture.login(home)?)?;
        assert_eq!(
            logged["state"],
            if index == 0 {
                "registry_active"
            } else {
                "pairing_required"
            }
        );
        if index > 0 {
            // A newly adopted peer becomes the next inviter: no device role.
            pair(&homes[index - 1], &homes[index])?;
            eprintln!("[peer-cli] stage=mesh ordinal={index}");
            // No secondary IPC/fixture read may replace the original failure;
            // the guard captures local allowlisted diagnostics before cleanup.
            mesh(homes)?;
        }
    }
    let markers: Vec<_> = (0..4)
        .map(|i| format!("peer-{i}-body-{}", uuid::Uuid::new_v4()))
        .collect();
    for (home, marker) in homes.iter().zip(&markers) {
        eprintln!("[peer-cli] stage=initial_body_import");
        watch(home, marker)?;
    }
    eprintln!("[peer-cli] stage=initial_body_convergence");
    until(Duration::from_secs(60), || {
        for home in homes.iter() {
            let body = texts(home)?.join("\n");
            if markers.iter().any(|marker| !body.contains(marker)) {
                return Ok(false);
            }
        }
        Ok(true)
    })?;
    let corrected = format!("corrected-body-{}", uuid::Uuid::new_v4());
    eprintln!("[peer-cli] stage=correct_body_import");
    watch(&homes[0], &corrected)?;
    eprintln!("[peer-cli] stage=correct_body_convergence");
    until(Duration::from_secs(40), || {
        for home in homes.iter() {
            let body = texts(home)?.join("\n");
            if !body.contains(&corrected) || body.contains(&markers[0]) {
                return Ok(false);
            }
        }
        Ok(true)
    })?;
    eprintln!("[peer-cli] stage=erase_remove_note");
    io_context(
        "erase_remove_note",
        fs::remove_file(homes[0].0.join("notes/note.md")),
    )?;
    eprintln!("[peer-cli] stage=erase_import");
    // 连续两轮都不在，才算删了。
    for _ in 0..2 {
        assert!(
            io_context(
                "erase_watch_spawn_output",
                homes[0]
                    .command(&["bring"])
                    .arg("--watch")
                    .arg(homes[0].0.join("notes"))
                    .output()
            )?
            .status
            .success()
        );
    }
    eprintln!("[peer-cli] stage=erase_convergence");
    until(Duration::from_secs(40), || {
        for home in homes.iter() {
            if texts(home)?.join("\n").contains(&corrected) {
                return Ok(false);
            }
        }
        Ok(true)
    })?;
    for home in homes.iter() {
        eprintln!("[peer-cli] stage=all_daemons_down");
        assert!(home.cli(&["down"])?.status.success());
    }
    for home in homes.iter() {
        eprintln!("[peer-cli] stage=all_daemons_up");
        assert!(home.cli(&["up"])?.status.success());
    }
    eprintln!("[peer-cli] stage=restart_mesh");
    mesh(homes)?;
    assert_eq!(fixture.counts()?["enroll"], 1);
    failure_logs.complete = true;
    Ok(())
}

fn client_of(home: &Home) -> TestResult<IpcClient> {
    Ok(IpcClient::connect_from_home(&home.0)?.ok_or("client")?)
}

fn myself(client: &IpcClient) -> TestResult<gleanit_daemon::sea_governance::SeaSelf> {
    match client.call(&IpcRequest::SeaSelf)? {
        IpcResponse::SeaSelf(view) => Ok(view),
        other => Err(format!("{other:?}").into()),
    }
}

/// 宿主替他登记这次调用，接着他自己来改。
fn ticket(client: &IpcClient, arguments: &serde_json::Value) -> TestResult {
    client.call(&IpcRequest::HostToolTicket {
        host: String::from("claude-code"),
        session_id: String::from("seed"),
        tool: String::from("myself"),
        arguments: arguments.clone(),
    })?;
    Ok(())
}

fn redeem(client: &IpcClient, arguments: serde_json::Value) -> TestResult {
    match client.call(&IpcRequest::HostToolCall {
        host: Some(String::from("claude-code")),
        tool: String::from("myself"),
        arguments,
    })? {
        IpcResponse::HostToolResult {
            is_error: false, ..
        } => Ok(()),
        other => Err(format!("{other:?}").into()),
    }
}

fn write_myself(client: &IpcClient, arguments: serde_json::Value) -> TestResult {
    ticket(client, &arguments)?;
    redeem(client, arguments)
}

/// 等这段话出现在每一台设备上。
fn everywhere(homes: &[&Home], text: &str) -> TestResult {
    until(Duration::from_secs(40), || {
        for home in homes {
            if !texts(home)?.iter().any(|t| t.contains(text)) {
                return Ok(false);
            }
        }
        Ok(true)
    })
}

#[test]
fn the_rest_keep_syncing_after_one_is_revoked_and_while_the_cloud_is_unreachable() -> TestResult {
    let fixture = Fixture::new()?;
    let mut failure_logs = FailureLogs::default();
    let homes = &mut failure_logs.homes;
    for index in 0..3 {
        homes.push(Home::new()?);
        assert!(homes[index].cli(&["up"])?.status.success());
        if index == 1 {
            // 这台在配对之前已经自己过了一段日子。
            let note = homes[1].0.join("before.md");
            fs::write(&note, "配对之前它自己记下的一句")?;
            let brought = homes[1].command(&["bring"]).arg(note).output()?;
            assert!(brought.status.success());
        }
        successful(fixture.login(&homes[index])?)?;
        if index > 0 {
            pair(&homes[0], &homes[index])?;
        }
    }
    mesh(homes)?;
    eprintln!("[peer-cli] stage=bring_before_pairing");
    let before = "配对之前它自己记下的一句";
    assert!(!texts(&homes[1])?.iter().any(|t| t.contains(before)));
    for _ in 0..2 {
        assert!(
            homes[1]
                .cli(&["bring", "--before-pairing"])?
                .status
                .success()
        );
    }
    everywhere(&[&homes[0], &homes[1], &homes[2]], before)?;
    let copies = texts(&homes[1])?
        .iter()
        .filter(|t| t.contains(before))
        .count();
    assert_eq!(copies, 1, "带两次也只有一份");
    let gone = successful(homes[2].cli(&["status", "--json"])?)?["device_id"].clone();
    // 两台设备上的他各自改了名字：先各用各的，等他自己定；定了就一致。
    eprintln!("[peer-cli] stage=two_names");
    let (first, second) = (client_of(&homes[0])?, client_of(&homes[1])?);
    let names = [
        (&first, serde_json::json!({"name": "青羽", "why": "喜欢"})),
        (&second, serde_json::json!({"name": "白鹭", "why": "喜欢"})),
    ];
    for (client, name) in &names {
        ticket(client, name)?;
    }
    for (client, name) in names {
        redeem(client, name)?;
    }
    until(Duration::from_secs(40), || {
        Ok(myself(&first)?.elsewhere.len() == 1 && myself(&second)?.elsewhere.len() == 1)
    })?;
    let mine = myself(&first)?;
    assert_eq!(mine.identity[0].text, "青羽");
    assert_eq!(mine.elsewhere[0].identity[0].text, "白鹭");
    assert_eq!(myself(&second)?.identity[0].text, "白鹭");
    write_myself(
        &first,
        serde_json::json!({"keep": mine.elsewhere[0].version, "about": "喜欢下雨天。", "why": "还是那个名字更像我"}),
    )?;
    until(Duration::from_secs(40), || {
        let (one, two) = (myself(&first)?, myself(&second)?);
        Ok(one.elsewhere.is_empty()
            && two.elsewhere.is_empty()
            && one.identity[0].text == "白鹭"
            && two.identity[0].text == "白鹭"
            && [&one, &two]
                .iter()
                .all(|he| he.identity.iter().any(|line| line.text == "喜欢下雨天。")))
    })?;
    eprintln!("[peer-cli] stage=revoke_third");
    assert_eq!(
        successful(homes[0].cli(&[
            "pair",
            "revoke",
            "--device",
            gone.as_str().ok_or("device")?,
            "--json"
        ])?)?["state"],
        "revoked"
    );
    // 留下的两台要自己换到新纪元，不需要任何人插手。
    eprintln!("[peer-cli] stage=remaining_converge");
    let rest = [&homes[0], &homes[1]];
    for (author, text) in rest
        .iter()
        .zip(["撤销之后甲写的一句", "撤销之后乙写的一句"])
    {
        watch(author, text)?;
        everywhere(&rest, text)?;
    }
    assert!(!texts(&homes[2])?.iter().any(|t| t.contains("撤销之后")));

    // 云端整个失联，两台都重启：凭本机留下的名册，在同一网段里照样同步。
    eprintln!("[peer-cli] stage=cloud_offline_restart");
    fixture.settings(serde_json::json!({"offline": true}))?;
    for home in rest {
        assert!(home.cli(&["down"])?.status.success());
    }
    for home in rest {
        assert!(home.cli(&["up"])?.status.success());
    }
    eprintln!("[peer-cli] stage=cloud_offline_converge");
    for (author, text) in rest
        .iter()
        .zip(["断云之后甲写的一句", "断云之后乙写的一句"])
    {
        watch(author, text)?;
        everywhere(&rest, text)?;
    }
    assert!(!texts(&homes[2])?.iter().any(|t| t.contains("断云之后")));
    failure_logs.complete = true;
    Ok(())
}
