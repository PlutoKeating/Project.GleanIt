#![forbid(unsafe_code)]

//! 抹除量得准不准。封存句（`spec/vectors/redaction_sealed_v1.json`）在改规则之前写好，这里只报总数。

use std::error::Error;

use gleanit_redact::Redactor;
use gleanit_sense::{Names, terms_in};
use serde::Deserialize;

#[derive(Deserialize)]
struct Sentence {
    text: String,
    hide: Vec<String>,
    #[serde(default)]
    ok: Vec<String>,
}

#[derive(Default, Debug)]
struct Count {
    sentences: usize,
    items: usize,
    missed: usize,
    overdone: usize,
}

fn measure(names: Option<&Names>, sentences: &[Sentence], show: bool) -> Count {
    let mut count = Count::default();
    for Sentence { text, hide, ok } in sentences {
        let mut redactor = Redactor::default();
        redactor.learn([text.as_str()]);
        if let Some(names) = names {
            redactor.add_finds(terms_in(names, [text.as_str()]));
        }
        let sent = redactor.redact(text);
        let table = redactor.table();
        let mut fine: Vec<&String> = hide.iter().chain(ok).collect();
        fine.sort_by_key(|word| std::cmp::Reverse(word.len()));
        let missed: Vec<&String> = hide.iter().filter(|word| sent.contains(*word)).collect();
        let overdone: Vec<&String> = table
            .values
            .values()
            .chain(table.secrets.values())
            .filter(|taken| {
                let mut rest = (*taken).clone();
                if fine.iter().any(|word| word.contains(taken.as_str())) {
                    return false;
                }
                for word in &fine {
                    rest = rest.replace(word.as_str(), "");
                }
                rest.chars().filter(|c| c.is_alphanumeric()).count() > 2
            })
            .collect();
        if show && !(missed.is_empty() && overdone.is_empty()) {
            println!("漏 {missed:?} 误 {overdone:?} | {sent}");
        }
        count.sentences += 1;
        count.items += hide.len();
        count.missed += missed.len();
        count.overdone += usize::from(!overdone.is_empty());
    }
    count
}

type Groups = Vec<(String, Vec<Sentence>)>;

fn groups(raw: &str) -> Result<Groups, Box<dyn Error>> {
    let all: serde_json::Map<String, serde_json::Value> = serde_json::from_str(raw)?;
    all.into_iter()
        .filter(|(_, group)| group.is_array())
        .map(|(name, group)| Ok((name, serde_json::from_value(group)?)))
        .collect()
}

/// 开发句逐句看：`HIDDEN_DEV=文件 cargo test --release -p gleanit-sense --test hidden -- --ignored --nocapture`
#[test]
#[ignore = "改规则时用"]
fn on_development_sentences() -> Result<(), Box<dyn Error>> {
    let names = Names::load().ok_or("模型装不起来")?;
    for (name, sentences) in groups(&std::fs::read_to_string(std::env::var("HIDDEN_DEV")?)?)? {
        println!("== {name} 只用规则 {:?}", measure(None, &sentences, false));
        println!(
            "== {name} 加上模型 {:?}",
            measure(Some(&names), &sentences, true)
        );
    }
    Ok(())
}

#[test]
fn on_the_sealed_sentences() -> Result<(), Box<dyn Error>> {
    let names = Names::load().ok_or("模型装不起来")?;
    for (name, sentences) in groups(include_str!(
        "../../../spec/vectors/redaction_sealed_v1.json"
    ))? {
        let before = measure(None, &sentences, false);
        let after = measure(Some(&names), &sentences, false);
        println!("{name} 只用规则 {before:?}\n{name} 加上模型 {after:?}");
    }
    Ok(())
}
