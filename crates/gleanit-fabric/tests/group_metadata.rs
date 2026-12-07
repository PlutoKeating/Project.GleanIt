use gleanit_fabric::metadata::groups::*;
use serde_json::json;
type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;
#[path = "group_metadata/node.rs"]
mod node;
#[path = "group_metadata/support.rs"]
mod support;
use gleanit_fabric::metadata::MetadataError as E;
use support::*;

const CANDIDATE_FIELDS: &[&str] = &[
    "room",
    "operation_id",
    "author_agent",
    "author_device",
    "observed_log_head",
    "claimed_base_epoch",
    "original_digest",
    "authorization_ref",
    "signature",
];

#[tokio::test]
async fn fix1_group_object_only_requests_fail_before_https() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let c = s.client()?;
    let a = account(&s.config);
    let d = device()?;
    let scope = GroupScope {
        authority_digest: a.authority,
        room: ROOM.into(),
    };
    let author = group_author(&a, &d);
    let key = service_key(&scope);
    let p = candidate(&scope, &author, &d)?;
    s.reply(
        200,
        json!(receipt(&scope, &author, p.clone(), 1, &"00".repeat(32))).to_string(),
    )?;
    let read = GroupRead {
        scope: &scope,
        author: &author,
        device: &d,
        issued_at: now()?,
    };
    let mut values = vec![positional(&json!(p), CANDIDATE_FIELDS)];
    for (field, fields) in [
        ("observed_log_head", &["seq", "head"][..]),
        ("authorization_ref", &["version", "intent_id"][..]),
    ] {
        let mut v = json!(p);
        v[field] = positional(&v[field], fields);
        values.push(v);
    }
    let mut outcomes = Vec::new();
    for value in values {
        let bytes = value.to_string().into_bytes();
        outcomes.push(
            c.submit_group_candidate(&access(&a), &scope, &author, &key, &bytes)
                .await
                .err(),
        );
        outcomes.push(
            c.group_candidate(&access(&a), &read, &key, &author, &bytes)
                .await
                .err(),
        );
        outcomes.push(GroupCandidate::from_bytes(&bytes).err());
    }
    assert_eq!(outcomes, vec![Some(E::InvalidRequest); 9]);
    assert_eq!(s.requests()?.len(), 0);
    let raw = format!("\n {} \n", String::from_utf8(p.to_bytes()?)?);
    for _ in 0..2 {
        c.submit_group_candidate(&access(&a), &scope, &author, &key, raw.as_bytes())
            .await?;
    }
    for request in s.requests()? {
        assert_eq!(request.split_once("\r\n\r\n").ok_or("body")?.1, raw);
    }
    Ok(())
}

