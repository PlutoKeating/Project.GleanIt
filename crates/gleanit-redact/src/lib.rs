//! 先抹掉本人，再送去想。
//!
//! 任何内容离开本机、送往云端模型之前，先把认得出本人的部分换成占位（`⟦PHONE_1⟧`），
//! 模型的回答回来后再按对照表还原。凭据（`SECRET`）在对照表里单列一栏，默认不还原；
//! 替用户保管内容的产品，在本人自己的设备上可以选择还原。
//!
//! 规则与次序由 `spec/redaction.md` 规定，`spec/vectors/redaction_v1.json` 是一致性向量；
//! 两份不同语言的实现对着同一份向量。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

mod rules;

use rules::{Boundary, Found, NAME_FINDERS, PATTERNS, Rule, SECRETS, address_span};
pub use rules::{is_generic_user, name_at_start};

/// 被抹去的是哪一类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Kind {
    Secret,
    Name,
    Email,
    Id,
    Card,
    Phone,
    Address,
    Ip,
    Other,
}

impl Kind {
    const ALL: [Self; 9] = [
        Self::Secret,
        Self::Name,
        Self::Email,
        Self::Id,
        Self::Card,
        Self::Phone,
        Self::Address,
        Self::Ip,
        Self::Other,
    ];

    fn from_tag(tag: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.tag() == tag)
    }

    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Secret => "SECRET",
            Self::Name => "NAME",
            Self::Email => "EMAIL",
            Self::Id => "ID",
            Self::Card => "CARD",
            Self::Phone => "PHONE",
            Self::Address => "ADDRESS",
            Self::Ip => "IP",
            Self::Other => "OTHER",
        }
    }
}

/// 调用方已经知道属于本人的词：姓名、别名、住址、车牌等。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Term {
    pub kind: Kind,
    pub text: String,
}

impl Term {
    #[must_use]
    pub fn name(text: impl Into<String>) -> Self {
        Self {
            kind: Kind::Name,
            text: text.into(),
        }
    }
}

/// 词表里的一项至少两个字符：单个字会误伤整篇文字。
const MIN_TERM_CHARS: usize = 2;
/// 占位的几种常见走样也认：换了括号、多了空格、大小写不同、下划线写成空格。
static PLACEHOLDER: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:⟦|\[\[?|【|<)\s*(SECRET|NAME|EMAIL|ID|CARD|PHONE|ADDRESS|IP|OTHER)\s*[_ -]\s*([0-9]{1,4})\s*(?:⟧|\]\]?|】|>)",
    )
    .ok()
});

/// 连括号都丢了的占位，或只剩半边括号。
static LEFTOVER: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"[⟦⟧]|(?:^|[^A-Za-z0-9_])(?:SECRET|NAME|EMAIL|ID|CARD|PHONE|ADDRESS|IP|OTHER)_[0-9]{1,4}(?:$|[^A-Za-z0-9_])",
    )
    .ok()
});

#[derive(Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
    kind: Kind,
}

/// 只为匹配而折一遍：全角数字、字母与几个符号写成半角，长短不一的连字符写成同一个。
struct Folded {
    text: String,
    /// 折过的字节位置对应原文的哪个字节位置。
    at: Vec<usize>,
}

fn fold(c: char) -> char {
    match c {
        '０'..='９'
        | 'Ａ'..='Ｚ'
        | 'ａ'..='ｚ'
        | '＠'
        | '．'
        | '＋'
        | '－'
        | '＿'
        | '／'
        | '＝' => u32::from(c)
            .checked_sub(0xfee0)
            .and_then(char::from_u32)
            .unwrap_or(c),
        '\u{3000}' | '\u{a0}' => ' ',
        '\u{2010}'..='\u{2013}' | '\u{2212}' => '-',
        _ => c,
    }
}

impl Folded {
    fn new(original: &str) -> Self {
        let mut text = String::with_capacity(original.len());
        let mut at = Vec::with_capacity(original.len() + 1);
        for (from, c) in original.char_indices() {
            text.push(fold(c));
            at.resize(text.len(), from);
        }
        at.push(original.len());
        Self { text, at }
    }
}

fn blocked(text: &str, start: usize, end: usize, boundary: Boundary) -> bool {
    let bad = |c: char| boundary.stops(c);
    text[..start].chars().next_back().is_some_and(bad)
        || text[end..].chars().next().is_some_and(bad)
}

/// 前后各给核对函数看这么多字。
const AROUND_CHARS: usize = 12;

