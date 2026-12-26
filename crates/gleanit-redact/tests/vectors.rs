//! 一致性向量：`spec/vectors/redaction_v1.json`。

use std::collections::BTreeMap;

use gleanit_redact::{
    Redactor, Table, Term, call, has_placeholder, name_at_start, without_placeholders,
};
use serde::Deserialize;

#[derive(Deserialize)]
struct Vectors {
    cases: Vec<Case>,
    restore: Vec<Restore>,
    secrets: Vec<Restore>,
    table: Vec<TableCase>,
    digits: Vec<Digits>,
    leftover: Vec<Leftover>,
}

#[derive(Deserialize)]
struct Leftover {
    input: String,
    has_placeholder: bool,
}

#[derive(Deserialize)]
struct Corpus {
    measured: BTreeMap<String, Measured>,
    #[serde(flatten)]
    groups: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Default, PartialEq, Eq, Deserialize)]
struct Measured {
    sentences: usize,
    items: usize,
    missed: usize,
    overdone: usize,
}

#[derive(Deserialize)]
struct Sentence {
    text: String,
    hide: Vec<String>,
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
    for case in vectors.leftover {
        assert_eq!(
            has_placeholder(&case.input),
            case.has_placeholder,
            "{}",
            case.input
        );
    }
    Ok(())
}

/// 固定语料里漏了几项、误抹了几句，要与写下的数字一致：变好变坏都看得见。
#[test]
fn the_corpus_misses_and_oversteps_exactly_as_recorded() -> Result<(), Box<dyn std::error::Error>> {
    let mut corpus: Corpus = serde_json::from_str(include_str!(
        "../../../spec/vectors/redaction_corpus_v1.json"
    ))?;
    assert_eq!(corpus.measured.len(), 4);
    for (name, expected) in &corpus.measured {
        let sentences: Vec<Sentence> =
            serde_json::from_value(corpus.groups.remove(name).ok_or("语料少了一组")?)?;
        let mut result = Measured::default();
        for Sentence { text, hide } in sentences {
            let mut redactor = Redactor::default();
            let redacted = redactor.redact(&text);
            let table = redactor.table();
            let taken: Vec<&String> = table
                .values
                .values()
                .chain(table.secrets.values())
                .collect();
            result.sentences += 1;
            result.items += hide.len();
            result.missed += hide
                .iter()
                .filter(|h| {
                    redacted.contains(h.as_str()) || !taken.iter().any(|t| t.contains(h.as_str()))
                })
                .count();
            result.overdone += usize::from(
                taken
                    .iter()
                    .any(|t| !hide.iter().any(|h| h.contains(t.as_str()))),
            );
        }
        assert_eq!(&result, expected, "{name}");
    }
    Ok(())
}

/// 名字在后一段才自我介绍，前一段也要抹掉。
#[test]
fn a_name_told_later_is_hidden_everywhere() -> Result<(), Box<dyn std::error::Error>> {
    let texts = ["沈书宁上次说过", "我是沈书宁，你好"];
    let mut redactor = Redactor::default();
    redactor.learn(texts);
    assert_eq!(redactor.redact(texts[0]), "⟦NAME_1⟧上次说过");
    let answer: serde_json::Value = serde_json::from_str(&call(
        &serde_json::json!({"op": "redact", "texts": texts}).to_string(),
    ))?;
    assert_eq!(answer["texts"][0], "⟦NAME_1⟧上次说过");
    Ok(())
}

#[test]
fn a_name_ends_where_it_ends() {
    for (text, name) in [
        ("沈书宁，做设计", Some("沈书宁")),
        ("沈书宁明天到", Some("沈书宁")),
        ("张和平的女儿", Some("张和平")),
        ("阿卜杜·热合曼，来自喀什", Some("阿卜杜·热合曼")),
        ("Clara Whitfield and she bakes", Some("Clara Whitfield")),
        ("外卖来的", None),
        ("not important", None),
    ] {
        assert_eq!(name_at_start(text), name, "{text}");
    }
}

/// 旧占位的编号不会落在新表里。
#[test]
fn numbering_can_start_later() {
    let mut redactor = Redactor::starting_after(400);
    assert_eq!(redactor.redact("打 13812345678"), "打 ⟦PHONE_401⟧");
    assert_eq!(
        redactor.restore("⟦PHONE_401⟧ ⟦PHONE_1⟧"),
        "13812345678 ⟦PHONE_1⟧"
    );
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