#[tokio::test]
async fn fix1_group_object_only_and_string_enum_responses() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let c = s.client()?;
    let a = account(&s.config);
    let d = device()?;
    let scope = GroupScope {
        authority_digest: a.authority,
        room: ROOM.into(),
    };
    let author = group_author(&a, &d);
    let key = service_key(&scope);
    let read = GroupRead {
        scope: &scope,
        author: &author,
        device: &d,
        issued_at: now()?,
    };
    let mut object_enum = json!(key);
    object_enum["algorithm"] = json!({"Ed25519":null});
    let mut outcomes = Vec::new();
    for value in [
        object_enum,
        positional(
            &json!(key),
            &["authority", "room", "algorithm", "public_key"],
        ),
    ] {
        s.reply(200, value.to_string())?;
        outcomes.push(c.group_key(&access(&a), &read).await.err());
    }
    let member = json!({"agent":AGENT,"owner":author.owner,"root":author.root,"role":"owner","active":true,"authorization_ref":1,"joined_seq":1,"ended_seq":null,"revoked_version":0});
    let members = json!({"entries":[member],"next":null});
    let mut object_role = members.clone();
    object_role["entries"][0]["role"] = json!({"owner":null});
    let mut array_member = members.clone();
    array_member["entries"][0] = positional(
        &member,
        &[
            "agent",
            "owner",
            "root",
            "role",
            "active",
            "authorization_ref",
            "joined_seq",
            "ended_seq",
            "revoked_version",
        ],
    );
    for value in [
        object_role,
        array_member,
        positional(&members, &["entries", "next"]),
    ] {
        s.reply(200, value.to_string())?;
        outcomes.push(c.group_members(&access(&a), &read, None).await.err());
    }
    let p = candidate(&scope, &author, &d)?;
    let r = receipt(&scope, &author, p.clone(), 1, &"00".repeat(32));
    let mut values = vec![positional(
        &json!(r),
        &[
            "authority",
            "room",
            "candidate",
            "candidate_digest",
            "seq",
            "previous_head",
            "head",
            "signature",
        ],
    )];
    for (pointer, fields) in [
        ("/candidate", CANDIDATE_FIELDS),
        ("/candidate/observed_log_head", &["seq", "head"][..]),
        (
            "/candidate/authorization_ref",
            &["version", "intent_id"][..],
        ),
    ] {
        let mut v = json!(r);
        let node = v.pointer_mut(pointer).ok_or("pointer")?;
        *node = positional(node, fields);
        values.push(v);
    }
    for value in values {
        s.reply(200, value.to_string())?;
        outcomes.push(
            c.group_candidate(&access(&a), &read, &key, &author, &p.to_bytes()?)
                .await
                .err(),
        );
    }
    assert_eq!(outcomes, vec![Some(E::InvalidResponse); 9]);
    Ok(())
}

#[test]
fn fix1_unit_enums_are_strings_even_without_http() -> TestResult {
    assert!(serde_json::from_value::<GroupKeyAlgorithm>(json!({"Ed25519":null})).is_err());
    assert!(serde_json::from_value::<GroupRole>(json!({"owner":null})).is_err());
    assert!(serde_json::from_value::<InviteRole>(json!({"member":null})).is_err());
    assert_eq!(
        serde_json::from_value::<GroupKeyAlgorithm>(json!("Ed25519"))?,
        GroupKeyAlgorithm::Ed25519
    );
    Ok(())
}

#[tokio::test]
async fn fix1_management_arrays_and_object_roles_never_leave_device() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let c = s.client()?;
    let a = account(&s.config);
    let d = device()?;
    let scope = GroupScope {
        authority_digest: a.authority,
        room: ROOM.into(),
    };
    let author = group_author(&a, &d);
    let key = service_key(&scope);
    let p = GroupIntent::sign(
        &scope,
        &author,
        &d,
        OP.into(),
        1,
        GroupAction::Invite {
            target: GroupTarget {
                owner: author.owner.clone(),
                agent: AGENT.into(),
                root: author.root.clone(),
                device: author.device.clone(),
                key: author.key.clone(),
                keypackage_digest: "aa".repeat(32),
            },
            role: InviteRole::Member,
            expires_at: now()? + 300000,
        },
    )?;
    let mut target_array = json!(p);
    target_array["target"] = positional(
        &target_array["target"],
        &[
            "owner",
            "agent",
            "root",
            "device",
            "key",
            "keypackage_digest",
        ],
    );
    let mut object_role = json!(p);
    object_role["role"] = json!({"member":null});
    for v in [
        positional(
            &json!(p),
            &[
                "room",
                "operation_id",
                "author_agent",
                "author_device",
                "authorization_ref",
                "action",
                "signature",
                "target",
                "role",
                "expires_at",
            ],
        ),
        target_array,
        object_role,
    ] {
        assert_eq!(
            c.submit_group_intent(&access(&a), &scope, &author, &key, v.to_string().as_bytes())
                .await,
            Err(E::InvalidRequest)
        );
        assert_eq!(s.requests()?.len(), 0);
    }
    Ok(())
}

