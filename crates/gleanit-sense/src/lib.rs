//! 在本机跑的两个小模型，随程序一起装，不联网。
//!
//! - [`Names`]：认出一段话里的人名、单位、地点、自家的专名与账号，好在送往云端模型之前换成占位。
//! - [`Meaning`]：把一句话变成一个向量，意思相近的两句话方向也相近，换了说法也想得起往事。
//!
//! 模型怎么来的、量到什么程度，见 `docs/LOCAL_MODELS.md`。

#![forbid(unsafe_code)]

mod encoder;
mod hide;
mod words;

pub use hide::terms_in;

use std::collections::BTreeMap;
use std::sync::Arc;

use encoder::Encoder;
use words::Piece;

static NAMES: &[u8] = include_bytes!("../models/names.bin");
static MEANING: &[u8] = include_bytes!("../models/meaning.bin");

/// 认出来的是哪一类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sort {
    /// 私人的姓名、昵称、姓加称谓。
    Person,
    /// 单位、学校、医院、社团。
    Group,
    /// 城市以下的地点。
    Place,
    /// 自家的店名、项目代号、笔名。
    Own,
    /// 账号、编号。
    Account,
    /// 国家、省、城市：认得出，但不靠它认人。
    Region,
}

impl Sort {
    fn from_label(label: &str) -> Option<(bool, Self)> {
        let (begins, letter) = match label.split_at_checked(1)? {
            ("B", letter) => (true, letter),
            ("I", letter) => (false, letter),
            _ => return None,
        };
        let sort = match letter {
            "N" => Self::Person,
            "O" => Self::Group,
            "L" => Self::Place,
            "X" => Self::Own,
            "I" => Self::Account,
            "C" => Self::Region,
            _ => return None,
        };
        Some((begins, sort))
    }
}

/// 认出来的一处，位置按字节算。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Named {
    pub sort: Sort,
    pub start: usize,
    pub end: usize,
}

/// 一次看这么多个词片；训练时看过的最长大约就是这个数。
const WINDOW_PIECES: usize = 120;
/// 最多占几个核：在后台跑，不跟别的程序抢。
const MAX_THREADS: usize = 4;

/// 认名字的模型，中英文共用。装载要几十毫秒、占几十兆内存，用完就放掉。
pub struct Names(Encoder);

impl Names {
    /// `None` 表示随包的模型文件坏了。
    #[must_use]
    pub fn load() -> Option<Self> {
        Encoder::read(NAMES).map(Self)
    }

    /// 认出一段话里的名字。
    #[must_use]
    pub fn find(&self, text: &str) -> Vec<Named> {
        let lines: Vec<(usize, Vec<Piece>)> = text
            .split_inclusive('\n')
            .scan(0, |from, line| {
                let start = *from;
                *from += line.len();
                Some((start, line))
            })
            .map(|(start, line)| (start, self.0.vocabulary.split(line)))
            .collect();
        let work: Vec<(usize, &[Piece])> = lines
            .iter()
            .flat_map(|(start, pieces)| {
                let line = &text[*start..];
                windows(line, pieces)
                    .into_iter()
                    .map(|window| (*start, window))
            })
            .collect();
        let threads =
            std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).clamp(1, MAX_THREADS));
        let share = work.len().div_ceil(threads).max(1);
        std::thread::scope(|scope| {
            let running: Vec<_> = work
                .chunks(share)
                .map(|part| {
                    scope.spawn(move || {
                        let mut found = Vec::new();
                        for (from, window) in part {
                            find_in(&self.0, *from, window, &mut found);
                        }
                        found
                    })
                })
                .collect();
            running
                .into_iter()
                .flat_map(|part| {
                    part.join()
                        .unwrap_or_else(|why| std::panic::resume_unwind(why))
                })
                .collect()
        })
    }
}

/// 太长的一行切成几段，尽量切在句末。
fn windows<'a>(line: &str, pieces: &'a [Piece]) -> Vec<&'a [Piece]> {
    let mut out = Vec::new();
    let mut rest = pieces;
    while rest.len() > WINDOW_PIECES {
        let cut = |ends: &str| {
            (WINDOW_PIECES / 4..WINDOW_PIECES).rev().find(|at| {
                rest[*at + 1].first
                    && line[rest[*at].start..rest[*at].end].contains(|c| ends.contains(c))
            })
        };
        let at = cut("。！？!?；;")
            .or_else(|| cut("，,.、：:）)"))
            .or_else(|| (1..WINDOW_PIECES).rev().find(|at| rest[*at + 1].first))
            .unwrap_or(WINDOW_PIECES - 1);
        let (window, after) = rest.split_at(at + 1);
        out.push(window);
        rest = after;
    }
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

