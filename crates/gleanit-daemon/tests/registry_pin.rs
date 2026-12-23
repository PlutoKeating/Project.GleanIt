use gleanit_crypto::roster::Checkpoint;
use gleanit_daemon::registry_pins::LocalPins;
use gleanit_fabric::registry_witness::RegistryPinStore;
use gleanit_types::AgentId;

#[test]
fn independent_pin_and_monotonic_floor_survive_reopen() -> Result<(), Box<dyn std::error::Error>> {
    let a = AgentId::new_v4();
    let home = std::env::temp_dir().join(format!("registry-pin-{a}"));
    let pins = LocalPins::at(&home);
    let sub = [7; 32];
    let root = [8; 32];
    let zero = Checkpoint::default();
    assert!(pins.load(&sub, a).is_err());
    pins.confirm(&sub, a, &root, &zero)?;
    assert!(pins.confirm(&sub, a, &[9; 32], &zero).is_err());
    assert!(pins.load(&[6; 32], a).is_err());
    assert!(pins.load(&sub, AgentId::new_v4()).is_err());
    let first = Checkpoint {
        height: 1,
        tip: "ab".repeat(32),
    };
    let fork = Checkpoint {
        height: 1,
        tip: "cd".repeat(32),
    };
    pins.advance(&sub, a, &root, &zero, &first)?;
    let reopened = LocalPins::at(&home);
    assert!(reopened.advance(&sub, a, &root, &first, &fork).is_err());
    assert!(reopened.advance(&sub, a, &root, &first, &zero).is_err());
    assert!(reopened.advance(&sub, a, &root, &zero, &fork).is_err());
    assert_eq!(reopened.load(&sub, a)?, (root, first));
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn sqlite_height_boundary_rejects_overflow_and_negative_rows()
-> Result<(), Box<dyn std::error::Error>> {
    let agent = AgentId::new_v4();
    let home = std::env::temp_dir().join(format!("registry-height-{agent}"));
    let pins = LocalPins::at(&home);
    let sub = [7; 32];
    let root = [8; 32];
    let max = Checkpoint {
        height: u64::try_from(i64::MAX)?,
        tip: "ab".repeat(32),
    };
    let overflow = Checkpoint {
        height: max.height + 1,
        tip: "cd".repeat(32),
    };
    assert!(pins.confirm(&sub, agent, &root, &overflow).is_err());
    pins.confirm(&sub, agent, &root, &Checkpoint::default())?;
    pins.advance(&sub, agent, &root, &Checkpoint::default(), &max)?;
    assert!(pins.advance(&sub, agent, &root, &max, &overflow).is_err());
    assert_eq!(pins.load(&sub, agent)?, (root, max));
    let db = rusqlite::Connection::open(home.join("fabric/registry-trust.sqlite3"))?;
    assert_eq!(db.execute("UPDATE pins SET height = -1", [])?, 1);
    assert!(pins.load(&sub, agent).is_err());
    drop(db);
    std::fs::remove_dir_all(home)?;
    Ok(())
}
