#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

//! 托盘公开文字与内部标识统一为 GleanIt。

use gleanit_tray::model::status_text;

#[test]
fn status_and_platform_surfaces_use_the_public_name() {
    for text in [status_text(true), status_text(false)] {
        assert!(text.contains("GleanIt"), "{text}");
        assert!(!text.contains("Quetzalcoatl"), "{text}");
    }
    for source in [
        include_str!("../src/linux.rs"),
        include_str!("../src/windows.rs"),
        include_str!("../src/main.rs"),
    ] {
        assert!(source.contains("GleanIt"));
        assert!(!source.contains("Quetzalcoatl"));
    }
}
