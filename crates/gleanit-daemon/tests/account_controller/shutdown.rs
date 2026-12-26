//! HTTP cancellation and complete transport/resource drain are separate contracts.
use super::*;
use std::{
    io::{Read, Write},
    net::{TcpStream, UdpSocket},
};

// Closing the endpoint sends close notices to connected peers and then stops the
// transport driver. Allow that drain plus local cancellation/cleanup; this is
// not a speed claim. Both clocks start before the `glit down` process does, so on a
// busy machine most of the time is process start-up. The request itself would only
// give up after 20 seconds: a close well before that is a cancellation.
const DAEMON_CLOSE_BOUND: Duration = Duration::from_secs(8);
const HTTP_CANCEL_BOUND: Duration = Duration::from_secs(5);

pub(super) fn assert_drained(fixture: &Fixture, home: &Home, held_http: bool) -> TestResult {
    // Observe an actual outgoing address probe from the data port before shutdown.
    // Never infer that the node is up from a sleep or merely from a configured list.
    let mut sources = Vec::<std::net::SocketAddr>::new();
    assert!(
        wait_until(Duration::from_secs(5), || {
            sources = fs::read(fixture.home.0.join("stun-sources.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default();
            !sources.is_empty()
        }),
        "the node's data port must have sent an address probe"
    );
    for source in &sources {
        assert!(UdpSocket::bind(source).is_err());
    }
    let info: gleanit_daemon::DaemonRuntimeInfo =
        serde_json::from_slice(&fs::read(home.0.join("run/daemon.json"))?)?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(home.0.join("daemon.lock"))?;
    assert!(lock.try_lock().is_err());
    let mut ipc = TcpStream::connect(info.ipc_http_addr)?;
    let mut gateway = TcpStream::connect(info.gateway_addr)?;
    ipc.write_all(b"G")?;
    gateway.write_all(b"G")?;
    #[cfg(target_os = "linux")]
    let udp_inodes = owned_udp_inodes(info.pid)?;
    if held_http {
        assert!(!fixture.home.0.join("default-response-closed").exists());
    }
    let start = Instant::now();
    let mut down = home
        .command(&["down"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    if held_http {
        // This file is written by the synthetic HTTPS ServerResponse 'close'
        // event, without ending/sending the held response from the server side.
        assert!(
            wait_until(HTTP_CANCEL_BOUND, || fixture
                .home
                .0
                .join("default-response-closed")
                .exists()),
            "in-flight account HTTPS response was not cancelled within its sub-budget"
        );
        let cancelled = start.elapsed();
        assert!(cancelled < HTTP_CANCEL_BOUND);
        eprintln!(
            "[shutdown-test] stage=https_response_cancel elapsed_us={}",
            cancelled.as_micros()
        );
    }
    // Examine resources at the actual home unlock boundary, not after a second
    // daemon or a sleep has hidden any retained node/endpoint clones.
    assert!(
        wait_until(DAEMON_CLOSE_BOUND.saturating_sub(start.elapsed()), || lock
            .try_lock()
            .is_ok()),
        "daemon did not finish draining before its documented close bound"
    );
    for relative in ["run/daemon.json", "run/daemon.token", "run/daemon.sock"] {
        assert!(
            !home.0.join(relative).exists(),
            "runtime path survived home unlock: {relative}"
        );
    }
    #[cfg(target_os = "linux")]
    assert!(
        udp_inodes.is_disjoint(&udp_inodes_now()?),
        "daemon UDP sockets survived home unlock"
    );
    let rebound = sources
        .iter()
        .map(UdpSocket::bind)
        .collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(
        rebound.len(),
        sources.len(),
        "the data port must be released"
    );
    for stream in [&mut ipc, &mut gateway] {
        stream.set_read_timeout(Some(Duration::from_millis(100)))?;
        let mut bytes = Vec::new();
        match stream.read_to_end(&mut bytes) {
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                ) => {}
            Err(e) => return Err(e.into()),
        }
    }
    assert!(wait_until(
        DAEMON_CLOSE_BOUND.saturating_sub(start.elapsed()),
        || down.try_wait().ok().flatten().is_some()
    ));
    assert!(down.wait()?.success());
    let elapsed = start.elapsed();
    assert!(elapsed < DAEMON_CLOSE_BOUND);
    let phases = fs::read_to_string(home.0.join("run/daemon.log"))?
        .lines()
        .filter(|line| line.starts_with("[shutdown]"))
        .collect::<Vec<_>>()
        .join("\n");
    eprintln!(
        "[shutdown-test] stage=complete_resource_drain elapsed_us={}\n{phases}",
        elapsed.as_micros()
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn udp_inodes_now() -> std::io::Result<std::collections::BTreeSet<String>> {
    let mut inodes = std::collections::BTreeSet::new();
    for table in ["/proc/net/udp", "/proc/net/udp6"] {
        for line in fs::read_to_string(table)?.lines().skip(1) {
            if let Some(inode) = line.split_whitespace().nth(9) {
                inodes.insert(inode.to_owned());
            }
        }
    }
    Ok(inodes)
}

#[cfg(target_os = "linux")]
fn owned_udp_inodes(
    pid: u32,
) -> Result<std::collections::BTreeSet<String>, Box<dyn std::error::Error>> {
    let sockets = fs::read_dir(format!("/proc/{pid}/fd"))?
        .filter_map(|fd| fs::read_link(fd.ok()?.path()).ok())
        .filter_map(|path| {
            path.to_str()?
                .strip_prefix("socket:[")?
                .strip_suffix(']')
                .map(str::to_owned)
        })
        .collect::<std::collections::BTreeSet<_>>();
    let udp = sockets
        .intersection(&udp_inodes_now()?)
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    assert!(
        !udp.is_empty(),
        "actual daemon UDP sockets must be observed"
    );
    Ok(udp)
}