fn candidate(
    scope: &GroupScope,
    author: &GroupAuthor,
    d: &gleanit_crypto::DeviceIdentity,
) -> support::TestResult<GroupCandidate> {
    Ok(GroupCandidate::sign(
        scope,
        author,
        d,
        GroupCandidateInput {
            operation_id: OP.into(),
            observed_log_head: GroupLogHead::genesis(),
            claimed_base_epoch: 7,
            original_digest: "aa".repeat(32),
            authorization_ref: GroupAuthorizationRef {
                version: 1,
                intent_id: None,
            },
        },
    )?)
}

#[tokio::test]
async fn https_signed_reads_exact_posts_pins_and_chain_validation() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let c = s.client()?;
    let a = account(&s.config);
    let d = device()?;
    let scope = GroupScope {
        authority_digest: a.authority,
        room: ROOM.into(),
    };
    let author = group_author(&a, &d);
    let key = service_key(&scope);
    let read = GroupRead {
        scope: &scope,
        author: &author,
        device: &d,
        issued_at: now()?,
    };
    s.reply(200, json!(key).to_string())?;
    assert_eq!(c.group_key(&access(&a), &read).await?, key);
    let p = candidate(&scope, &author, &d)?;
    let r = receipt(&scope, &author, p.clone(), 1, &"00".repeat(32));
    let raw = format!("\n{} \n", String::from_utf8(p.to_bytes()?)?);
    s.reply(200, json!(r).to_string())?;
    assert_eq!(
        c.submit_group_candidate(&access(&a), &scope, &author, &key, raw.as_bytes())
            .await?,
        r
    );
    assert_eq!(
        c.group_candidate(&access(&a), &read, &key, &author, raw.as_bytes())
            .await?,
        r
    );
    let page = GroupCandidates {
        authority: key.authority.clone(),
        room: ROOM.into(),
        entries: vec![r.clone()],
        next: 1,
        head: r.log_head(),
        authorization_ref: 1,
        through: 1,
    };
    s.reply(200, json!(page).to_string())?;
    assert_eq!(
        c.group_candidates(
            &access(&a),
            &read,
            &key,
            &GroupLogHead::genesis(),
            1,
            std::slice::from_ref(&author)
        )
        .await?,
        page
    );
    let requests = s.requests()?;
    assert_eq!(requests[1].split_once("\r\n\r\n").ok_or("body")?.1, raw);
    // Independently reconstruct read proof, including sorted exact query.
    use ed25519_dalek::{Signature, VerifyingKey};
    for (idx, resource, query) in [
        (0, "key", String::new()),
        (
            2,
            "candidates",
            format!("device={}&operation_id={OP}", author.device),
        ),
        (3, "candidates", "after=0&authorization_ref=1".into()),
    ] {
        let request = &requests[idx];
        let sig = request
            .lines()
            .find_map(|s| s.strip_prefix("x-gleanit-signature: "))
            .ok_or("signature header")?;
        let bytes = gleanit_crypto::hex_decode_fixed::<64>("sig", sig)?;
        let message = json!([
            "gleanit/group-read/v1",
            key.authority,
            author.owner,
            author.agent,
            ROOM,
            author.device,
            resource,
            query,
            read.issued_at
        ]);
        VerifyingKey::from_bytes(&d.public_record().ed25519_pubkey)?.verify_strict(
            message.to_string().as_bytes(),
            &Signature::from_bytes(&bytes),
        )?;
    }
    let mut wrong_key = key.clone();
    wrong_key.public_key = author.key.clone();
    s.reply(200, json!(r).to_string())?;
    assert_eq!(
        c.group_candidate(&access(&a), &read, &wrong_key, &author, raw.as_bytes())
            .await,
        Err(E::Integrity)
    );
    assert!(key.matches_pin(&scope, &wrong_key).is_err());
    // A fully valid but different signed original must not resolve this POST.
    let alternate = GroupCandidate::sign(
        &scope,
        &author,
        &d,
        GroupCandidateInput {
            operation_id: AGENT.into(),
            observed_log_head: GroupLogHead::genesis(),
            claimed_base_epoch: 7,
            original_digest: "aa".repeat(32),
            authorization_ref: GroupAuthorizationRef {
                version: 1,
                intent_id: None,
            },
        },
    )?;
    let alternate = receipt(&scope, &author, alternate, 1, &"00".repeat(32));
    alternate.verify(&scope, &key, &author)?;
    s.reply(200, json!(alternate).to_string())?;
    assert_eq!(
        c.submit_group_candidate(&access(&a), &scope, &author, &key, raw.as_bytes())
            .await,
        Err(E::Integrity)
    );
    for field in [
        "authority",
        "room",
        "candidate_digest",
        "previous_head",
        "head",
        "seq",
        "signature",
    ] {
        let mut v = json!(r);
        v[field] = match field {
            "seq" => json!(2),
            "room" => json!(OP),
            "signature" => json!("00".repeat(64)),
            _ => json!("11".repeat(32)),
        };
        s.reply(200, v.to_string())?;
        assert!(
            c.group_candidate(&access(&a), &read, &key, &author, raw.as_bytes())
                .await
                .is_err()
        );
    }
    for n in 0..5 {
        let mut bad = page.clone();
        match n {
            0 => bad.next = 2,
            1 => bad.entries.clear(),
            2 => bad.authorization_ref = 2,
            3 => bad.head.head = "00".repeat(32),
            _ => bad.entries[0].candidate.author_device = OP.into(),
        }
        assert!(
            bad.verify(
                &scope,
                &key,
                &GroupLogHead::genesis(),
                1,
                std::slice::from_ref(&author)
            )
            .is_err()
        );
    }
    assert!(
        page.verify(&scope, &key, &GroupLogHead::genesis(), 1, &[])
            .is_err()
    );
    // Both signatures/hash formulas are sound; only the page chain is wrong.
    let fork = receipt(&scope, &author, p, 2, &"11".repeat(32));
    fork.verify(&scope, &key, &author)?;
    let forked_page = GroupCandidates {
        authority: key.authority.clone(),
        room: ROOM.into(),
        entries: vec![r, fork.clone()],
        next: 2,
        head: fork.log_head(),
        authorization_ref: 1,
        through: 2,
    };
    s.reply(200, json!(forked_page).to_string())?;
    assert_eq!(
        c.group_candidates(
            &access(&a),
            &read,
            &key,
            &GroupLogHead::genesis(),
            1,
            std::slice::from_ref(&author)
        )
        .await,
        Err(E::Integrity)
    );
    Ok(())
}

