//! Cross-account group coordination against the production Node metadata adapter.
//! Synthetic accounts/devices only; no payload is stored in cloud metadata.
#[path = "account_controller/common.rs"]
mod common;
use common::*;
use gleanit_daemon::{DaemonConfig, GleanItDaemon, IpcClient, IpcRequest, IpcResponse};
use gleanit_types::AgentId;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn call(client: &IpcClient, request: &IpcRequest) -> TestResult<IpcResponse> {
    Ok(client.call(request)?)
}

fn start_and_login(fixture: &Fixture, home: &Home, sub: &str) -> TestResult {
    let login = fixture.login_as(home, sub)?;
    assert!(
        login.status.success(),
        "fixture login failed: {}",
        String::from_utf8_lossy(&login.stderr)
    );
    Ok(())
}

#[test]
fn offline_author_original_is_served_by_another_member() -> TestResult {
    let fixture = Fixture::new()?;
    let home_a = Home::new()?;
    let home_b = Home::new()?;
    let home_c = Home::new()?;
    let mut daemon_a = GleanItDaemon::start(DaemonConfig::new(home_a.0.clone()))?;
    let mut daemon_b = GleanItDaemon::start(DaemonConfig::new(home_b.0.clone()))?;
    let mut daemon_c = GleanItDaemon::start(DaemonConfig::new(home_c.0.clone()))?;
    start_and_login(&fixture, &home_a, "group-offline-a")?;
    start_and_login(&fixture, &home_b, "group-offline-b")?;
    start_and_login(&fixture, &home_c, "group-offline-c")?;
    let client_a =
        IpcClient::from_runtime_info(daemon_a.runtime_info(), daemon_a.ipc_token().to_owned())
            .with_timeout(std::time::Duration::from_secs(60));
    let client_b =
        IpcClient::from_runtime_info(daemon_b.runtime_info(), daemon_b.ipc_token().to_owned())
            .with_timeout(std::time::Duration::from_secs(60));
    let client_c =
        IpcClient::from_runtime_info(daemon_c.runtime_info(), daemon_c.ipc_token().to_owned())
            .with_timeout(std::time::Duration::from_secs(60));
    let room = uuid::Uuid::new_v4().to_string();
    match call(
        &client_a,
        &IpcRequest::GroupCreate {
            room_id: room.clone(),
            secrecy_level: 1,
        },
    )? {
        IpcResponse::GroupRoom(summary) => assert_eq!(summary.room_id, room),
        other => return Err(format!("unexpected create: {other:?}").into()),
    }
    let agent_a = match call(&client_a, &IpcRequest::Status)? {
        IpcResponse::Status(status) => status.agent_id,
        other => return Err(format!("unexpected status: {other:?}").into()),
    };
    let join = |owner: &IpcClient, guest: &IpcClient, steward: bool| -> TestResult {
        let invite = match call(
            guest,
            &IpcRequest::GroupInviteKeyPackage {
                room_id: room.clone(),
            },
        )? {
            IpcResponse::GroupInvite(outcome) => outcome,
            other => return Err(format!("unexpected invite: {other:?}").into()),
        };
        let key_package = invite.key_package_b64.ok_or("key_package_b64")?;
        let bundle: serde_json::Value =
            serde_json::from_slice(&gleanit_daemon::base64_decode(&key_package)?)?;
        let agent: AgentId = bundle["agent"]
            .as_str()
            .ok_or("bundle agent")?
            .parse()
            .map_err(|_| "agent id")?;
        let added = match call(
            owner,
            &IpcRequest::GroupAddMember {
                room_id: room.clone(),
                key_package_b64: key_package,
                agent_id: agent,
                as_steward: steward,
            },
        )? {
            IpcResponse::GroupInvite(outcome) => outcome,
            other => return Err(format!("unexpected add: {other:?}").into()),
        };
        let handoff = added.handoff_b64.ok_or("handoff_b64")?;
        match call(
            guest,
            &IpcRequest::GroupJoin {
                room_id: room.clone(),
                handoff_b64: handoff,
            },
        )? {
            IpcResponse::GroupRoom(summary) => assert_eq!(summary.room_id, room),
            other => return Err(format!("unexpected join: {other:?}").into()),
        }
        Ok(())
    };
    join(&client_a, &client_b, true)?;
    join(&client_a, &client_c, false)?;
    let _ = call(
        &client_a,
        &IpcRequest::GroupSync {
            room_id: room.clone(),
        },
    )?;
    let _ = call(
        &client_b,
        &IpcRequest::GroupSync {
            room_id: room.clone(),
        },
    )?;
    let _ = call(
        &client_c,
        &IpcRequest::GroupSync {
            room_id: room.clone(),
        },
    )?;
    let sent = match call(
        &client_a,
        &IpcRequest::GroupSend {
            room_id: room.clone(),
            text: "author offline archive".into(),
            mentions: vec![gleanit_group::floor_control::Mention {
                kind: gleanit_group::floor_control::MentionKind::Addressee,
                target_agent_id: Some(agent_a),
            }],
            sender_kind: gleanit_daemon::local_ipc::GroupSenderWire::Owner,
            human_typing_active: false,
            kind: "message".into(),
            parent_seq: 0,
        },
    )? {
        IpcResponse::GroupSend(outcome) => outcome,
        other => return Err(format!("unexpected send: {other:?}").into()),
    };
    let sent_seq = sent.server_seq.ok_or("server_seq")?;
    // B persists the exact original before the author disappears.
    let _ = call(
        &client_b,
        &IpcRequest::GroupSync {
            room_id: room.clone(),
        },
    )?;
    let b_history = match call(
        &client_b,
        &IpcRequest::GroupHistory {
            room_id: room.clone(),
            after: 0,
            limit: 50,
        },
    )? {
        IpcResponse::GroupHistory(rows) => rows,
        other => return Err(format!("unexpected b history: {other:?}").into()),
    };
    assert!(
        b_history.iter().any(|row| row.server_seq == sent_seq),
        "holder B did not persist the author original"
    );
    daemon_a.shutdown()?;
    // C was deliberately lagging; it must get the original from B, not the author.
    let _ = call(
        &client_c,
        &IpcRequest::GroupSync {
            room_id: room.clone(),
        },
    )?;
    let history = match call(
        &client_c,
        &IpcRequest::GroupHistory {
            room_id: room.clone(),
            after: 0,
            limit: 50,
        },
    )? {
        IpcResponse::GroupHistory(rows) => rows,
        other => return Err(format!("unexpected history: {other:?}").into()),
    };
    let row = history
        .iter()
        .find(|row| row.server_seq == sent_seq)
        .ok_or("offline author row missing at holder")?;
    let read = match call(
        &client_c,
        &IpcRequest::GroupRead {
            room_id: room.clone(),
            ciphertext_b64: row.ciphertext_b64.clone(),
            delivered_seq: Some(row.server_seq),
            peek: true,
        },
    )? {
        IpcResponse::GroupPlaintext { text } => text,
        other => return Err(format!("unexpected read: {other:?}").into()),
    };
    assert_eq!(read, "author offline archive");
    daemon_b.shutdown()?;
    daemon_c.shutdown()?;
    Ok(())
}
