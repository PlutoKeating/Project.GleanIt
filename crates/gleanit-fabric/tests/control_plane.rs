use gleanit_fabric::ControlPlaneConfig;
use gleanit_types::{AgentId, Result};

const ORIGIN: &str = "https://registry.example.test:8443";
const ISSUER: &str = "https://identity.example.test/tenant";
const CLIENT: &str = "synthetic-runtime";
const BOOTSTRAP: &str = "https://bootstrap.example.test:9443/relay";

fn custom() -> Result<ControlPlaneConfig> {
    ControlPlaneConfig::custom(ORIGIN, ISSUER, CLIENT, BOOTSTRAP, 7843)
}

#[test]
fn official_and_custom_use_the_same_configuration_contract() -> Result<()> {
    let official = ControlPlaneConfig::official();
    assert_eq!(
        official.control_origin(),
        "https://gleanit.plutokeating.beer"
    );
    assert_eq!(official.issuer(), "https://id.causally.xyz/");
    assert_eq!(official.client_id(), "gleanit-runtime");
    assert_eq!(
        official.bootstrap_url(),
        "https://gleanit-hub.plutokeating.beer"
    );
    assert_eq!(official.qad_port(), 7842);
    assert_eq!(official.qad_url(), "https://gleanit-qad.plutokeating.beer");
    assert_eq!(
        official,
        ControlPlaneConfig::custom(
            official.control_origin(),
            official.issuer(),
            official.client_id(),
            official.bootstrap_url(),
            official.qad_port(),
        )?
        .with_qad_url(official.qad_url())?
    );
    let config = custom()?;
    assert_eq!(config.control_origin(), ORIGIN);
    assert_eq!(config.issuer(), ISSUER);
    assert_eq!(config.client_id(), CLIENT);
    assert_eq!(config.bootstrap_url(), BOOTSTRAP);
    assert_eq!(config.qad_port(), 7843);
    Ok(())
}

#[test]
fn custom_qad_defaults_to_the_bootstrap_origin() -> Result<()> {
    for (bootstrap, qad) in [
        (
            "https://bootstrap.example.test",
            "https://bootstrap.example.test",
        ),
        (
            "https://bootstrap.example.test/",
            "https://bootstrap.example.test",
        ),
        (BOOTSTRAP, "https://bootstrap.example.test:9443"),
    ] {
        let config = ControlPlaneConfig::custom(ORIGIN, ISSUER, CLIENT, bootstrap, 7843)?;
        assert_eq!(config.bootstrap_url(), bootstrap);
        assert_eq!(config.qad_url(), qad);
        assert_eq!(config.qad_port(), 7843);
    }
    Ok(())
}

#[test]
fn qad_can_use_an_independent_origin_without_changing_authority() -> Result<()> {
    let original = custom()?;
    let updated = original
        .clone()
        .with_qad_url("https://qad.example.test:9444/")?;
    assert_eq!(updated.qad_url(), "https://qad.example.test:9444");
    assert_eq!(updated.bootstrap_url(), original.bootstrap_url());
    assert_eq!(updated.qad_port(), original.qad_port());
    assert_eq!(updated.control_origin(), original.control_origin());
    assert_eq!(updated.issuer(), original.issuer());
    assert_eq!(updated.client_id(), original.client_id());
    assert_eq!(
        updated.authority_binding_digest(),
        original.authority_binding_digest()
    );
    Ok(())
}

#[test]
fn qad_rejects_invalid_or_non_origin_urls_without_fallback() -> Result<()> {
    let config = custom()?;
    for url in [
        "",
        " ",
        "http://qad.example.test",
        "qad.example.test",
        "https://",
        "https:///qad.example.test",
        "https://qad.example.test/relay",
        "https://qad.example.test/../",
        "https://qad.example.test/%2e",
        "https://qad.example.test?",
        "https://qad.example.test#",
        "https://user:synthetic-secret@qad.example.test",
        "https://@qad.example.test",
        "https://qad.example.test:0",
        " https://qad.example.test",
        "https://qad.example.test\n",
        "https://qad.example.test\\",
    ] {
        let result = config.clone().with_qad_url(url);
        assert!(result.is_err(), "accepted invalid QAD URL");
        if let Err(error) = result {
            assert!(!error.to_string().contains("synthetic-secret"));
        }
    }
    Ok(())
}