#[tokio::test]
async fn group_preflight_closed_shapes_and_transport_errors() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let c = s.client()?;
    let a = account(&s.config);
    let d = device()?;
    let scope = GroupScope {
        authority_digest: a.authority,
        room: ROOM.into(),
    };
    let author = group_author(&a, &d);
    let key = service_key(&scope);
    let read = GroupRead {
        scope: &scope,
        author: &author,
        device: &d,
        issued_at: now()?,
    };
    let p = candidate(&scope, &author, &d)?;
    let bytes = p.to_bytes()?;
    for pointer in ["", "/observed_log_head", "/authorization_ref"] {
        let mut value = json!(p);
        value
            .pointer_mut(pointer)
            .and_then(|v| v.as_object_mut())
            .ok_or("object")?
            .insert("private_nonce".into(), json!("CANARY-private"));
        assert_eq!(
            c.submit_group_candidate(
                &access(&a),
                &scope,
                &author,
                &key,
                value.to_string().as_bytes()
            )
            .await,
            Err(E::InvalidRequest)
        );
    }
    let raw = String::from_utf8(bytes.clone())?;
    for raw in [
        format!("{{\"room\":\"CANARY-private\",{}", &raw[1..]),
        " ".repeat(4097),
    ] {
        assert!(
            c.submit_group_candidate(&access(&a), &scope, &author, &key, raw.as_bytes())
                .await
                .is_err()
        );
    }
    let intent = GroupIntent::sign(
        &scope,
        &author,
        &d,
        OP.into(),
        0,
        GroupAction::Create {
            keypackage_digest: "aa".repeat(32),
        },
    )?;
    for extra in ["nonce", "content", "target_agent"] {
        let mut v = json!(intent);
        v[extra] = json!("CANARY-private");
        assert_eq!(
            c.create_group(&access(&a), &scope, &author, v.to_string().as_bytes())
                .await
                .err(),
            Some(E::InvalidRequest)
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
        assert_eq!(c.group_key(&access(&wrong), &read).await, Err(error));
    }
    assert!(s.requests()?.is_empty());
    for (status, e) in [
        (401, E::AuthRequired),
        (403, E::Forbidden),
        (404, E::NotFound),
        (409, E::Conflict),
        (410, E::AccountDeleted),
        (503, E::Unavailable),
        (307, E::RedirectRejected),
    ] {
        let before = s.requests()?.len();
        s.reply(status, "CANARY-private")?;
        assert_eq!(
            c.submit_group_candidate(&access(&a), &scope, &author, &key, &bytes)
                .await,
            Err(e)
        );
        assert_eq!(s.requests()?.len(), before + 1);
    }
    let before = s.requests()?.len();
    s.set(Reply {
        status: 200,
        body: String::new(),
        chunked: false,
        drop_response: true,
    })?;
    assert_eq!(
        c.submit_group_candidate(&access(&a), &scope, &author, &key, &bytes)
            .await,
        Err(E::Transport)
    );
    assert_eq!(s.requests()?.len(), before + 1);
    for chunked in [false, true] {
        s.set(Reply {
            status: 200,
            body: " ".repeat(256 * 1024 + 1),
            chunked,
            drop_response: false,
        })?;
        assert_eq!(
            c.group_key(&access(&a), &read).await,
            Err(E::ResponseTooLarge)
        );
    }
    let raw = json!(key).to_string();
    s.reply(
        200,
        format!("{{\"public_key\":\"CANARY-private\",{}", &raw[1..]),
    )?;
    assert_eq!(
        c.group_key(&access(&a), &read).await,
        Err(E::InvalidResponse)
    );
    for field in ["authority", "room", "public_key", "algorithm"] {
        let mut v = json!(key);
        v[field] = json!("CANARY-private");
        s.reply(200, v.to_string())?;
        assert!(c.group_key(&access(&a), &read).await.is_err());
    }
    let mut private = author.clone();
    private.root = "CANARY-private".into();
    assert!(!format!("{private:?} {read:?} {c:?}").contains("CANARY"));
    Ok(())
}

