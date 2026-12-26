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
/// 自我介绍里，名字在这些字之前结束。
const NAME_STOPS: &str = "，。的是在今住来和也就从，,";
/// 住址从这些字之后开始。
const ADDRESS_LEADS: &str = "在到于是往去寄";

struct Rule {
    kind: Kind,
    pattern: Option<Regex>,
    /// 命中的是第几组；0 是整段。
    group: usize,
    /// 前后紧挨着这些字符时不算。
    boundary: Boundary,
    check: fn(&str) -> bool,
}

#[derive(Clone, Copy)]
enum Boundary {
    None,
    /// 前后不能是 ASCII 数字。
    Digit,
    /// 前后不能是 ASCII 字母、数字或下划线。
    Word,
}

fn always(_: &str) -> bool {
    true
}

fn luhn(text: &str) -> bool {
    let digits: Vec<u32> = text.chars().filter_map(|c| c.to_digit(10)).collect();
    if !(13..=19).contains(&digits.len()) {
        return false;
    }
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(index, digit)| {
            if index % 2 == 1 {
                let doubled = digit * 2;
                if doubled > 9 { doubled - 9 } else { doubled }
            } else {
                *digit
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

fn octets(text: &str) -> bool {
    text.split('.').all(|part| part.parse::<u8>().is_ok())
}

fn rule(
    kind: Kind,
    pattern: &str,
    group: usize,
    boundary: Boundary,
    check: fn(&str) -> bool,
) -> Rule {
    Rule {
        kind,
        pattern: Regex::new(pattern).ok(),
        group,
        boundary,
        check,
    }
}

/// 自我介绍与家目录里的用户名：抓到以后，同一个名字在全文里都要抹。
static NAME_FINDERS: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    vec![
        rule(
            Kind::Name,
            r"(?:我叫|我的名字是|我的名字叫|本人姓名)[：:\s]*([\x{4e00}-\x{9fff}]{2,4})",
            1,
            Boundary::None,
            always,
        ),
        rule(
            Kind::Name,
            r"(?i:my name is|i am called) +([A-Z][A-Za-z'-]+(?: [A-Z][A-Za-z'-]+){0,2})",
            1,
            Boundary::None,
            always,
        ),
        rule(
            Kind::Name,
            r"(?:/home/|/Users/|\\Users\\)([A-Za-z0-9._-]{2,32})",
            1,
            Boundary::None,
            always,
        ),
    ]
});

static SECRETS: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    vec![
        rule(
            Kind::Secret,
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----",
            0,
            Boundary::None,
            always,
        ),
        rule(
            Kind::Secret,
            r"eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}",
            0,
            Boundary::Word,
            always,
        ),
        rule(
            Kind::Secret,
            r"(?:sk|pk|rk|ghp|gho|ghs|ghu|github_pat|glpat|xoxb|xoxp|xoxa|xoxs|AKIA|AIza)[-_]?[A-Za-z0-9_-]{16,}",
            0,
            Boundary::Word,
            always,
        ),
        rule(
            Kind::Secret,
            r"(?i:password|passwd|secret|token|api[_ -]?key|密码|口令|密钥)\s*(?:[:=：]|是|为)\s*([!-~]{6,})",
            1,
            Boundary::None,
            always,
        ),
    ]
});