fn around(text: &str, start: usize, end: usize) -> Found<'_> {
    let from = text[..start]
        .char_indices()
        .rev()
        .take(AROUND_CHARS)
        .last()
        .map_or(start, |(at, _)| at);
    let to = text[end..]
        .char_indices()
        .nth(AROUND_CHARS)
        .map_or(text.len(), |(at, _)| end + at);
    Found {
        before: &text[from..start],
        value: &text[start..end],
        after: &text[end..to],
    }
}

/// 一条规则的全部命中。没过核对的从它的下一个字重新找；
/// 卡号与邮箱除外，免得从中间截出半个来。
fn hits(text: &str, rule: &Rule) -> Vec<(usize, usize)> {
    let mut hits = Vec::new();
    let Some(pattern) = &rule.pattern else {
        return hits;
    };
    let mut from = 0;
    while let Some(captures) = pattern.captures_at(text, from) {
        let (Some(all), Some(found)) = (captures.get(0), captures.get(rule.group)) else {
            break;
        };
        let (start, end) = if rule.kind == Kind::Address {
            let (start, end) = address_span(found.as_str());
            (found.start() + start, found.start() + end)
        } else {
            (found.start(), found.end())
        };
        let good = (rule.check)(&around(text, start, end))
            .map(|kept| (start, start + kept))
            .filter(|(start, end)| start < end && !blocked(text, *start, *end, rule.boundary));
        if let Some(hit) = good {
            hits.push(hit);
        }
        let next_char = text[all.start()..].chars().next().map_or(1, char::len_utf8);
        from = if let Some((_, end)) = good.filter(|_| rule.kind == Kind::Address) {
            // 一段里可能还有下一个住址。
            end
        } else if good.is_some() || matches!(rule.kind, Kind::Card | Kind::Email) || all.is_empty()
        {
            all.end().max(all.start() + next_char)
        } else {
            all.start() + next_char
        };
        if from > text.len() {
            break;
        }
    }
    hits
}

/// 占下一段；与已经占下的重叠就不要。已占的区间按起点排好，互不重叠。
fn claim(spans: &mut Vec<Span>, span: Span) {
    if span.start >= span.end {
        return;
    }
    let at = spans.partition_point(|taken| taken.start < span.start);
    let free_before = at
        .checked_sub(1)
        .and_then(|before| spans.get(before))
        .is_none_or(|taken| taken.end <= span.start);
    let free_after = spans.get(at).is_none_or(|taken| span.end <= taken.start);
    if free_before && free_after {
        spans.insert(at, span);
    }
}

fn apply_rules(text: &str, rules: &[Rule], spans: &mut Vec<Span>) {
    for rule in rules {
        for (start, end) in hits(text, rule) {
            claim(
                spans,
                Span {
                    start,
                    end,
                    kind: rule.kind,
                },
            );
        }
    }
}

fn apply_terms(text: &str, terms: &[Term], spans: &mut Vec<Span>) {
    for term in terms {
        let ascii = term.text.is_ascii();
        let Ok(pattern) = Regex::new(&format!("(?i){}", regex::escape(&term.text))) else {
            continue;
        };
        for found in pattern.find_iter(text) {
            if ascii && blocked(text, found.start(), found.end(), Boundary::Word) {
                continue;
            }
            claim(
                spans,
                Span {
                    start: found.start(),
                    end: found.end(),
                    kind: term.kind,
                },
            );
        }
    }
}

/// 认出来的词里，还没被占下的几截。位置按折过的文字算。
fn apply_finds(original: &str, folded: &Folded, finds: &[Term], spans: &mut Vec<Span>) {
    for find in finds {
        for (at, word) in original.match_indices(&find.text) {
            let ends_in = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
            if (ends_in(word.chars().next()) && ends_in(original[..at].chars().next_back()))
                || (ends_in(word.chars().next_back())
                    && ends_in(original[at + word.len()..].chars().next()))
            {
                continue;
            }
            let mut from = folded.at.partition_point(|origin| *origin < at);
            let end = folded
                .at
                .partition_point(|origin| *origin < at + word.len());
            let taken: Vec<(usize, usize)> = spans
                .iter()
                .filter(|span| span.end > from && span.start < end)
                .map(|span| (span.start, span.end))
                .chain([(end, end)])
                .collect();
            for (start, next) in taken {
                let piece = folded.text.get(from..start.max(from)).unwrap_or_default();
                let left = piece.trim_start_matches(|c: char| !c.is_alphanumeric());
                let kept = left.trim_end_matches(|c: char| !c.is_alphanumeric());
                let start = from + piece.len() - left.len();
                if kept.chars().count() >= MIN_TERM_CHARS {
                    claim(
                        spans,
                        Span {
                            start,
                            end: start + kept.len(),
                            kind: find.kind,
                        },
                    );
                }
                from = next;
            }
        }
    }
}

