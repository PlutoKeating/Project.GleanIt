use gleanit_crypto::hex_decode_fixed;
use gleanit_fabric::metadata::ingress::*;
use serde_json::json;
type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;
#[path = "group_metadata/support.rs"]
mod support;
use gleanit_crypto::hex_encode;
use gleanit_fabric::metadata::{AccountAccess, MetadataClient, MetadataError as E};
use support::*;

const PUBLICATION_FIELDS: &[&str] = &[
    "device_id",
    "tip",
    "run_id",
    "witness_epoch",
    "seq",
    "commitment",
    "inherits",
    "signature",
];

#[tokio::test]
async fn fix1_ingress_object_only_requests_fail_before_https() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let c = s.client()?;
    let a = account(&s.config);
    let d = device()?;
    let (scope, _) = sample(&a, &d)?;
    let p = IngressPublication::sign(
        &scope,
        &d,
        IngressCheckpoint {
            tip: "bb".repeat(32),
            run_id: 7,
            witness_epoch: 9,
            seq: 11,
            commitment: "cc".repeat(32),
            inherits: Some(IngressCheckpointRef {
                run_id: 3,
                seq: 5,
                commitment: "dd".repeat(32),
            }),
        },
    )?;
    s.reply(200, receipt_value(&scope, &p).to_string())?;
    let mut nested = json!(p);
    nested["inherits"] = positional(&nested["inherits"], &["run_id", "seq", "commitment"]);
    let mut outcomes = Vec::new();
    for value in [positional(&json!(p), PUBLICATION_FIELDS), nested] {
        let bytes = value.to_string().into_bytes();
        outcomes.push(
            c.publish_ingress(
                &access(&a),
                &scope,
                &d.public_record().ed25519_pubkey,
                &bytes,
            )
            .await
            .err(),
        );
        outcomes.push(
            c.ingress_receipt(
                &access(&a),
                &scope,
                &d.public_record().ed25519_pubkey,
                &bytes,
            )
            .await
            .err(),
        );
        outcomes.push(IngressPublication::from_bytes(&bytes).err());
    }
    assert_eq!(outcomes, vec![Some(E::InvalidRequest); 6]);
    assert_eq!(s.requests()?.len(), 0);
    // Shape checking must not normalize/re-encode a valid original on retry.
    let raw = format!("\n {} \n", String::from_utf8(p.to_bytes()?)?);
    for _ in 0..2 {
        c.publish_ingress(
            &access(&a),
            &scope,
            &d.public_record().ed25519_pubkey,
            raw.as_bytes(),
        )
        .await?;
    }
    for request in s.requests()? {
        assert_eq!(request.split_once("\r\n\r\n").ok_or("body")?.1, raw);
    }
    Ok(())
}

#[tokio::test]
async fn fix1_ingress_object_only_responses_fail_as_invalid_response() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let c = s.client()?;
    let a = account(&s.config);
    let d = device()?;
    let (scope, p) = sample(&a, &d)?;
    let receipt = receipt_value(&scope, &p);
    let mut nested = receipt.clone();
    nested["publication"] = positional(&json!(p), PUBLICATION_FIELDS);
    let mut outcomes = Vec::new();
    for value in [
        positional(
            &receipt,
            &[
                "authority",
                "owner",
                "agent_id",
                "source_id",
                "publication",
                "accepted_at",
            ],
        ),
        nested,
    ] {
        s.reply(200, value.to_string())?;
        outcomes.push(
            c.ingress_receipt(
                &access(&a),
                &scope,
                &d.public_record().ed25519_pubkey,
                &p.to_bytes()?,
            )
            .await
            .err(),
        );
    }
    let state = json!({"run_id":7,"lease":{"device_id":p.device_id,"witness_epoch":9,"expires_at":1800000000000_u64,"run_id":7},"lease_active":true,
        "floor":{"run_id":3,"seq":5,"commitment":"dd".repeat(32)},"latest":{"run_id":7,"seq":11,"commitment":"cc".repeat(32)}});
    let mut values = vec![positional(
        &state,
        &["run_id", "lease", "lease_active", "floor", "latest"],
    )];
    for field in ["lease", "floor", "latest"] {
        let mut v = state.clone();
        v[field] = positional(
            &v[field],
            if field == "lease" {
                &["device_id", "witness_epoch", "expires_at", "run_id"]
            } else {
                &["run_id", "seq", "commitment"]
            },
        );
        values.push(v);
    }
    for value in values {
        s.reply(200, value.to_string())?;
        outcomes.push(c.ingress_state(&access(&a), &scope).await.err());
    }
    assert_eq!(outcomes, vec![Some(E::InvalidResponse); 6]);
    Ok(())
}

