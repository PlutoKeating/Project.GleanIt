#![forbid(unsafe_code)]

#[test]
fn official_bootstrap_uses_the_deployed_single_level_hostname() {
    assert_eq!(
        gleanit_daemon::OFFICIAL_HUB_URL,
        "https://gleanit-hub.plutokeating.beer"
    );
}