fn found_names(text: &str) -> Vec<Term> {
    NAME_FINDERS
        .iter()
        .flat_map(|rule| hits(text, rule))
        .map(|(start, end)| Term::name(&text[start..end]))
        .collect()
}

/// 对照表的版本标记。
pub const TABLE_VERSION: &str = "gleanit.redaction.table.v1";

/// 能写成 JSON 的对照表：占位里「类别_序号」对应原来的字。
///
/// 里面全是抹掉的原文。只能留在本人的设备上，或封给本人自己的钥匙之后再存放、传送。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Table {
    pub v: String,
    /// 默认会还原的。
    pub values: BTreeMap<String, String>,
    /// 凭据，单列一栏：默认不还原。
    pub secrets: BTreeMap<String, String>,
}

/// 一次往返。同一个值始终对应同一个占位。
#[derive(Default)]
pub struct Redactor {
    terms: Vec<Term>,
    /// 别处认出来的词，排在全部规则之后。
    finds: Vec<Term>,
    /// 原来的字对应「类别_序号」。
    keys: BTreeMap<(Kind, String), String>,
    values: BTreeMap<String, String>,
    secrets: BTreeMap<String, String>,
    counters: BTreeMap<Kind, usize>,
    /// 每一类从这个数之后开始编号。
    after: usize,
    /// 只抹凭据，别的照原样。
    secrets_only: bool,
}

impl Redactor {
    #[must_use]
    pub fn new(terms: impl IntoIterator<Item = Term>) -> Self {
        let mut redactor = Self::default();
        redactor.add_terms(terms);
        redactor
    }

    /// 每一类从 `after` 之后开始编号。对照表只留在内存里、对方却可能还拿着旧占位时用：
    /// 两张表的编号错开，旧占位就不会被换成别的字。
    #[must_use]
    pub fn starting_after(after: usize) -> Self {
        Self {
            after,
            ..Self::default()
        }
    }

    /// 只抹凭据：用户自己选了不抹身份时用。
    #[must_use]
    pub fn secrets_only() -> Self {
        Self {
            secrets_only: true,
            ..Self::default()
        }
    }

    /// 接着一张已有的对照表用：换了设备，或结果隔了一阵才取回来。
    #[must_use]
    pub fn resume(terms: impl IntoIterator<Item = Term>, table: Table) -> Self {
        let mut redactor = Self::new(terms);
        for (key, value) in table.values.iter().chain(&table.secrets) {
            let Some((kind, number)) = key.rsplit_once('_').and_then(|(tag, number)| {
                Some((Kind::from_tag(tag)?, number.parse::<usize>().ok()?))
            }) else {
                continue;
            };
            let counter = redactor.counters.entry(kind).or_insert(0);
            *counter = (*counter).max(number);
            redactor.keys.insert((kind, value.clone()), key.clone());
        }
        redactor.values = table.values;
        redactor.secrets = table.secrets;
        redactor
    }

    /// 取出对照表。
    #[must_use]
    pub fn table(&self) -> Table {
        Table {
            v: String::from(TABLE_VERSION),
            values: self.values.clone(),
            secrets: self.secrets.clone(),
        }
    }