fn sample(
    account: &gleanit_fabric::account::AccountMetadata,
    d: &gleanit_crypto::DeviceIdentity,
) -> support::TestResult<(IngressScope, IngressPublication)> {
    let scope = IngressScope {
        authority_digest: account.authority,
        subject_hash: account.subject_hash,
        agent_id: AGENT.into(),
        source_id: "aa".repeat(32),
    };
    let p = IngressPublication::sign(
        &scope,
        d,
        IngressCheckpoint {
            tip: "bb".repeat(32),
            run_id: 7,
            witness_epoch: 9,
            seq: 11,
            commitment: "cc".repeat(32),
            inherits: None,
        },
    )?;
    Ok((scope, p))
}
fn receipt_value(s: &IngressScope, p: &IngressPublication) -> serde_json::Value {
    json!({"authority":hex_encode(&s.authority_digest),"owner":hex_encode(&s.subject_hash),"agent_id":s.agent_id,"source_id":s.source_id,"publication":p,"accepted_at":1800000000000_u64})
}

#[tokio::test]
async fn https_ingress_exact_original_and_receipt_identity() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let c = s.client()?;
    let a = account(&s.config);
    let d = device()?;
    let (scope, p) = sample(&a, &d)?;
    let key = d.public_record().ed25519_pubkey;
    let state = json!({"run_id":7,"lease":{"device_id":p.device_id,"witness_epoch":9,"expires_at":1800000000000_u64,"run_id":7},"lease_active":true,"floor":null,"latest":null});
    s.reply(200, state.to_string())?;
    assert_eq!(c.ingress_state(&access(&a), &scope).await?.run_id, Some(7));
    let raw = format!("\n {} \n", String::from_utf8(p.to_bytes()?)?);
    s.reply(200, receipt_value(&scope, &p).to_string())?;
    let first = c
        .publish_ingress(&access(&a), &scope, &key, raw.as_bytes())
        .await?;
    assert_eq!(
        c.ingress_receipt(&access(&a), &scope, &key, raw.as_bytes())
            .await?,
        first
    );
    let requests = s.requests()?;
    assert_eq!(requests[1].split_once("\r\n\r\n").ok_or("body")?.1, raw);
    assert!(requests[2].starts_with(&format!(
        "GET /api/agents/{AGENT}/ingress/{}?run_id=7&seq=11 ",
        scope.source_id
    )));
    for (pointer, value) in [
        ("/authority", json!("00".repeat(32))),
        ("/owner", json!("00".repeat(32))),
        ("/agent_id", json!(ROOM)),
        ("/source_id", json!("00".repeat(32))),
        ("/publication/seq", json!(12)),
        ("/publication/commitment", json!("00".repeat(32))),
    ] {
        let mut wrong = receipt_value(&scope, &p);
        *wrong.pointer_mut(pointer).ok_or("pointer")? = value;
        s.reply(200, wrong.to_string())?;
        assert_eq!(
            c.ingress_receipt(&access(&a), &scope, &key, raw.as_bytes())
                .await,
            Err(E::Integrity)
        );
    }
    Ok(())
}