static PATTERNS: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    vec![
        rule(
            Kind::Email,
            r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}",
            0,
            Boundary::None,
            always,
        ),
        rule(
            Kind::Id,
            r"[1-9][0-9]{5}(?:18|19|20)[0-9]{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12][0-9]|3[01])[0-9]{3}[0-9Xx]",
            0,
            Boundary::Word,
            always,
        ),
        rule(
            Kind::Id,
            r"[0-9]{3}-[0-9]{2}-[0-9]{4}",
            0,
            Boundary::Digit,
            always,
        ),
        rule(
            Kind::Id,
            r"[A-CEGHJ-PR-TW-Z]{2} ?[0-9]{2} ?[0-9]{2} ?[0-9]{2} ?[A-D]",
            0,
            Boundary::Word,
            always,
        ),
        rule(
            Kind::Id,
            r"(?i:护照|通行证|passport)[^A-Za-z0-9]{0,8}(?i:number |no\.? ?)?([A-Z]{0,2}[0-9]{7,9})",
            1,
            Boundary::Word,
            always,
        ),
        rule(
            Kind::Card,
            r"[0-9](?:[ -]?[0-9]){12,18}",
            0,
            Boundary::Digit,
            luhn,
        ),
        rule(
            Kind::Phone,
            r"(?:\+?86[- ]?)?1[3-9][0-9][- ]?[0-9]{4}[- ]?[0-9]{4}",
            0,
            Boundary::Digit,
            always,
        ),
        rule(
            Kind::Phone,
            r"\+[1-9][0-9]{0,2}(?:[ .()-]{0,2}[0-9]){6,12}",
            0,
            Boundary::Digit,
            always,
        ),
        rule(
            Kind::Phone,
            r"\(?[0-9]{3}\)?[-. ][0-9]{3}[-. ][0-9]{4}",
            0,
            Boundary::Digit,
            always,
        ),
        rule(
            Kind::Phone,
            r"0[0-9]{2,3}[- ][0-9]{7,8}",
            0,
            Boundary::Digit,
            always,
        ),
        rule(
            Kind::Phone,
            r"0[0-9]{2,4} [0-9]{3,4} [0-9]{3,4}",
            0,
            Boundary::Digit,
            always,
        ),
        rule(
            Kind::Address,
            r"[\x{4e00}-\x{9fff}0-9]{2,30}(?:路|街|道|巷|胡同|弄)[0-9]{1,5}(?:弄|号)(?:[\x{4e00}-\x{9fff}0-9A-Za-z-]{0,20}?[0-9]{1,5}(?:室|房|户|单元|号楼|栋|幢))*",
            0,
            Boundary::None,
            always,
        ),
        rule(
            Kind::Address,
            r"[0-9]{1,5}[A-Z]? (?:[A-Z][A-Za-z']+ ){1,3}(?:Street|St|Road|Rd|Avenue|Ave|Lane|Ln|Drive|Dr|Boulevard|Blvd|Court|Ct|Square|Sq|Way|Close|Terrace)",
            0,
            Boundary::Word,
            always,
        ),
        rule(
            Kind::Address,
            r"[A-Z]{1,2}[0-9][A-Z0-9]? [0-9][A-Z]{2}",
            0,
            Boundary::Word,
            always,
        ),
        rule(
            Kind::Ip,
            r"[0-9]{1,3}(?:\.[0-9]{1,3}){3}",
            0,
            Boundary::Word,
            octets,
        ),
    ]
});

/// 占位的几种常见走样也认：换了括号、多了空格、大小写不同。
static PLACEHOLDER: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:⟦|\[\[?|【)\s*(SECRET|NAME|EMAIL|ID|CARD|PHONE|ADDRESS|IP|OTHER)_([0-9]{1,4})\s*(?:⟧|\]\]?|】)",
    )
    .ok()
});

/// 逐字写成占位的样子。
static LITERAL: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new("⟦[A-Z]+_[0-9]+⟧").ok());

#[derive(Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
    kind: Kind,
}

