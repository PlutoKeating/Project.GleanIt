//! 一致性向量：`spec/vectors/redaction_v1.json`。

use gleanit_redact::{Redactor, Term};
use serde::Deserialize;

#[derive(Deserialize)]
struct Vectors {
    cases: Vec<Case>,
    restore: Vec<Restore>,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    terms: Vec<Term>,
    input: String,
    redacted: String,
    restored: Option<String>,
}

#[derive(Deserialize)]
struct Restore {
    id: String,
    terms: Vec<Term>,
    input: String,
    answer: String,
    restored: String,
}

fn vectors() -> Result<Vectors, serde_json::Error> {
    serde_json::from_str(include_str!("../../../spec/vectors/redaction_v1.json"))
}

#[test]
fn every_vector_is_redacted_and_restored_exactly() -> Result<(), Box<dyn std::error::Error>> {
    let vectors = vectors()?;
    assert!(vectors.cases.len() >= 20);
    for case in vectors.cases {
        let mut redactor = Redactor::new(case.terms);
        let redacted = redactor.redact(&case.input);
        assert_eq!(redacted, case.redacted, "{}", case.id);
        let expected = case.restored.as_ref().unwrap_or(&case.input);
        assert_eq!(&redactor.restore(&redacted), expected, "{}", case.id);
    }
    for case in vectors.restore {
        let mut redactor = Redactor::new(case.terms);
        let _ = redactor.redact(&case.input);
        assert_eq!(redactor.restore(&case.answer), case.restored, "{}", case.id);
    }
    Ok(())
}

#[test]
fn one_round_trip_shares_one_table() {
    let mut redactor = Redactor::new([Term::name("林晚")]);
    let first = redactor.redact("林晚的邮箱是 lin@example.com");
    let second = redactor.redact("问 lin@example.com 和林晚");
    assert_eq!(first, "⟦NAME_1⟧的邮箱是 ⟦EMAIL_1⟧");
    assert_eq!(second, "问 ⟦EMAIL_1⟧ 和⟦NAME_1⟧");
    assert_eq!(redactor.counts().values().sum::<usize>(), 2);
}