#[tokio::test]
async fn ingress_preflight_privacy_limits_and_no_automatic_retries() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let c = s.client()?;
    let a = account(&s.config);
    let d = device()?;
    let (scope, p) = sample(&a, &d)?;
    let key = d.public_record().ed25519_pubkey;
    let bytes = p.to_bytes()?;
    let mut bodies = vec![vec![b' '; 4097]];
    for field in ["raw", "cursor", "nonce", "manifest"] {
        let mut v = json!(p);
        v[field] = json!("CANARY-private");
        bodies.push(v.to_string().into_bytes());
    }
    let raw = String::from_utf8(bytes.clone())?;
    bodies.push(format!("{{\"\\u0073eq\":\"CANARY-private\",{}", &raw[1..]).into_bytes());
    for body in bodies {
        assert!(
            c.publish_ingress(&access(&a), &scope, &key, &body)
                .await
                .is_err()
        );
    }
    for n in 0..3 {
        let mut wrong = a.clone();
        let error = match n {
            0 => {
                wrong.expires_at = Some(std::time::UNIX_EPOCH);
                E::AuthRequired
            }
            1 => {
                wrong.granted_scopes.clear();
                E::ScopeMissing
            }
            _ => {
                wrong.authority = [0; 32];
                E::AuthorityMismatch
            }
        };
        assert_eq!(
            c.publish_ingress(&access(&wrong), &scope, &key, &bytes)
                .await,
            Err(error)
        );
    }
    assert_eq!(s.requests()?.len(), 0);
    for (status, e) in [
        (401, E::AuthRequired),
        (403, E::Forbidden),
        (404, E::NotFound),
        (409, E::Conflict),
        (410, E::AccountDeleted),
        (413, E::RequestTooLarge),
        (503, E::Unavailable),
        (302, E::RedirectRejected),
    ] {
        let before = s.requests()?.len();
        s.reply(status, "CANARY-private")?;
        assert_eq!(
            c.publish_ingress(&access(&a), &scope, &key, &bytes).await,
            Err(e)
        );
        assert_eq!(s.requests()?.len(), before + 1);
        assert!(!format!("{e:?} {e}").contains("CANARY"));
    }
    let before = s.requests()?.len();
    s.set(Reply {
        status: 200,
        body: String::new(),
        chunked: false,
        drop_response: true,
    })?;
    assert_eq!(
        c.publish_ingress(&access(&a), &scope, &key, &bytes).await,
        Err(E::Transport)
    );
    assert_eq!(s.requests()?.len(), before + 1);
    for chunked in [false, true] {
        s.set(Reply {
            status: 200,
            body: " ".repeat(32769),
            chunked,
            drop_response: false,
        })?;
        assert_eq!(
            c.ingress_state(&access(&a), &scope).await,
            Err(E::ResponseTooLarge)
        );
    }
    let r = receipt_value(&scope, &p).to_string();
    s.reply(200, format!("{{\"publication\":null,{}", &r[1..]))?;
    assert_eq!(
        c.ingress_receipt(&access(&a), &scope, &key, &bytes).await,
        Err(E::InvalidResponse)
    );
    let mut private = p;
    private.commitment = "CANARY-private".into();
    assert!(
        !format!(
            "{private:?} {:?}",
            AccountAccess::from_verified(&a, "CANARY-bearer")
        )
        .contains("CANARY")
    );
    Ok(())
}

#[tokio::test]
async fn ingress_tls_ca_and_san_never_bypass() -> TestResult {
    let s = Server::new("wrong.invalid")?;
    let other = Server::new("127.0.0.1")?;
    let a = account(&s.config);
    let (scope, _) = sample(&a, &device()?)?;
    for c in [
        s.client()?,
        MetadataClient::new(&s.config, Some(&other.cert.ca))?,
    ] {
        assert_eq!(
            c.ingress_state(&access(&a), &scope).await,
            Err(E::Transport)
        );
    }
    assert!(s.requests()?.is_empty());
    Ok(())
}

#[test]
fn frozen_service_ingress_vector_and_binding_matrix() -> TestResult {
    let scope = IngressScope {
        authority_digest: [0xcd; 32],
        subject_hash: hex_decode_fixed(
            "owner",
            "1533c47b92280ff93511a544bb31e9a639697664d40f79d316d0dc4f29a92507",
        )?,
        agent_id: "2a2a2a2a-2a2a-2a2a-2a2a-2a2a2a2a2a2a".into(),
        source_id: "a1".repeat(32),
    };
    let p: IngressPublication = serde_json::from_value(json!({
        "device_id":"01010101-0101-0101-0101-010101010101", "tip":"12".repeat(32),
        "run_id":7,"witness_epoch":9,"seq":11,"commitment":"ab".repeat(32),
        "inherits":{"run_id":3,"seq":5,"commitment":"bc".repeat(32)},
        "signature":"1c402e293fe2a610a0e8e0a4295ca6ee959fb93337a29c4e4dbc0ef61f820218f54e94e71cd6dba9928f6e4526d40bb07e82dc2b3ed62d8bd0134d4ac3b62107"
    }))?;
    let key = hex_decode_fixed(
        "key",
        "2cca28d29b8b059e2b7d6e26d7a31ed5169a5394c9791c57cc6c252ebe32cb31",
    )?;
    p.verify(&scope, &key)?;
    for field in [
        "device_id",
        "tip",
        "commitment",
        "seq",
        "run_id",
        "witness_epoch",
    ] {
        let mut v = json!(p);
        v[field] = match field {
            "device_id" => json!("02020202-0202-0202-0202-020202020202"),
            "tip" | "commitment" => json!("00".repeat(32)),
            _ => json!(12),
        };
        assert!(
            serde_json::from_value::<IngressPublication>(v)?
                .verify(&scope, &key)
                .is_err()
        );
    }
    for n in 0..4 {
        let mut wrong = scope.clone();
        match n {
            0 => wrong.authority_digest = [0; 32],
            1 => wrong.subject_hash = [0; 32],
            2 => wrong.agent_id = "03030303-0303-0303-0303-030303030303".into(),
            _ => wrong.source_id = "00".repeat(32),
        }
        assert!(p.verify(&wrong, &key).is_err());
    }
    assert!(p.verify(&scope, &[0; 32]).is_err());
    Ok(())
}
