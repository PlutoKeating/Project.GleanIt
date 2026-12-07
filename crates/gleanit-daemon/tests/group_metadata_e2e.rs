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
fn group_create_invite_join_send_history_and_revoke_across_accounts() -> TestResult {
    let fixture = Fixture::new()?;
    let home_a = Home::new()?;
    let home_b = Home::new()?;
    let mut daemon_a = GleanItDaemon::start(DaemonConfig::new(home_a.0.clone()))?;
    let mut daemon_b = GleanItDaemon::start(DaemonConfig::new(home_b.0.clone()))?;
    start_and_login(&fixture, &home_a, "group-account-a")?;
    start_and_login(&fixture, &home_b, "group-account-b")?;
    let client_a =
        IpcClient::from_runtime_info(daemon_a.runtime_info(), daemon_a.ipc_token().to_owned());
    let client_b =
        IpcClient::from_runtime_info(daemon_b.runtime_info(), daemon_b.ipc_token().to_owned());
    let room = uuid::Uuid::new_v4().to_string();

    let created = call(
        &client_a,
        &IpcRequest::GroupCreate {
            room_id: room.clone(),
            secrecy_level: 1,
        },
    )?;
    match created {
        IpcResponse::GroupRoom(summary) => assert_eq!(summary.room_id, room),
        other => return Err(format!("unexpected create: {other:?}").into()),
    }

    let invite = match call(
        &client_b,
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
    let agent_b: AgentId = bundle["agent"]
        .as_str()
        .ok_or("bundle agent")?
        .parse()
        .map_err(|_| "agent id")?;

    let added = match call(
        &client_a,
        &IpcRequest::GroupAddMember {
            room_id: room.clone(),
            key_package_b64: key_package,
            agent_id: agent_b,
            as_steward: true,
        },
    )? {
        IpcResponse::GroupInvite(outcome) => outcome,
        other => return Err(format!("unexpected add: {other:?}").into()),
    };
    let welcome = added.welcome_b64.ok_or("welcome_b64")?;
    let ratchet = added.ratchet_tree_b64.ok_or("ratchet_tree_b64")?;
    match call(
        &client_b,
        &IpcRequest::GroupJoin {
            room_id: room.clone(),
            welcome_b64: welcome,
            ratchet_tree_b64: ratchet,
        },
    )? {
        IpcResponse::GroupRoom(summary) => assert_eq!(summary.room_id, room),
        other => return Err(format!("unexpected join: {other:?}").into()),
    }

    // Publish B's presence first, then let A cache it before any leave hides it.
    let _ = call(
        &client_b,
        &IpcRequest::GroupSync {
            room_id: room.clone(),
        },
    )?;
    let _ = call(
        &client_a,
        &IpcRequest::GroupSync {
            room_id: room.clone(),
        },
    )?;

    let agent_a = match call(&client_a, &IpcRequest::Status)? {
        IpcResponse::Status(status) => status.agent_id,
        other => return Err(format!("unexpected status: {other:?}").into()),
    };
    let sent = match call(
        &client_a,
        &IpcRequest::GroupSend {
            room_id: room.clone(),
            text: "synthetic cross-account text".into(),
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
    assert!(sent_seq > 0);

    let _ = call(
        &client_b,
        &IpcRequest::GroupSync {
            room_id: room.clone(),
        },
    )?;
    let history = match call(
        &client_b,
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
        .ok_or("sent row missing on peer")?;
    let read = match call(
        &client_b,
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
    assert_eq!(read, "synthetic cross-account text");

    let members = match call(
        &client_b,
        &IpcRequest::GroupMembers {
            room_id: room.clone(),
        },
    )? {
        IpcResponse::GroupMembers(members) => members,
        other => return Err(format!("unexpected members: {other:?}").into()),
    };
    assert_eq!(members.len(), 2, "both Agents must be MLS members");

    let members_a = match call(
        &client_a,
        &IpcRequest::GroupMembers {
            room_id: room.clone(),
        },
    )? {
        IpcResponse::GroupMembers(members) => members,
        other => return Err(format!("unexpected members: {other:?}").into()),
    };
    let target = members_a
        .iter()
        .find(|member| !member.is_self)
        .ok_or("peer member missing")?
        .identity
        .clone();
    let revoked = match call(
        &client_a,
        &IpcRequest::GroupRevokeSteward {
            room_id: room.clone(),
            mls_identity: target,
        },
    )? {
        IpcResponse::GroupRevokeSteward(outcome) => outcome,
        other => return Err(format!("unexpected revoke: {other:?}").into()),
    };
    assert!(revoked.dropped_management_rights);
    let _ = call(
        &client_a,
        &IpcRequest::GroupSync {
            room_id: room.clone(),
        },
    )?;
    let after = match call(
        &client_a,
        &IpcRequest::GroupMembers {
            room_id: room.clone(),
        },
    )? {
        IpcResponse::GroupMembers(members) => members,
        other => return Err(format!("unexpected members: {other:?}").into()),
    };
    assert_eq!(after.len(), 1, "revoked member leaf must be removed");
    // A revoked Agent can no longer read new candidates, even if it keeps its
    // local room and DirectIp endpoint.
    let post_revoke = match call(
        &client_a,
        &IpcRequest::GroupSend {
            room_id: room.clone(),
            text: "after revoke".into(),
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
        other => return Err(format!("unexpected post-revoke send: {other:?}").into()),
    };
    let post_seq = post_revoke.server_seq.ok_or("post server_seq")?;
    let _ = call(
        &client_b,
        &IpcRequest::GroupSync {
            room_id: room.clone(),
        },
    )?;
    let denied_history = match call(
        &client_b,
        &IpcRequest::GroupHistory {
            room_id: room.clone(),
            after: 0,
            limit: 50,
        },
    )? {
        IpcResponse::GroupHistory(rows) => rows,
        other => return Err(format!("unexpected denied history: {other:?}").into()),
    };
    assert!(
        denied_history.iter().all(|row| row.server_seq != post_seq),
        "revoked member must not receive new material"
    );
    daemon_a.shutdown()?;
    daemon_b.shutdown()?;
    Ok(())
}
