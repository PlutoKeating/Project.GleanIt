//! 先抹掉本人，再送去想。
//!
//! 任何内容离开本机、送往云端模型之前，先把认得出本人的部分换成占位（`⟦PHONE_1⟧`），
//! 对照表只留在本机；模型的回答回来后再还原。凭据（`SECRET`）只抹不还。
//!
//! 规则与次序由 `spec/redaction.md` 规定，`spec/vectors/redaction_v1.json` 是一致性向量；
//! 两份不同语言的实现对着同一份向量。

use std::collections::BTreeMap;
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
        r"(?i)(?:⟦|\[\[?|【)\s*(NAME|EMAIL|ID|CARD|PHONE|ADDRESS|IP|OTHER)_([0-9]{1,4})\s*(?:⟧|\]\]?|】)",
    )
    .ok()
});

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

/// 占下一段；与已经占下的重叠就不要。
fn claim(spans: &mut Vec<Span>, span: Span) {
    if span.start < span.end
        && spans
            .iter()
            .all(|taken| span.end <= taken.start || span.start >= taken.end)
    {
        spans.push(span);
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
                    .filter(|(_, c)| ADDRESS_LEADS.contains(*c))
                    .next_back()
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

/// 一次往返里的对照表。同一个值始终对应同一个占位；只在本机内存里，用完即弃。
#[derive(Default)]
pub struct Redactor {
    terms: Vec<Term>,
    placeholders: BTreeMap<(Kind, String), String>,
    originals: BTreeMap<String, String>,
    counters: BTreeMap<Kind, usize>,
}

impl Redactor {
    #[must_use]
    pub fn new(terms: impl IntoIterator<Item = Term>) -> Self {
        let mut redactor = Self::default();
        redactor.add_terms(terms);
        redactor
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
        spans.sort_by_key(|span| span.start);
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for span in spans {
            out.push_str(&text[at..span.start]);
            out.push_str(&self.placeholder(text, span.kind, &text[span.start..span.end]));
            at = span.end;
        }
        out.push_str(&text[at..]);
        out
    }

    fn placeholder(&mut self, text: &str, kind: Kind, value: &str) -> String {
        if let Some(known) = self.placeholders.get(&(kind, String::from(value))) {
            return known.clone();
        }
        let counter = self.counters.entry(kind).or_insert(0);
        // 原文里本来就写着的占位不能占用，否则还原时会认错。
        let made = loop {
            *counter += 1;
            let made = format!("⟦{}_{counter}⟧", kind.tag());
            if !text.contains(&made) {
                break made;
            }
        };
        self.placeholders
            .insert((kind, String::from(value)), made.clone());
        if kind != Kind::Secret {
            self.originals.insert(made.clone(), String::from(value));
        }
        made
    }

    /// 把回答里的占位换回原来的内容。认不出的占位与凭据原样留着。
    #[must_use]
    pub fn restore(&self, text: &str) -> String {
        let Some(pattern) = PLACEHOLDER.as_ref() else {
            return String::from(text);
        };
        pattern
            .replace_all(text, |captures: &regex::Captures<'_>| {
                let tag = captures
                    .get(1)
                    .map_or_else(String::new, |m| m.as_str().to_ascii_uppercase());
                let number = captures.get(2).map_or("", |m| m.as_str());
                self.originals
                    .get(&format!("⟦{tag}_{number}⟧"))
                    .cloned()
                    .unwrap_or_else(|| captures[0].to_owned())
            })
            .into_owned()
    }

    /// 每一类各抹了几个不同的值；不含内容，可以给用户看，也可以进日志。
    #[must_use]
    pub fn counts(&self) -> BTreeMap<Kind, usize> {
        let mut counts = BTreeMap::new();
        for (kind, _) in self.placeholders.keys() {
            *counts.entry(*kind).or_insert(0) += 1;
        }
        counts
    }
}

#[cfg(test)]
mod tests {
    use super::{NAME_FINDERS, PATTERNS, PLACEHOLDER, SECRETS};

    /// 写坏一条规则不能悄悄变成「不抹」。
    #[test]
    fn every_rule_compiles() {
        for rules in [&NAME_FINDERS, &SECRETS, &PATTERNS] {
            assert!(rules.iter().all(|rule| rule.pattern.is_some()));
        }
        assert!(PLACEHOLDER.is_some());
    }
}