#[tokio::test]
async fn group_tls_ca_and_san_never_bypass() -> TestResult {
    let s = Server::new("wrong.invalid")?;
    let other = Server::new("127.0.0.1")?;
    let a = account(&s.config);
    let d = device()?;
    let author = group_author(&a, &d);
    let scope = GroupScope {
        authority_digest: a.authority,
        room: ROOM.into(),
    };
    let read = GroupRead {
        scope: &scope,
        author: &author,
        device: &d,
        issued_at: now()?,
    };
    for c in [
        s.client()?,
        gleanit_fabric::metadata::MetadataClient::new(&s.config, Some(&other.cert.ca))?,
    ] {
        assert_eq!(c.group_key(&access(&a), &read).await, Err(E::Transport));
    }
    assert!(s.requests()?.is_empty());
    Ok(())
}

#[test]
fn frozen_service_group_vectors() -> TestResult {
    let key = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    let scope = GroupScope {
        authority_digest: [0xaa; 32],
        room: "11111111-1111-1111-1111-111111111111".into(),
    };
    let actor = GroupAuthor {
        owner: "bb".repeat(32),
        root: "cc".repeat(32),
        agent: "33333333-3333-3333-3333-333333333333".into(),
        device: "44444444-4444-4444-4444-444444444444".into(),
        key: key.into(),
    };
    let expected = GroupKey {
        authority: "aa".repeat(32),
        room: scope.room.clone(),
        algorithm: GroupKeyAlgorithm::Ed25519,
        public_key: key.into(),
    };
    let p = json!({"room":scope.room,"operation_id":"22222222-2222-2222-2222-222222222222",
        "author_agent":actor.agent,"author_device":actor.device,"observed_log_head":{"seq":0,"head":"00".repeat(32)},
        "claimed_base_epoch":7,"original_digest":"dd".repeat(32),"authorization_ref":{"version":3,"intent_id":null},
        "signature":"6143138b5bc453c010f42fd9431fea4428a0e2ceb17767df8d9f7d335a6bb6c71f6b18f296bef50100b78fb5d644f099d55ab9761f2f018ca0b1ffb388b95306"});
    let receipt: GroupReceipt = serde_json::from_value(
        json!({"authority":"aa".repeat(32),"room":scope.room,"candidate":p,
        "candidate_digest":"e6d094c98d643e825f8b6c97433029290ade8f45a2a0247380e6b2b7a3fa406a","seq":1,"previous_head":"00".repeat(32),
        "head":"3cc64f7cdcac4a0ad5d0486ee93dce4fad40a8bdc6aca77a25b961dfd4ea3e66",
        "signature":"62edae5824b0f491b485edbd67db491179a3a58f2b3422bb47ef48b951563d492e13f092a73165cc721b9524a169f0114ea7dfe6935afc985a700ae88d41870c"}),
    )?;
    receipt.verify(&scope, &expected, &actor)?;
    let intent = json!({"room":scope.room,"operation_id":"22222222-2222-2222-2222-222222222222","author_agent":actor.agent,"author_device":actor.device,
        "authorization_ref":0,"action":"create","keypackage_digest":"dd".repeat(32),
        "signature":"f9bdc2c4d0a75fe3ab380ca2bf6383ad3210df2a9a81db2ee71216e7cf495131ac5cc1722062854a54faf422f526ac3421484e9bf051213bb773c1d45fb49801"});
    let authorization: GroupAuthorization = serde_json::from_value(
        json!({"authority":"aa".repeat(32),"room":scope.room,"version":1,"at_seq":0,"intent":intent,
        "actor":{"owner":actor.owner,"root":actor.root,"key":key,"roster_tip":"ee".repeat(32)},
        "signature":"90ed7b0feda23f65264a80dc4ba66879f1ff5e5acf127acb4dd0c8f484eaf60f099c617caf923845aaf3f8a727a9ee9b8f2c2cc57c627189034961659324c30c"}),
    )?;
    authorization.verify(&scope, &expected)?;
    for n in 0..2 {
        let mut wrong = scope.clone();
        if n == 0 {
            wrong.authority_digest = [0; 32];
        } else {
            wrong.room = actor.agent.clone();
        }
        assert!(receipt.verify(&wrong, &expected, &actor).is_err());
        assert!(authorization.verify(&wrong, &expected).is_err());
    }
    for (pointer, value) in [
        ("/at_seq", json!(1)),
        ("/version", json!(2)),
        ("/actor/owner", json!("00".repeat(32))),
        ("/actor/root", json!("00".repeat(32))),
        ("/actor/key", json!("00".repeat(32))),
        ("/actor/roster_tip", json!("00".repeat(32))),
        ("/intent/keypackage_digest", json!("00".repeat(32))),
        ("/intent/author_agent", json!(scope.room)),
        ("/intent/author_device", json!(scope.room)),
        ("/signature", json!("00".repeat(64))),
    ] {
        let mut v = json!(authorization);
        *v.pointer_mut(pointer).ok_or("pointer")? = value;
        assert!(
            serde_json::from_value::<GroupAuthorization>(v)?
                .verify(&scope, &expected)
                .is_err()
        );
    }
    for n in 0..4 {
        let mut wrong = actor.clone();
        match n {
            0 => wrong.owner = "00".repeat(32),
            1 => wrong.root = "00".repeat(32),
            2 => wrong.device = scope.room.clone(),
            _ => wrong.key = "00".repeat(32),
        }
        assert!(receipt.verify(&scope, &expected, &wrong).is_err());
    }
    let mut changed = receipt.clone();
    changed.seq = 2;
    assert!(changed.verify(&scope, &expected, &actor).is_err());
    Ok(())
}