fn find_in(model: &Encoder, from: usize, window: &[Piece], found: &mut Vec<Named>) {
    let (ids, kinds) = framed(model, window, true);
    let scores = model.run(&ids, &kinds);
    let mut open: Option<Named> = None;
    for (piece, scores) in window.iter().zip(scores.rows().into_iter().skip(1)) {
        if !piece.first {
            if let Some(name) = &mut open {
                name.end = name.end.max(from + piece.end);
            }
            continue;
        }
        let best = scores
            .iter()
            .enumerate()
            .map(|(at, score)| (at, if at == 0 { score - model.bias } else { *score }))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .and_then(|(at, _)| Sort::from_label(model.labels.get(at)?));
        match (best, &mut open) {
            (None, _) => found.extend(open.take()),
            (Some((false, sort)), Some(name)) if name.sort == sort => name.end = from + piece.end,
            (Some((_, sort)), _) => {
                found.extend(open.take());
                open = Some(Named {
                    sort,
                    start: from + piece.start,
                    end: from + piece.end,
                });
            }
        }
    }
    found.extend(open);
}

fn framed(model: &Encoder, pieces: &[Piece], with_case: bool) -> (Vec<usize>, Vec<usize>) {
    let ids = std::iter::once(model.vocabulary.open)
        .chain(pieces.iter().map(|piece| piece.id))
        .chain([model.vocabulary.close])
        .collect();
    let kinds = std::iter::once(0)
        .chain(
            pieces
                .iter()
                .map(|piece| usize::from(with_case && piece.capital)),
        )
        .chain([0])
        .collect();
    (ids, kinds)
}

/// 一句话最多看这么多个词片。
const MEANING_PIECES: usize = 128;

/// 比较意思的模型。
pub struct Meaning(Encoder);

impl Meaning {
    /// `None` 表示随包的模型文件坏了。
    #[must_use]
    pub fn load() -> Option<Self> {
        Encoder::read(MEANING).map(Self)
    }

    /// 这句话的方向，长度为一；两个向量的点积就是意思有多近。
    #[must_use]
    pub fn of(&self, text: &str) -> Vec<f32> {
        let mut pieces = self.0.vocabulary.split(text);
        pieces.truncate(MEANING_PIECES);
        let (ids, kinds) = framed(&self.0, &pieces, false);
        let state = self.0.run(&ids, &kinds);
        let mut line = state.row(0).to_vec();
        let length = line.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-9);
        for value in &mut line {
            *value /= length;
        }
        line
    }
}

/// 随一句话自动带入往事时，意思至少要这么近。开发用的句子里，无关的话约 96% 到不了这里。
const NEAR_TO_BRING: f32 = 0.42;
/// 主动去查时放宽一些：查的人自己会挑。
const NEAR_TO_FIND: f32 = 0.36;
/// 自动带入时，靠意思想起的至多几条。
const BRING_BY_MEANING: usize = 3;

/// 要拿往事做什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// 随用户的一句话自动带进去：要克制。
    Bring,
    /// 有人主动来查。
    Find,
}

/// 与这几种问法意思相近的往事，各有多近。
pub fn nearest(
    asked: &[Vec<f32>],
    memories: impl IntoIterator<Item = (String, Arc<Vec<f32>>)>,
    purpose: Purpose,
) -> BTreeMap<String, f64> {
    let (floor, most) = match purpose {
        Purpose::Bring => (NEAR_TO_BRING, BRING_BY_MEANING),
        Purpose::Find => (NEAR_TO_FIND, usize::MAX),
    };
    let mut near: Vec<(f32, String)> = memories
        .into_iter()
        .map(|(id, direction)| {
            let best = asked
                .iter()
                .map(|query| closeness(query, &direction))
                .fold(f32::NEG_INFINITY, f32::max);
            (best, id)
        })
        .filter(|(best, _)| *best >= floor)
        .collect();
    near.sort_by(|a, b| b.0.total_cmp(&a.0));
    near.truncate(most);
    near.into_iter()
        .map(|(best, id)| (id, f64::from(best)))
        .collect()
}

/// 两句话的意思有多近，从 -1 到 1。
#[must_use]
pub fn closeness(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}
