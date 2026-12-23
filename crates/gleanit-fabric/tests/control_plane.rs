use gleanit_fabric::ControlPlaneConfig;
use gleanit_types::{AgentId, Result};

const ORIGIN: &str = "https://registry.example.test:8443";
const ISSUER: &str = "https://identity.example.test/tenant";
const CLIENT: &str = "synthetic-runtime";

fn stun(servers: &[&str]) -> Vec<String> {
    servers.iter().map(|s| (*s).to_owned()).collect()
}

fn custom() -> Result<ControlPlaneConfig> {
    ControlPlaneConfig::custom(ORIGIN, ISSUER, CLIENT, &stun(&["stun.example.test:3478"]))
}

#[test]
fn official_and_custom_use_the_same_configuration_contract() -> Result<()> {
    let official = ControlPlaneConfig::official();
    assert_eq!(
        official.control_origin(),
        "https://gleanit.plutokeating.beer"
    );
    assert_eq!(official.issuer(), "https://id.causally.xyz");
    assert_eq!(official.client_id(), "gleanit-runtime");
    // 官方部署不再有任何自建的引导或地址发现地址；清单第一项是 Cloudflare 的公共 STUN。
    assert_eq!(official.stun_servers()[0], "stun.cloudflare.com:3478");
    assert!(official.stun_servers().len() >= 2);
    assert_eq!(
        official,
        ControlPlaneConfig::custom(
            official.control_origin(),
            official.issuer(),
            official.client_id(),
            official.stun_servers(),
        )?
    );
    let config = custom()?;
    assert_eq!(config.control_origin(), ORIGIN);
    assert_eq!(config.issuer(), ISSUER);
    assert_eq!(config.client_id(), CLIENT);
    assert_eq!(config.stun_servers(), ["stun.example.test:3478"]);
    Ok(())
}

#[test]
fn stun_servers_are_ordered_optional_and_do_not_change_authority() -> Result<()> {
    let none = ControlPlaneConfig::custom(ORIGIN, ISSUER, CLIENT, &[])?;
    assert!(none.stun_servers().is_empty());
    let two = ControlPlaneConfig::custom(
        ORIGIN,
        ISSUER,
        CLIENT,
        &stun(&["B.example.test:19302", "198.51.100.7:3478"]),
    )?;
    // 顺序保留，主机名规范成小写。
    assert_eq!(
        two.stun_servers(),
        ["b.example.test:19302", "198.51.100.7:3478"]
    );
    assert_eq!(
        none.authority_binding_digest(),
        two.authority_binding_digest()
    );
    assert_eq!(
        custom()?.authority_binding_digest(),
        two.authority_binding_digest()
    );
    Ok(())
}

#[test]
fn stun_servers_reject_invalid_entries_without_fallback() {
    for server in [
        "",
        " ",
        "stun.example.test",
        "stun.example.test:",
        "stun.example.test:0",
        "stun.example.test:03478",
        "stun.example.test:65536",
        ":3478",
        "stun.example.test:3478/path",
        "user:synthetic-secret@stun.example.test:3478",
        "https://stun.example.test:3478",
        " stun.example.test:3478",
        "stun.example.test:3478\n",
        "-stun.example.test:3478",
        "stun.example.test.:3478",
        "[2001:db8::1]:3478",
    ] {
        let result = ControlPlaneConfig::custom(ORIGIN, ISSUER, CLIENT, &stun(&[server]));
        assert!(result.is_err(), "accepted invalid STUN server {server:?}");
        if let Err(error) = result {
            assert!(!error.to_string().contains("synthetic-secret"));
        }
    }
    // 重复条目（含仅大小写不同）与超出上限都被拒。
    let dup = stun(&["stun.example.test:3478", "STUN.example.test:3478"]);
    assert!(ControlPlaneConfig::custom(ORIGIN, ISSUER, CLIENT, &dup).is_err());
    let many = (0..9)
        .map(|i| format!("stun{i}.example.test:3478"))
        .collect::<Vec<_>>();
    assert!(ControlPlaneConfig::custom(ORIGIN, ISSUER, CLIENT, &many).is_err());
}

#[test]
fn custom_preserves_exact_issuer_slash_and_official_binding() -> Result<()> {
    let official = ControlPlaneConfig::official();
    let config = |issuer| {
        ControlPlaneConfig::custom(
            official.control_origin(),
            issuer,
            official.client_id(),
            official.stun_servers(),
        )
    };
    let slash = config("https://id.causally.xyz/")?;
    let no_slash = config("https://id.causally.xyz")?;
    assert_eq!(slash.issuer(), "https://id.causally.xyz/");
    assert_eq!(no_slash.issuer(), "https://id.causally.xyz");
    assert_eq!(
        official.authority_binding_digest(),
        no_slash.authority_binding_digest()
    );
    assert_ne!(
        slash.authority_binding_digest(),
        no_slash.authority_binding_digest()
    );
    Ok(())
}

