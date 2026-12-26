//! 一致性向量：`spec/vectors/redaction_v1.json`。

use gleanit_redact::{Redactor, Table, Term, call, without_placeholders};
use serde::Deserialize;

#[derive(Deserialize)]
struct Vectors {
    cases: Vec<Case>,
    restore: Vec<Restore>,
    secrets: Vec<Restore>,
    table: Vec<TableCase>,
    digits: Vec<Digits>,
}

#[derive(Deserialize)]
struct TableCase {
    id: String,
    terms: Vec<Term>,
    input: String,
    table: Table,
    then_input: String,
    then_redacted: String,
}

#[derive(Deserialize)]
struct Digits {
    id: String,
    input: String,
    without_placeholders: String,
    numbers: Vec<String>,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    terms: Vec<Term>,
    input: String,
    redacted: String,
    restored: Option<String>,
    /// 把输入与期望各重复这么多遍；省得在向量里写十万字。
    #[serde(default = "once")]
    repeat: usize,
}

fn once() -> usize {
    1
}

#[derive(Deserialize)]
struct Restore {
    id: String,
    terms: Vec<Term>,
    input: String,
    answer: String,
    restored: String,
    restored_with_secrets: Option<String>,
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
        let redacted = redactor.redact(&case.input.repeat(case.repeat));
        assert!(redacted == case.redacted.repeat(case.repeat), "{}", case.id);
        let expected = case.restored.as_ref().unwrap_or(&case.input);
        assert!(
            redactor.restore(&redacted) == expected.repeat(case.repeat),
            "{}",
            case.id
        );
    }
    for case in vectors.restore.into_iter().chain(vectors.secrets) {
        let mut redactor = Redactor::new(case.terms);
        let _ = redactor.redact(&case.input);
        assert_eq!(redactor.restore(&case.answer), case.restored, "{}", case.id);
        if let Some(expected) = case.restored_with_secrets {
            assert_eq!(
                redactor.restore_with_secrets(&case.answer),
                expected,
                "{}",
                case.id
            );
        }
    }
    for case in vectors.table {
        let mut redactor = Redactor::new(case.terms);
        let _ = redactor.redact(&case.input);
        assert_eq!(redactor.table(), case.table, "{}", case.id);
        let mut elsewhere = Redactor::resume([], case.table);
        assert_eq!(
            elsewhere.redact(&case.then_input),
            case.then_redacted,
            "{}",
            case.id
        );
    }
    for case in vectors.digits {
        let plain = without_placeholders(&case.input);
        assert_eq!(plain, case.without_placeholders, "{}", case.id);
        let numbers: Vec<&str> = plain
            .split(|c: char| !c.is_ascii_digit())
            .filter(|part| !part.is_empty())
            .collect();
        assert_eq!(numbers, case.numbers, "{}", case.id);
    }
    Ok(())
}

#[test]
fn json_in_json_out_never_echoes_content_on_error() -> Result<(), Box<dyn std::error::Error>> {
    let sent: serde_json::Value = serde_json::from_str(&call(
        r#"{"op":"redact","terms":[{"kind":"NAME","text":"林晚"}],"texts":["林晚的 wifi 密码是 sunny-day-2026"]}"#,
    ))?;
    assert_eq!(sent["texts"][0], "⟦NAME_1⟧的 wifi 密码是 ⟦SECRET_1⟧");
    let back = |secrets: bool| {
        call(
            &serde_json::json!({"op": "restore", "texts": sent["texts"], "table": sent["table"], "secrets": secrets})
                .to_string(),
        )
    };
    assert!(!back(false).contains("sunny-day-2026"));
    assert!(back(true).contains("林晚的 wifi 密码是 sunny-day-2026"));
    assert_eq!(
        call(r#"{"op":"redact","texts":"林晚"}"#),
        r#"{"error":"bad_request"}"#
    );
    let newer = r#"{"op":"restore","texts":[],"table":{"v":"x","values":{},"secrets":{}}}"#;
    assert_eq!(call(newer), r#"{"error":"unsupported_table"}"#);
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

/// 十万字一段要跑多久：`cargo test --release -p gleanit-redact -- --ignored --nocapture`。
#[test]
#[ignore = "量用时"]
fn a_long_recording_is_quick() -> Result<(), Box<dyn std::error::Error>> {
    for case in vectors()?.cases.into_iter().filter(|case| case.repeat > 1) {
        let text = case.input.repeat(case.repeat);
        for round in 0..3 {
            let started = std::time::Instant::now();
            let mut redactor = Redactor::new(case.terms.clone());
            let redacted = redactor.redact(&text);
            let spent = started.elapsed();
            let _ = redactor.restore(&redacted);
            println!(
                "{} 第 {round} 遍：{} 字，抹 {spent:?}，抹加还原 {:?}",
                case.id,
                text.chars().count(),
                started.elapsed()
            );
        }
    }
    Ok(())
}