    /// 先从这几段里认出名字，再逐段去抹：名字在后一段才自我介绍，前一段也要抹掉。
    pub fn learn<'a>(&mut self, texts: impl IntoIterator<Item = &'a str>) {
        for text in texts {
            let folded = Folded::new(text);
            self.add_terms(found_names(&folded.text));
        }
    }

    /// 往词表里添几个词。
    pub fn add_terms(&mut self, terms: impl IntoIterator<Item = Term>) {
        for term in terms {
            let folded: String = term.text.trim().chars().map(fold).collect();
            let text = folded.as_str();
            if text.chars().count() >= MIN_TERM_CHARS {
                self.terms.push(Term {
                    kind: term.kind,
                    text: String::from(text),
                });
            }
        }
        // 长的在前：「张伟明」先于「张伟」。
        self.terms.sort_by(|a, b| {
            b.text
                .chars()
                .count()
                .cmp(&a.text.chars().count())
                .then_with(|| a.cmp(b))
        });
        self.terms.dedup();
    }

    /// 添上别处认出来的词（例如本机小模型认出的人名与地点）。
    ///
    /// 与词表不同：它们排在全部规则之后，只抹规则没占下的部分，大小写要一致。
    pub fn add_finds(&mut self, finds: impl IntoIterator<Item = Term>) {
        self.finds.extend(
            finds
                .into_iter()
                .filter(|find| find.text.chars().count() >= MIN_TERM_CHARS),
        );
        self.finds.sort_by(|a, b| {
            let length = |term: &Term| term.text.chars().count();
            length(b).cmp(&length(a)).then_with(|| a.cmp(b))
        });
        self.finds.dedup();
    }

    /// 抹掉这段文字里的本人。
    pub fn redact(&mut self, text: &str) -> String {
        let folded = Folded::new(text);
        self.add_terms(found_names(&folded.text));
        let mut spans = Vec::new();
        apply_rules(&folded.text, &SECRETS, &mut spans);
        if !self.secrets_only {
            apply_terms(&folded.text, &self.terms, &mut spans);
            apply_rules(&folded.text, &PATTERNS, &mut spans);
            apply_finds(text, &folded, &self.finds, &mut spans);
        }
        // 原文里本来就写着的占位不能占用，否则还原时会认错。
        let literal: BTreeSet<String> = PLACEHOLDER
            .as_ref()
            .map(|pattern| pattern.captures_iter(text).map(|c| key_of(&c)).collect())
            .unwrap_or_default();
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for span in spans {
            let (Some(&start), Some(&end)) = (folded.at.get(span.start), folded.at.get(span.end))
            else {
                continue;
            };
            out.push_str(&text[at..start]);
            out.push_str(&self.placeholder(&literal, span.kind, &text[start..end]));
            at = end;
        }
        out.push_str(&text[at..]);
        out
    }

    fn placeholder(&mut self, literal: &BTreeSet<String>, kind: Kind, value: &str) -> String {
        if let Some(known) = self.keys.get(&(kind, String::from(value))) {
            return format!("⟦{known}⟧");
        }
        let counter = self.counters.entry(kind).or_insert(self.after);
        let key = loop {
            *counter += 1;
            let key = format!("{}_{counter}", kind.tag());
            if !literal.contains(&key) {
                break key;
            }
        };
        let made = format!("⟦{key}⟧");
        self.keys.insert((kind, String::from(value)), key.clone());
        let column = if kind == Kind::Secret {
            &mut self.secrets
        } else {
            &mut self.values
        };
        column.insert(key, String::from(value));
        made
    }

    /// 把回答里的占位换回原来的内容。认不出的占位与凭据原样留着。
    #[must_use]
    pub fn restore(&self, text: &str) -> String {
        self.put_back(text, false)
    }

    /// 连凭据也换回去。
    ///
    /// 只给替用户保管内容的产品、只在本人自己的设备上用：用户记下的 wifi 密码，
    /// 整理之后还得是那个密码。
    #[must_use]
    pub fn restore_with_secrets(&self, text: &str) -> String {
        self.put_back(text, true)
    }

    fn put_back(&self, text: &str, secrets: bool) -> String {
        let Some(pattern) = PLACEHOLDER.as_ref() else {
            return String::from(text);
        };
        pattern
            .replace_all(text, |captures: &regex::Captures<'_>| {
                let key = key_of(captures);
                self.values
                    .get(&key)
                    .or_else(|| self.secrets.get(&key).filter(|_| secrets))
                    .cloned()
                    .unwrap_or_else(|| captures[0].to_owned())
            })
            .into_owned()
    }

    /// 每一类各抹了几个不同的值；不含内容，可以给用户看，也可以进日志。
    #[must_use]
    pub fn counts(&self) -> BTreeMap<Kind, usize> {
        let mut counts = BTreeMap::new();
        for (kind, _) in self.keys.keys() {
            *counts.entry(*kind).or_insert(0) += 1;
        }
        counts
    }
}

/// 占位里的「类别_序号」。
fn key_of(captures: &regex::Captures<'_>) -> String {
    format!(
        "{}_{}",
        captures[1].to_ascii_uppercase(),
        captures[2].trim_start_matches('0')
    )
}