#[test]
fn registry_urls_derive_only_from_the_selected_origin() -> Result<()> {
    let agent = AgentId::new_v4();
    assert_eq!(
        custom()?.registry_agent_url(agent),
        format!("{ORIGIN}/api/agents/{agent}")
    );
    assert_eq!(
        ControlPlaneConfig::official().registry_agent_url(agent),
        format!("https://gleanit.plutokeating.beer/api/agents/{agent}")
    );
    let slash = ControlPlaneConfig::custom(&format!("{ORIGIN}/"), ISSUER, CLIENT, &[])?;
    assert_eq!(
        slash.registry_agent_url(agent),
        custom()?.registry_agent_url(agent)
    );
    assert_eq!(
        slash.authority_binding_digest(),
        custom()?.authority_binding_digest()
    );
    Ok(())
}

#[test]
fn rejects_invalid_or_ambiguous_origins_without_echoing_input() {
    for origin in [
        "",
        " ",
        "http://registry.example.test",
        "https:///registry.example.test",
        "registry.example.test",
        "https://",
        "https://registry.example.test/api",
        "https://registry.example.test/../",
        "https://registry.example.test/%2e",
        "https://registry.example.test?",
        "https://registry.example.test#",
        "https://synthetic-secret@registry.example.test",
        "https://@registry.example.test",
        "https://registry.example.test:0",
        " https://registry.example.test",
        "https://registry.example.test\n",
        "https://registry.example.test\\",
    ] {
        let result = ControlPlaneConfig::custom(origin, ISSUER, CLIENT, &[]);
        assert!(result.is_err(), "accepted invalid origin");
        if let Err(error) = result {
            assert!(!error.to_string().contains("synthetic-secret"));
        }
    }
}

#[test]
fn rejects_invalid_issuer_and_client_without_fallback() {
    for url in [
        "",
        "http://example.test",
        "https://",
        "https:///example.test",
        "https://user:synthetic-secret@example.test",
        "https://@example.test",
        "https://example.test?query",
        "https://example.test#fragment",
        "https://example.test:0",
        "https://example.test\n",
        "https://example.test/a/../b",
    ] {
        assert!(ControlPlaneConfig::custom(ORIGIN, url, CLIENT, &[]).is_err());
    }
    for client in ["", " ", " padded", "padded ", "client\n", "client\0id"] {
        assert!(ControlPlaneConfig::custom(ORIGIN, ISSUER, client, &[]).is_err());
    }
}

#[test]
fn binding_is_stable_and_separates_each_authority_component() -> Result<()> {
    let config = custom()?;
    let digest = config.authority_binding_digest();
    // Independent hashlib/struct vector pins the public binding encoding.
    assert_eq!(
        gleanit_crypto::hex_encode(&digest),
        "276c86ce3dae4a0578294383660a31de71ddb9cf713a3ded4520b1c4b35cd2b7"
    );
    assert_eq!(digest, custom()?.authority_binding_digest());
    assert_eq!(digest, config.clone().authority_binding_digest());
    for (origin, issuer, client) in [
        ("https://other.example.test", ISSUER, CLIENT),
        (ORIGIN, "https://other-identity.example.test/tenant", CLIENT),
        (ORIGIN, "https://identity.example.test/other", CLIENT),
        (ORIGIN, "https://identity.example.test/tenant/", CLIENT),
        (ORIGIN, ISSUER, "other-client"),
    ] {
        assert_ne!(
            digest,
            ControlPlaneConfig::custom(origin, issuer, client, &[])?.authority_binding_digest()
        );
    }
    // An issuer's trailing slash is part of its exact OIDC identity, even at root.
    let no_slash =
        ControlPlaneConfig::custom(ORIGIN, "https://identity.example.test", CLIENT, &[])?;
    let slash = ControlPlaneConfig::custom(ORIGIN, "https://identity.example.test/", CLIENT, &[])?;
    assert_eq!(no_slash.issuer(), "https://identity.example.test");
    assert_eq!(slash.issuer(), "https://identity.example.test/");
    assert_ne!(
        no_slash.authority_binding_digest(),
        slash.authority_binding_digest()
    );
    // Length prefixes prevent shifting bytes between issuer and client ID.
    assert_ne!(
        ControlPlaneConfig::custom(ORIGIN, "https://identity.example.test/a", "bc", &[],)?
            .authority_binding_digest(),
        ControlPlaneConfig::custom(ORIGIN, "https://identity.example.test/ab", "c", &[],)?
            .authority_binding_digest()
    );
    Ok(())
}
