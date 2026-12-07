use super::*;

#[test]
fn wire_limits_and_exact_reference_shape_are_enforced() {
    let request = IngressRequest {
        scope: IngressScope {
            authority: [1; 32],
            owner: [2; 32],
            agent_id: AgentId::new_v4(),
            root_verifying_key: [3; 32],
        },
        source_id: "ab".repeat(32),
        checkpoint: CheckpointRef {
            run_id: 1,
            seq: 1,
            commitment: "cd".repeat(32),
        },
        part: IngressPart::Manifest,
    };
    assert!(request.validate().is_ok());
    assert_eq!(MAX_PAGE_ITEMS, 128);
    for limit in [0, MAX_PAGE_ITEMS + 1] {
        let mut changed = request.clone();
        changed.part = IngressPart::Page { after: None, limit };
        assert!(changed.validate().is_err());
    }
    for cursor in [String::new(), "x".repeat(1025), "line\nkey".into()] {
        let mut changed = request.clone();
        changed.part = IngressPart::Page {
            after: Some(cursor),
            limit: 1,
        };
        assert!(changed.validate().is_err());
    }
    for seq in [0, 1 << 53] {
        let mut changed = request.clone();
        changed.checkpoint.seq = seq;
        assert!(changed.validate().is_err());
    }
    let mut changed = request.clone();
    changed.source_id = "../../private_blobs".into();
    assert!(changed.validate().is_err());
    let mut reply = IngressReply {
        bytes: vec![7; MAX_MANIFEST_BYTES],
        last_key: None,
        done: true,
    };
    assert!(reply.validate(&request).is_ok());
    reply.bytes.push(7);
    assert!(reply.validate(&request).is_err());
}
