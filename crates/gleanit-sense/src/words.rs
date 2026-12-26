//! 切词：与训练时用的切法逐条相同（BERT 的词片切法，小写、去重音）。

use std::collections::BTreeMap;

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// 一个词片，以及它在原文里的字节位置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Piece {
    pub id: usize,
    pub start: usize,
    pub end: usize,
    /// 所在的词以大写字母开头。词表不分大小写，这一点另外告诉模型。
    pub capital: bool,
    /// 是一个词的开头，不是词的后半截。
    pub first: bool,
}

pub(crate) struct Vocabulary {
    ids: BTreeMap<String, usize>,
    unknown: usize,
    pub open: usize,
    pub close: usize,
}

/// 再长的一串字母数字当成认不出的词。
const MAX_WORD_CHARS: usize = 60;

fn is_ideograph(c: char) -> bool {
    matches!(u32::from(c),
        0x4e00..=0x9fff | 0x3400..=0x4dbf | 0xf900..=0xfaff | 0x2_0000..=0x2_ceaf)
}

fn is_mark(c: char) -> bool {
    c.is_ascii_punctuation()
        || (!c.is_alphanumeric() && !c.is_whitespace() && !c.is_control() && !is_combining_mark(c))
}

impl Vocabulary {
    pub(crate) fn new(words: Vec<String>) -> Option<Self> {
        let ids: BTreeMap<String, usize> = words
            .into_iter()
            .enumerate()
            .map(|(id, word)| (word, id))
            .collect();
        Some(Self {
            unknown: *ids.get("[UNK]")?,
            open: *ids.get("[CLS]")?,
            close: *ids.get("[SEP]")?,
            ids,
        })
    }

    pub(crate) fn split(&self, text: &str) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let mut word: Option<usize> = None;
        for (at, c) in text.char_indices() {
            let alone = is_ideograph(c) || is_mark(c);
            if alone || c.is_whitespace() || c.is_control() {
                if let Some(start) = word.take() {
                    self.pieces_of(text, start, at, &mut pieces);
                }
                if alone {
                    self.pieces_of(text, at, at + c.len_utf8(), &mut pieces);
                }
            } else if word.is_none() {
                word = Some(at);
            }
        }
        if let Some(start) = word {
            self.pieces_of(text, start, text.len(), &mut pieces);
        }
        pieces
    }

    fn pieces_of(&self, text: &str, start: usize, end: usize, out: &mut Vec<Piece>) {
        let word = &text[start..end];
        let capital = word.starts_with(char::is_uppercase);
        // 小写、去重音之后的每个字，记着它来自原文哪里。
        let letters: Vec<(char, usize, usize)> = word
            .char_indices()
            .flat_map(|(at, c)| {
                let from = start + at;
                c.to_lowercase()
                    .nfd()
                    .filter(|c| !is_combining_mark(*c))
                    .map(move |low| (low, from, from + c.len_utf8()))
            })
            .collect();
        let whole = Piece {
            id: self.unknown,
            start,
            end,
            capital,
            first: true,
        };
        if letters.is_empty() {
            return;
        }
        if letters.len() > MAX_WORD_CHARS {
            out.push(whole);
            return;
        }
        let mut found = Vec::new();
        let mut from = 0;
        while from < letters.len() {
            let longest = (from + 1..=letters.len()).rev().find_map(|to| {
                let mut key = String::from(if from > 0 { "##" } else { "" });
                key.extend(letters[from..to].iter().map(|(c, _, _)| c));
                self.ids.get(&key).map(|id| (*id, to))
            });
            let Some((id, to)) = longest else {
                out.push(whole);
                return;
            };
            found.push(Piece {
                id,
                start: letters[from].1,
                end: letters[to - 1].2,
                capital,
                first: from == 0,
            });
            from = to;
        }
        out.append(&mut found);
    }
}