#[test]
fn custom_preserves_exact_issuer_slash_and_official_binding() -> Result<()> {
    let official = ControlPlaneConfig::official();
    let config = |issuer| {
        ControlPlaneConfig::custom(
            official.control_origin(),
            issuer,
            official.client_id(),
            official.bootstrap_url(),
            official.qad_port(),
        )
    };
    let slash = config("https://id.causally.xyz/")?;
    let no_slash = config("https://id.causally.xyz")?;
    assert_eq!(slash.issuer(), "https://id.causally.xyz/");
    assert_eq!(no_slash.issuer(), "https://id.causally.xyz");
    assert_eq!(
        official.authority_binding_digest(),
        slash.authority_binding_digest()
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
    let slash = ControlPlaneConfig::custom(&format!("{ORIGIN}/"), ISSUER, CLIENT, BOOTSTRAP, 7843)?;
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
        let result = ControlPlaneConfig::custom(origin, ISSUER, CLIENT, BOOTSTRAP, 7842);
        assert!(result.is_err(), "accepted invalid origin");
        if let Err(error) = result {
            assert!(!error.to_string().contains("synthetic-secret"));
        }
    }
}

#[test]
fn rejects_invalid_issuer_bootstrap_client_and_qad_without_fallback() {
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
        assert!(ControlPlaneConfig::custom(ORIGIN, url, CLIENT, BOOTSTRAP, 7842).is_err());
        assert!(ControlPlaneConfig::custom(ORIGIN, ISSUER, CLIENT, url, 7842).is_err());
    }
    for client in ["", " ", " padded", "padded ", "client\n", "client\0id"] {
        assert!(ControlPlaneConfig::custom(ORIGIN, ISSUER, client, BOOTSTRAP, 7842).is_err());
    }
    assert!(ControlPlaneConfig::custom(ORIGIN, ISSUER, CLIENT, BOOTSTRAP, 0).is_err());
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
            ControlPlaneConfig::custom(origin, issuer, client, BOOTSTRAP, 7843)?
                .authority_binding_digest()
        );
    }
    // Bootstrap movement does not change the credential/pin authority.
    assert_eq!(
        digest,
        ControlPlaneConfig::custom(
            ORIGIN,
            ISSUER,
            CLIENT,
            "https://other-bootstrap.example.test",
            9999
        )?
        .authority_binding_digest()
    );
    // An issuer's trailing slash is part of its exact OIDC identity, even at root.
    let no_slash = ControlPlaneConfig::custom(
        ORIGIN,
        "https://identity.example.test",
        CLIENT,
        BOOTSTRAP,
        7843,
    )?;
    let slash = ControlPlaneConfig::custom(
        ORIGIN,
        "https://identity.example.test/",
        CLIENT,
        BOOTSTRAP,
        7843,
    )?;
    assert_eq!(no_slash.issuer(), "https://identity.example.test");
    assert_eq!(slash.issuer(), "https://identity.example.test/");
    assert_ne!(
        no_slash.authority_binding_digest(),
        slash.authority_binding_digest()
    );
    // Length prefixes prevent shifting bytes between issuer and client ID.
    assert_ne!(
        ControlPlaneConfig::custom(
            ORIGIN,
            "https://identity.example.test/a",
            "bc",
            BOOTSTRAP,
            7843
        )?
        .authority_binding_digest(),
        ControlPlaneConfig::custom(
            ORIGIN,
            "https://identity.example.test/ab",
            "c",
            BOOTSTRAP,
            7843
        )?
        .authority_binding_digest()
    );
    Ok(())
}
