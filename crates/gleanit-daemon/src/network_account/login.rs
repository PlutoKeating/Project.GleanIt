//! CLI-only literal-loopback browser bridge. No OAuth query reaches an opener's argv.
use super::{Command, Reply, error};
use crate::{IpcClient, IpcRequest, IpcResponse};
use gleanit_types::Result;
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    time::{Duration, Instant},
};

/// The attempt was cancelled, replaced or dropped before a code arrived.
const INTERRUPTED: &str = "登录被打断，请重新运行 `glit login`";
/// The whole login window passed without a usable callback.
const TIMED_OUT: &str = "登录超时，请重新运行 `glit login`";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
const READ_POLL: Duration = Duration::from_millis(100);
const CONTROL_TIMEOUT: Duration = Duration::from_millis(150);
/// Chromium opens a speculative connection to the callback origin before the
/// cross-site redirect commits. Leave it no response and drop it; responding
/// 400 makes the browser adopt that empty response for the real navigation.
const SPECULATIVE_PROBE_TIMEOUT: Duration = Duration::from_millis(300);

/// 被取消、或被新的一次换掉，不算没成。
pub(crate) fn interrupted(error: &gleanit_types::GleanItError) -> bool {
    error
        .detail()
        .is_some_and(|detail| detail.ends_with(INTERRUPTED))
}

pub fn call(client: &IpcClient, command: Command) -> Result<Reply> {
    match client.call(&IpcRequest::Account(command))? {
        IpcResponse::Account(reply) => Ok(reply),
        IpcResponse::Error { detail, .. } => Err(error(&detail)),
        _ => Err(error("unexpected IPC response")),
    }
}