fn blocked(text: &str, start: usize, end: usize, boundary: Boundary) -> bool {
    let bad = |c: char| match boundary {
        Boundary::None => false,
        Boundary::Digit => c.is_ascii_digit(),
        Boundary::Word => c.is_ascii_alphanumeric() || c == '_',
    };
    text[..start].chars().next_back().is_some_and(bad)
        || text[end..].chars().next().is_some_and(bad)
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
        let Some(pattern) = &rule.pattern else {
            continue;
        };
        for captures in pattern.captures_iter(text) {
            let Some(found) = captures.get(rule.group) else {
                continue;
            };
            let (mut start, end) = (found.start(), found.end());
            if rule.kind == Kind::Address
                && let Some((at, lead)) = found
                    .as_str()
                    .char_indices()
                    .rfind(|(_, c)| ADDRESS_LEADS.contains(*c))
            {
                start += at + lead.len_utf8();
            }
            if blocked(text, start, end, rule.boundary) || !(rule.check)(&text[start..end]) {
                continue;
            }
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

fn found_names(text: &str) -> Vec<Term> {
    let mut names = Vec::new();
    for rule in NAME_FINDERS.iter() {
        let Some(pattern) = &rule.pattern else {
            continue;
        };
        for captures in pattern.captures_iter(text) {
            if let Some(found) = captures.get(rule.group) {
                let name: String = found
                    .as_str()
                    .chars()
                    .take_while(|c| !NAME_STOPS.contains(*c))
                    .collect();
                names.push(Term::name(name));
            }
        }
    }
    names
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
    /// 原来的字对应「类别_序号」。
    keys: BTreeMap<(Kind, String), String>,
    values: BTreeMap<String, String>,
    secrets: BTreeMap<String, String>,
    counters: BTreeMap<Kind, usize>,
}

impl Redactor {
    #[must_use]
    pub fn new(terms: impl IntoIterator<Item = Term>) -> Self {
        let mut redactor = Self::default();
        redactor.add_terms(terms);
        redactor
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

    fn add_terms(&mut self, terms: impl IntoIterator<Item = Term>) {
        for term in terms {
            let text = term.text.trim();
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

    /// 抹掉这段文字里的本人。
    pub fn redact(&mut self, text: &str) -> String {
        self.add_terms(found_names(text));
        let mut spans = Vec::new();
        apply_rules(text, &SECRETS, &mut spans);
        apply_terms(text, &self.terms, &mut spans);
        apply_rules(text, &PATTERNS, &mut spans);
        // 原文里本来就写着的占位不能占用，否则还原时会认错。
        let literal: BTreeSet<&str> = LITERAL
            .as_ref()
            .map(|pattern| pattern.find_iter(text).map(|m| m.as_str()).collect())
            .unwrap_or_default();
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for span in spans {
            out.push_str(&text[at..span.start]);
            out.push_str(&self.placeholder(&literal, span.kind, &text[span.start..span.end]));
            at = span.end;
        }
        out.push_str(&text[at..]);
        out
    }

    fn placeholder(&mut self, literal: &BTreeSet<&str>, kind: Kind, value: &str) -> String {
        if let Some(known) = self.keys.get(&(kind, String::from(value))) {
            return format!("⟦{known}⟧");
        }
        let counter = self.counters.entry(kind).or_insert(0);
        let (key, made) = loop {
            *counter += 1;
            let key = format!("{}_{counter}", kind.tag());
            let made = format!("⟦{key}⟧");
            if !literal.contains(made.as_str()) {
                break (key, made);
            }
        };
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
                let key = format!("{}_{}", captures[1].to_ascii_uppercase(), &captures[2]);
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
        // 出错信息不带内容：里面可能有原文。
        Err(_) => serde_json::json!({ "error": "bad_request" }),
    };
    answer.to_string()
}

#[cfg(test)]
mod tests {
    use super::{LITERAL, NAME_FINDERS, PATTERNS, PLACEHOLDER, SECRETS};

    /// 写坏一条规则不能悄悄变成「不抹」。
    #[test]
    fn every_rule_compiles() {
        for rules in [&NAME_FINDERS, &SECRETS, &PATTERNS] {
            assert!(rules.iter().all(|rule| rule.pattern.is_some()));
        }
        assert!(PLACEHOLDER.is_some() && LITERAL.is_some());
    }
}
