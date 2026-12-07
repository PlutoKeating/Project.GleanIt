//! End-to-end against the built production Node adapter. The controller fixture
//! is invoked read-only; this file contains no substitute metadata service.
use super::*;
use gleanit_crypto::{
    AccountRootKey, EpochKey, MemberOperation, hex_encode,
    roster::{Checkpoint, RosterEntry},
};
use gleanit_fabric::{
    ControlPlaneConfig,
    account::AccountClient,
    metadata::{AccountAccess, EnrollmentRequest, MetadataClient, ingress::*},
};
use gleanit_types::{AgentId, Epoch};
use sha2::Digest;
use std::{
    fs,
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Child, Command, Stdio},
};

struct Node {
    home: PathBuf,
    child: Child,
    cert: Certificates,
    config: ControlPlaneConfig,
}
impl Node {
    fn new() -> support::TestResult<Self> {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let home = PathBuf::from("/tmp/opencode")
            .join(format!("metadata-client-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&home)?;
        let cert = Certificates::new("127.0.0.1")?;
        fs::write(home.join("ca.pem"), &cert.ca_pem)?;
        fs::write(home.join("cert.pem"), &cert.cert_pem)?;
        fs::write(home.join("key.pem"), &cert.key_pem)?;
        let service = root.join("services/gleanit-api");
        let result = Command::new("npm")
            .args(["run", "build:node"])
            .current_dir(&service)
            .output()?;
        assert!(
            result.status.success(),
            "Node adapter build: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let mut child = Command::new("node")
            .arg(root.join("crates/gleanit-daemon/tests/account_controller/fixture.mjs"))
            .arg(&service)
            .arg(&home)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let mut origin = String::new();
        BufReader::new(child.stdout.take().ok_or("stdout")?).read_line(&mut origin)?;
        let origin = origin.trim();
        let config = ControlPlaneConfig::custom(
            origin,
            origin,
            "gleanit-runtime",
            "https://bootstrap.invalid",
            7842,
        )?;
        Ok(Self {
            home,
            child,
            cert,
            config,
        })
    }
}
impl Drop for Node {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.home);
    }
}

#[tokio::test]
async fn production_node_enrollment_lease_ingress_and_group_signed_roundtrips() -> TestResult {
    let node = Node::new()?;
    let http = node.cert.http()?;
    let oauth = AccountClient::new(&node.config, Some(&node.cert.ca)).await?;
    let redirect = oauth.loopback_redirect_uri(18888)?;
    let (url, pending) = oauth.begin(redirect.as_str())?;
    let response = http.get(url).send().await?;
    assert_eq!(response.status(), reqwest::StatusCode::FOUND);
    let callback = response
        .headers()
        .get("location")
        .ok_or("callback")?
        .to_str()?;
    let pending = oauth.finish(pending, callback).await?;
    // Ephemeral test account only: no daemon persistence/controller behavior claimed.
    let tokens = oauth.verify_pending(&pending).await?;
    let access = AccountAccess::from_tokens(&tokens);
    let c = MetadataClient::new(&node.config, Some(&node.cert.ca))?;
    let d = device()?;
    let root = AccountRootKey::from_bytes([3; 32]);
    let agent: AgentId = AGENT.parse()?;
    let change = root.sign_membership_change(
        agent,
        Epoch::new(1),
        MemberOperation::AddDevice,
        &d.public_record(),
    )?;
    let genesis = RosterEntry::sign(
        &root,
        &d,
        &EpochKey::from_bytes([4; 32]),
        &access.subject_hash(),
        &Checkpoint::default(),
        change,
    )?;
    let enrollment = EnrollmentRequest::new(
        &access,
        &d,
        agent,
        &root.verifying_key_bytes()?,
        genesis.clone(),
    )?;
    let enrolled = c
        .enroll(&access, &enrollment.to_bytes()?)
        .await
        .map_err(|e| format!("enrollment: {e}"))?;
    assert!(matches!(
        enrolled,
        gleanit_fabric::metadata::DefaultAgent::Registered { .. }
    ));
    let tip = hex_encode(&sha2::Sha256::digest(
        gleanit_crypto::hex_decode_fixed::<64>("sig", &genesis.signature)?,
    ));
    let expires = now()? + 30000;
    let message = format!(
        "gleanit/lease/v1:{}:{agent}:{}:{tip}:0:{expires}",
        hex_encode(&access.subject_hash()),
        d.device_id()
    );
    let lease=http.post(format!("{}/api/agents/{agent}/lease",node.config.control_origin())).bearer_auth(tokens.access_token())
        .json(&json!({"device_id":d.device_id(),"tip":tip,"expected_witness":0,"expires_at":expires,"signature":hex_encode(&d.sign_bytes(message.as_bytes())?)})).send().await?;
    assert_eq!(lease.status(), reqwest::StatusCode::OK);
    let lease: serde_json::Value = lease.json().await?;
    assert_eq!(lease.as_object().ok_or("lease")?.len(), 6);
    assert!(lease.get("run_id").is_none());
    let source = IngressScope {
        authority_digest: access.authority_digest(),
        subject_hash: access.subject_hash(),
        agent_id: AGENT.into(),
        source_id: "aa".repeat(32),
    };
    let state = c.ingress_state(&access, &source).await?;
    assert!(state.lease_active);
    let p = IngressPublication::sign(
        &source,
        &d,
        IngressCheckpoint {
            tip,
            run_id: state.run_id.ok_or("run")?,
            witness_epoch: state.lease.ok_or("lease")?.witness_epoch,
            seq: 1,
            commitment: "bb".repeat(32),
            inherits: state.floor,
        },
    )?;
    let exact = p.to_bytes()?;
    let device_key = d.public_record().ed25519_pubkey;
    let accepted = c
        .publish_ingress(&access, &source, &device_key, &exact)
        .await?;
    assert_eq!(
        c.ingress_receipt(&access, &source, &device_key, &exact)
            .await?,
        accepted
    );
    assert_eq!(
        c.publish_ingress(&access, &source, &device_key, &exact)
            .await?,
        accepted
    );
    assert_eq!(
        c.ingress_state(&access, &source)
            .await?
            .latest
            .ok_or("latest")?
            .seq,
        1
    );

    let scope = GroupScope {
        authority_digest: access.authority_digest(),
        room: ROOM.into(),
    };
    let author = GroupAuthor {
        owner: hex_encode(&access.subject_hash()),
        root: hex_encode(&root.verifying_key_bytes()?),
        agent: AGENT.into(),
        device: d.device_id().to_string(),
        key: hex_encode(&device_key),
    };
    let read = GroupRead {
        scope: &scope,
        author: &author,
        device: &d,
        issued_at: now()?,
    };
    let create = GroupIntent::sign(
        &scope,
        &author,
        &d,
        OP.into(),
        0,
        GroupAction::Create {
            keypackage_digest: "11".repeat(32),
        },
    )?;
    let unverified = c
        .create_group(&access, &scope, &author, &create.to_bytes()?)
        .await?;
    // Trust enters ONLY from this configured, CA/SAN-checked HTTPS endpoint.
    let key = c.group_key(&access, &read).await?;
    let authorized = unverified.verify(&scope, &key)?;
    assert_eq!(authorized.version, 1);
    assert_eq!(
        c.submit_group_intent(&access, &scope, &author, &key, &create.to_bytes()?)
            .await?,
        authorized
    );
    assert_eq!(
        c.group_members(&access, &read, None).await?.entries.len(),
        1
    );
    assert_eq!(
        c.group_intents(&access, &read, &key, 0).await?.entries,
        vec![authorized]
    );
    let mut last = GroupLogHead::genesis();
    let mut originals = Vec::new();
    // A real full page exceeds the old pairing response bound (32KiB).
    for _ in 0..65 {
        let p = GroupCandidate::sign(
            &scope,
            &author,
            &d,
            GroupCandidateInput {
                operation_id: uuid::Uuid::new_v4().to_string(),
                observed_log_head: last.clone(),
                claimed_base_epoch: 0,
                original_digest: "22".repeat(32),
                authorization_ref: GroupAuthorizationRef {
                    version: 1,
                    intent_id: None,
                },
            },
        )?;
        let raw = p.to_bytes()?;
        let r = c
            .submit_group_candidate(&access, &scope, &author, &key, &raw)
            .await?;
        last = r.log_head();
        originals.push((raw, r));
    }
    let (raw, r) = originals.first().ok_or("first")?;
    assert_eq!(
        c.group_candidate(&access, &read, &key, &author, raw)
            .await?,
        *r
    );
    assert_eq!(
        c.submit_group_candidate(&access, &scope, &author, &key, raw)
            .await?,
        *r
    );
    let first = c
        .group_candidates(
            &access,
            &read,
            &key,
            &GroupLogHead::genesis(),
            1,
            std::slice::from_ref(&author),
        )
        .await?;
    assert_eq!(first.entries.len(), 64);
    assert_eq!(first.next, 64);
    let second = c
        .group_candidates(
            &access,
            &read,
            &key,
            &first.entries.last().ok_or("page")?.log_head(),
            1,
            std::slice::from_ref(&author),
        )
        .await?;
    assert_eq!(second.entries.len(), 1);
    assert_eq!(second.head, last);
    let invite_id = uuid::Uuid::new_v4().to_string();
    let target = GroupTarget {
        owner: "33".repeat(32),
        agent: uuid::Uuid::new_v4().to_string(),
        root: author.root.clone(),
        device: uuid::Uuid::new_v4().to_string(),
        key: author.key.clone(),
        keypackage_digest: "44".repeat(32),
    };
    let invite = GroupIntent::sign(
        &scope,
        &author,
        &d,
        invite_id.clone(),
        1,
        GroupAction::Invite {
            target,
            role: InviteRole::Member,
            expires_at: now()? + 300000,
        },
    )?;
    let invited = c
        .submit_group_intent(&access, &scope, &author, &key, &invite.to_bytes()?)
        .await?;
    assert_eq!(invited.version, 2);
    let p = GroupCandidate::sign(
        &scope,
        &author,
        &d,
        GroupCandidateInput {
            operation_id: uuid::Uuid::new_v4().to_string(),
            observed_log_head: last,
            claimed_base_epoch: 0,
            original_digest: "55".repeat(32),
            authorization_ref: GroupAuthorizationRef {
                version: 1,
                intent_id: Some(invite_id.clone()),
            },
        },
    )?;
    let admission = c
        .submit_group_candidate(&access, &scope, &author, &key, &p.to_bytes()?)
        .await?;
    c.group_invitation_key(&access, &read, &invite_id)
        .await?
        .matches_pin(&scope, &key)?;
    let invitation = c
        .group_invitation(
            &access,
            &read,
            &key,
            &invite_id,
            0,
            std::slice::from_ref(&author),
        )
        .await?;
    assert_eq!(invitation.entries, vec![admission]);
    assert_eq!(invitation.invitation, invited);
    let cancel = GroupIntent::sign(
        &scope,
        &author,
        &d,
        uuid::Uuid::new_v4().to_string(),
        1,
        GroupAction::CancelInvite {
            invite_id: invite_id.clone(),
        },
    )?;
    c.submit_group_intent(&access, &scope, &author, &key, &cancel.to_bytes()?)
        .await?;
    assert_eq!(
        c.group_invitation(
            &access,
            &read,
            &key,
            &invite_id,
            0,
            std::slice::from_ref(&author)
        )
        .await,
        Err(E::Conflict)
    );
    assert_eq!(
        c.group_intents(&access, &read, &key, 0)
            .await?
            .entries
            .len(),
        3
    );
    let counts: serde_json::Value =
        serde_json::from_slice(&fs::read(node.home.join("counts.json"))?)?;
    assert_eq!(counts["refresh"], 0);
    assert_eq!(counts["enroll"], 1);
    assert_eq!(counts["leases"], 1);
    Ok(())
}