/// Listener is established before Begin. Browser start URL has no query or fragment.
pub fn authorize(
    client: &IpcClient,
    deployment: Option<super::Deployment>,
    open: impl FnOnce(&str),
) -> Result<Reply> {
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|_| error("callback listener unavailable"))?;
    listener
        .set_nonblocking(true)
        .map_err(|_| error("callback listener unavailable"))?;
    let addr = listener
        .local_addr()
        .map_err(|_| error("callback listener unavailable"))?;
    let Reply::Authorization {
        mut operation,
        mut url,
        callback_path,
    } = call(
        client,
        Command::Begin {
            deployment,
            port: addr.port(),
        },
    )?
    else {
        return Err(error("invalid login response"));
    };
    let result = (|| {
        open(&format!("http://{addr}/start"));
        let deadline = Instant::now() + Duration::from_secs(300);
        let mut check_cancel = Instant::now();
        let mut started = false;
        while Instant::now() < deadline {
            check_pending(client, deadline, &mut check_cancel)?;
            let (mut stream, peer) = match listener.accept() {
                Ok(pair) => pair,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(_) => return Err(error("callback listener failed")),
            };
            if !peer.ip().is_loopback() {
                continue;
            }
            // A speculative browser connection must not receive a response,
            // otherwise the later navigation may display that empty 4xx body.
            stream
                .set_read_timeout(Some(SPECULATIVE_PROBE_TIMEOUT))
                .map_err(|_| error("callback IO"))?;
            let mut first = [0u8; 1];
            match stream.peek(&mut first) {
                Ok(n) if n > 0 => {}
                _ => continue,
            }
            stream
                .set_write_timeout(Some(READ_POLL))
                .map_err(|_| error("callback IO"))?;
            let request_deadline = deadline.min(Instant::now() + REQUEST_TIMEOUT);
            let target = match request(&mut stream, &addr.to_string(), request_deadline, || {
                check_pending(client, request_deadline, &mut check_cancel)
            }) {
                Ok(target) => target,
                Err(_) => {
                    respond(&mut stream, "400 Bad Request", "", "Invalid request");
                    // A malformed/slow connection is disposable. Cancellation or
                    // the total login deadline instead closes the whole listener.
                    check_cancel = Instant::now();
                    check_pending(client, deadline, &mut check_cancel)?;
                    continue;
                }
            };
            if target == "/start" && !started {
                started = true;
                respond(
                    &mut stream,
                    "302 Found",
                    &format!("Location: {url}\r\n"),
                    "Continue in your browser",
                );
            } else if started
                && target
                    .split_once('?')
                    .is_some_and(|(path, _)| path == callback_path)
            {
                let reply = call(
                    client,
                    Command::Finish {
                        operation: operation.clone(),
                        callback: format!("http://{addr}{target}"),
                    },
                );
                if matches!(reply, Ok(Reply::Stale)) {
                    respond(&mut stream, "400 Bad Request", "", "Stale sign-in link");
                    continue;
                }
                // An interrupted login returns with `login_required`; the daemon
                // starts one fresh attempt and this same listener stays up for it.
                if let Ok(Reply::Authorization {
                    operation: next,
                    url: next_url,
                    ..
                }) = &reply
                {
                    operation = next.clone();
                    url = next_url.clone();
                    respond(
                        &mut stream,
                        "302 Found",
                        &format!("Location: {url}\r\n"),
                        "Continue in your browser",
                    );
                    continue;
                }
                respond(
                    &mut stream,
                    if reply.is_ok() {
                        "200 OK"
                    } else {
                        "400 Bad Request"
                    },
                    "",
                    if reply.is_ok() {
                        "You may close this window."
                    } else {
                        "Sign-in failed. Return to the terminal."
                    },
                );
                return reply;
            } else {
                respond(&mut stream, "404 Not Found", "", "Not found");
            }
        }
        Err(error(TIMED_OUT))
    })();
    // Closing the listener does not depend on the daemon acknowledging cleanup.
    drop(listener);
    if result.is_err() {
        let _ = client.call_with_timeout(
            &IpcRequest::Account(Command::Cancel {
                operation: Some(operation),
            }),
            CONTROL_TIMEOUT,
        );
    }
    result
}
fn timed_out(deadline: Instant) -> Result<()> {
    if Instant::now() >= deadline {
        return Err(error(TIMED_OUT));
    }
    Ok(())
}
fn check_pending(client: &IpcClient, deadline: Instant, next: &mut Instant) -> Result<()> {
    timed_out(deadline)?;
    let now = Instant::now();
    if now < *next {
        return Ok(());
    }
    let response = client.call_with_timeout(
        &IpcRequest::Account(Command::Status),
        CONTROL_TIMEOUT.min(deadline - now),
    )?;
    if !matches!(response, IpcResponse::Account(Reply::Status(status)) if status.state == "login_pending")
    {
        return Err(error(INTERRUPTED));
    }
    *next = Instant::now() + Duration::from_millis(500);
    Ok(())
}
pub(crate) fn request(
    stream: &mut TcpStream,
    host: &str,
    deadline: Instant,
    mut check: impl FnMut() -> Result<()>,
) -> Result<String> {
    let mut bytes = zeroize::Zeroizing::new(Vec::new());
    loop {
        check()?;
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| error("callback request expired"))?;
        stream
            .set_read_timeout(Some(READ_POLL.min(remaining)))
            .map_err(|_| error("callback IO"))?;
        let mut chunk = [0; 1024];
        let n = match stream.read(&mut chunk) {
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                continue;
            }
            Err(_) => return Err(error("invalid callback")),
        };
        if n == 0 || bytes.len() + n > 8192 {
            return Err(error("invalid callback"));
        }
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| error("invalid callback"))?;
    let mut lines = text.split("\r\n");
    let fields: Vec<_> = lines.next().unwrap_or_default().split(' ').collect();
    if fields.len() != 3
        || fields[0] != "GET"
        || fields[2] != "HTTP/1.1"
        || !fields[1].starts_with('/')
        || fields[1].starts_with("//")
        || fields[1].contains('#')
    {
        return Err(error("invalid callback"));
    }
    let mut hosts = 0;
    for line in lines.filter(|line| !line.is_empty()) {
        let (key, value) = line
            .split_once(':')
            .ok_or_else(|| error("invalid callback"))?;
        if key.eq_ignore_ascii_case("host") {
            hosts += 1;
            if value.trim() != host {
                return Err(error("invalid callback"));
            }
        }
        if key.eq_ignore_ascii_case("transfer-encoding")
            || key.eq_ignore_ascii_case("content-length")
        {
            return Err(error("invalid callback"));
        }
    }
    if hosts != 1 {
        return Err(error("invalid callback"));
    }
    Ok(fields[1].into())
}
fn respond(stream: &mut TcpStream, status: &str, headers: &str, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\n{headers}Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deadline_and_cancellation_report_different_messages() {
        let past = Instant::now() - Duration::from_secs(1);
        let message = match timed_out(past) {
            Err(e) => e.to_string(),
            Ok(()) => String::new(),
        };
        assert!(message.contains("登录超时"), "{message}");
        assert!(timed_out(Instant::now() + Duration::from_secs(60)).is_ok());
        assert!(!TIMED_OUT.contains("被打断") && !INTERRUPTED.contains("超时"));
    }

    #[test]
    fn callback_parser_requires_exact_host_bounded_bodyless_get()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        for (request_text, accepted) in [
            (
                "GET /start HTTP/1.1\r\nHost: 127.0.0.1:32123\r\n\r\n".to_string(),
                true,
            ),
            (
                "POST /start HTTP/1.1\r\nHost: 127.0.0.1:32123\r\n\r\n".to_string(),
                false,
            ),
            (
                "GET /start HTTP/1.1\r\nHost: localhost:32123\r\n\r\n".to_string(),
                false,
            ),
            (
                "GET /start HTTP/1.1\r\nHost: 127.0.0.1:32123\r\nHost: 127.0.0.1:32123\r\n\r\n"
                    .to_string(),
                false,
            ),
            (
                "GET /start HTTP/1.1\r\nHost: 127.0.0.1:32123\r\nContent-Length: 0\r\n\r\n"
                    .to_string(),
                false,
            ),
            (
                "GET http://127.0.0.1:32123/start HTTP/1.1\r\nHost: 127.0.0.1:32123\r\n\r\n"
                    .to_string(),
                false,
            ),
            (
                format!(
                    "GET /{} HTTP/1.1\r\nHost: 127.0.0.1:32123\r\n\r\n",
                    "a".repeat(8192)
                ),
                false,
            ),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let mut sender = TcpStream::connect(listener.local_addr()?)?;
            sender.write_all(request_text.as_bytes())?;
            let (mut socket, _) = listener.accept()?;
            socket.set_read_timeout(Some(Duration::from_millis(100)))?;
            assert_eq!(
                request(
                    &mut socket,
                    "127.0.0.1:32123",
                    Instant::now() + REQUEST_TIMEOUT,
                    || Ok(())
                )
                .is_ok(),
                accepted
            );
            respond(&mut socket, "400 Bad Request", "", "Invalid request");
            drop(socket);
            let mut reply = String::new();
            // Oversized rejected requests can leave unread data and reset TCP.
            let _ = sender.read_to_string(&mut reply);
            assert!(reply.contains("Cache-Control: no-store\r\n"));
            assert!(reply.contains("Referrer-Policy: no-referrer\r\n"));
        }
        Ok(())
    }
}