/// 还原之后还剩着占位的样子：凭据、模型自己编的，或写走样到认不出的。这样的一条整条不要。
#[must_use]
pub fn has_placeholder(text: &str) -> bool {
    [&PLACEHOLDER, &LEFTOVER].iter().any(|pattern| {
        pattern
            .as_ref()
            .is_none_or(|pattern| pattern.is_match(text))
    })
}

/// 把占位换成空格。逐个核对数字有没有丢之前先过一遍：占位里的序号不是原文的数字。
#[must_use]
pub fn without_placeholders(text: &str) -> String {
    PLACEHOLDER.as_ref().map_or_else(
        || String::from(text),
        |pattern| pattern.replace_all(text, " ").into_owned(),
    )
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Call {
    Redact {
        #[serde(default)]
        terms: Vec<Term>,
        texts: Vec<String>,
        #[serde(default)]
        table: Option<Table>,
    },
    Restore {
        texts: Vec<String>,
        table: Table,
        #[serde(default)]
        secrets: bool,
    },
    WithoutPlaceholders {
        texts: Vec<String>,
    },
    HasPlaceholder {
        texts: Vec<String>,
    },
}

/// 一段 JSON 进、一段 JSON 出，供别的语言调用；规格第 6 节。
#[must_use]
pub fn call(request: &str) -> String {
    let answer = match serde_json::from_str::<Call>(request) {
        Ok(Call::Redact {
            terms,
            texts,
            table,
        }) => {
            let mut redactor = match table {
                Some(table) if table.v != TABLE_VERSION => {
                    return serde_json::json!({ "error": "unsupported_table" }).to_string();
                }
                Some(table) => Redactor::resume(terms, table),
                None => Redactor::new(terms),
            };
            redactor.learn(texts.iter().map(String::as_str));
            let texts: Vec<String> = texts.iter().map(|text| redactor.redact(text)).collect();
            serde_json::json!({ "texts": texts, "table": redactor.table() })
        }
        Ok(Call::Restore { table, .. }) if table.v != TABLE_VERSION => {
            serde_json::json!({ "error": "unsupported_table" })
        }
        Ok(Call::Restore {
            texts,
            table,
            secrets,
        }) => {
            let redactor = Redactor::resume([], table);
            let texts: Vec<String> = texts
                .iter()
                .map(|text| redactor.put_back(text, secrets))
                .collect();
            serde_json::json!({ "texts": texts })
        }
        Ok(Call::WithoutPlaceholders { texts }) => {
            let texts: Vec<String> = texts
                .iter()
                .map(|text| without_placeholders(text))
                .collect();
            serde_json::json!({ "texts": texts })
        }
        Ok(Call::HasPlaceholder { texts }) => {
            let found: Vec<bool> = texts.iter().map(|text| has_placeholder(text)).collect();
            serde_json::json!({ "found": found })
        }
        // 出错信息不带内容：里面可能有原文。
        Err(_) => serde_json::json!({ "error": "bad_request" }),
    };
    answer.to_string()
}

#[cfg(test)]
mod tests {
    use super::{LEFTOVER, NAME_FINDERS, PATTERNS, PLACEHOLDER, SECRETS};

    /// 两份实现是同一张规则表。
    #[test]
    fn both_implementations_carry_the_same_rules() {
        let script = include_str!("../../../spec/conformance/redaction.mjs");
        let listed: Vec<&str> = script
            .lines()
            .filter_map(|line| line.trim().strip_prefix("rule(\""))
            .collect();
        let rules: Vec<_> = [&NAME_FINDERS, &SECRETS, &PATTERNS]
            .into_iter()
            .flat_map(|rules| rules.iter())
            .collect();
        assert_eq!(listed.len(), rules.len());
        for (line, rule) in listed.iter().zip(rules) {
            let pattern = rule
                .pattern
                .as_ref()
                .map_or("", |p| p.as_str())
                .replace('`', r"\x60");
            let expected = format!(
                "{}\", String.raw`{pattern}`, {}, ",
                rule.kind.tag(),
                rule.group
            );
            assert!(line.starts_with(&expected), "{line}\n应为 {expected}");
        }
    }

    /// 写坏一条规则不能悄悄变成「不抹」。
    #[test]
    fn every_rule_compiles() {
        for rules in [&NAME_FINDERS, &SECRETS, &PATTERNS] {
            assert!(rules.iter().all(|rule| rule.pattern.is_some()));
        }
        assert!(PLACEHOLDER.is_some() && LEFTOVER.is_some());
    }
}