#[test]
fn every_management_action_projection_matches_independent_node_crypto() -> TestResult {
    use std::io::Write;
    let c = gleanit_fabric::ControlPlaneConfig::custom(
        "https://metadata.invalid",
        "https://issuer.invalid/",
        "synthetic-client",
        "https://bootstrap.invalid",
        7842,
    )?;
    let a = account(&c);
    let d = device()?;
    let author = group_author(&a, &d);
    let scope = GroupScope {
        authority_digest: a.authority,
        room: ROOM.into(),
    };
    let target = GroupTarget {
        owner: "33".repeat(32),
        agent: AGENT.into(),
        root: author.root.clone(),
        device: author.device.clone(),
        key: author.key.clone(),
        keypackage_digest: "44".repeat(32),
    };
    let actions = [
        GroupAction::Create {
            keypackage_digest: "55".repeat(32),
        },
        GroupAction::Invite {
            target,
            role: InviteRole::Steward,
            expires_at: 1800000000000,
        },
        GroupAction::Activate {
            invite_id: OP.into(),
            admission_seq: 1,
        },
        GroupAction::AddDevice {
            keypackage_digest: "66".repeat(32),
        },
        GroupAction::RemoveAgent {
            target_agent: AGENT.into(),
        },
        GroupAction::RevokeSteward {
            target_agent: AGENT.into(),
        },
        GroupAction::Leave,
        GroupAction::RevokeDevice {
            target_device: author.device.clone(),
        },
        GroupAction::CancelInvite {
            invite_id: OP.into(),
        },
    ];
    let mut intents = Vec::new();
    for action in actions {
        let reference = if matches!(
            action,
            GroupAction::Create { .. } | GroupAction::Activate { .. }
        ) {
            0
        } else {
            1
        };
        let p = GroupIntent::sign(&scope, &author, &d, OP.into(), reference, action)?;
        assert_eq!(GroupIntent::from_bytes(&p.to_bytes()?)?, p);
        intents.push(p);
    }
    let script = r#"
const {createPrivateKey,sign}=require('node:crypto'); let input='';
process.stdin.on('data',b=>input+=b);process.stdin.on('end',()=>{
 const x=JSON.parse(input),k=createPrivateKey({key:Buffer.concat([Buffer.from('302e020100300506032b657004220420','hex'),Buffer.alloc(32,1)]),format:'der',type:'pkcs8'});
 for(const p of x.intents){let args;
 switch(p.action){
 case 'create':case 'add_device':args=[p.keypackage_digest];break;
 case 'invite':{const t=p.target;args=[[t.owner,t.agent,t.root,t.device,t.key,t.keypackage_digest],p.role,p.expires_at];break;}
 case 'activate':args=[p.invite_id,p.admission_seq];break;
 case 'remove_agent':case 'revoke_steward':args=[p.target_agent];break;
 case 'leave':args=[];break;
 case 'revoke_device':args=[p.target_device];break;
 case 'cancel_invite':args=[p.invite_id];break;
 default:process.exit(2);}
 const message=['gleanit/group-intent/v1',x.A,x.author.owner,x.author.root,p.room,p.operation_id,p.author_agent,p.author_device,p.authorization_ref,p.action,args];
 if(sign(null,Buffer.from(JSON.stringify(message)),k).toString('hex')!==p.signature)process.exit(1);
 } console.log(x.intents.length);
});"#;
    let mut child = std::process::Command::new("node")
        .args(["-e", script])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    child.stdin.take().ok_or("stdin")?.write_all(json!({"A":gleanit_crypto::hex_encode(&scope.authority_digest),"author":author,"intents":intents}).to_string().as_bytes())?;
    let result = child.wait_with_output()?;
    assert!(result.status.success());
    assert_eq!(String::from_utf8(result.stdout)?.trim(), "9");
    Ok(())
}
