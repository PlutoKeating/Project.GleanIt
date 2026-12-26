//! 两个随包小模型在后台程序里的用法：换了说法也想得起往事；送出去之前认出别人的名字与地点。
//!
//! 算出来的东西只留在内存里：往事改了、抹除了，下一次整理时一起放掉。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use gleanit_ewave::Conscience;
use gleanit_redact::{Kind, Term};
use gleanit_sense::{Meaning, Names, Purpose, nearest, terms_in};
use gleanit_types::{GleanItError, Result};

use crate::daemon::SharedDaemonCore;

/// 当场最多补算几条还没算过的往事：钩子等不起，其余的由后台补上。
const CATCH_UP: usize = 4;

#[derive(Default)]
pub(crate) struct Sense {
    meaning: OnceLock<Option<Meaning>>,
    /// 往事正文对应的方向。
    directions: Mutex<HashMap<String, Arc<Vec<f32>>>>,
    /// 往事正文里认出的名字。
    names: Mutex<HashMap<String, BTreeSet<Term>>>,
}

impl Sense {
    fn meaning(&self) -> Option<&Meaning> {
        self.meaning
            .get_or_init(|| {
                let loaded = Meaning::load();
                if loaded.is_none() {
                    eprintln!("gleanitd sense: 随包的模型读不出来，往事只按字面找");
                }
                loaded
            })
            .as_ref()
    }

    fn known(&self, text: &str) -> Option<Arc<Vec<f32>>> {
        self.directions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(text)
            .cloned()
    }

    fn learn(&self, meaning: &Meaning, text: &str) -> Arc<Vec<f32>> {
        let direction = Arc::new(meaning.of(text));
        self.directions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(String::from(text), Arc::clone(&direction));
        direction
    }

    /// 与这几种问法意思相近的往事，各有多近。
    pub(crate) fn near(
        &self,
        conscience: &Conscience,
        phrasings: &[&str],
        purpose: Purpose,
    ) -> BTreeMap<String, f64> {
        let mut memories = conscience
            .memories
            .iter()
            .filter(|memory| memory.invalid_at_ms.is_none())
            .peekable();
        if memories.peek().is_none() {
            return BTreeMap::new();
        }
        let Some(meaning) = self.meaning() else {
            return BTreeMap::new();
        };
        let asked: Vec<Vec<f32>> = phrasings
            .iter()
            .filter(|text| !text.trim().is_empty())
            .map(|text| meaning.of(text))
            .collect();
        let mut spare = CATCH_UP;
        let directions = memories.filter_map(|memory| {
            let direction = self.known(&memory.content).or_else(|| {
                spare = spare.checked_sub(1)?;
                Some(self.learn(meaning, &memory.content))
            })?;
            Some((memory.id.clone(), direction))
        });
        nearest(&asked, directions, purpose)
    }

    /// 送往云端模型之前要抹掉的名字：这几段话里认出来的，加上往事里已经知道的。
    ///
    /// 模型读不出来就报错：不知道该抹掉什么时，什么都不送。
    pub(crate) fn names_to_hide(
        &self,
        conscience: &Conscience,
        texts: &[&str],
    ) -> Result<BTreeSet<Term>> {
        let names = Names::load().ok_or_else(|| GleanItError::IntegrityViolation {
            detail: String::from("随包的认名模型读不出来，什么都没有送出去。重新安装一次再试。"),
        })?;
        let mut known = self.names.lock().unwrap_or_else(PoisonError::into_inner);
        let current: BTreeSet<&str> = conscience
            .memories
            .iter()
            .filter(|memory| memory.invalid_at_ms.is_none())
            .map(|memory| memory.content.as_str())
            .collect();
        known.retain(|text, _| current.contains(text.as_str()));
        for text in current {
            if !known.contains_key(text) {
                known.insert(String::from(text), terms_in(&names, [text]));
            }
        }
        // 往事里的只当词典用：人名与地点值得到处都抹，编号之类只在原处抹。
        let mut hide: BTreeSet<Term> = known
            .values()
            .flatten()
            .filter(|term| matches!(term.kind, Kind::Name | Kind::Address))
            .cloned()
            .collect();
        drop(known);
        hide.extend(terms_in(&names, texts.iter().copied()));
        Ok(hide)
    }
}

impl SharedDaemonCore {
    /// 后台补算往事的方向，放掉已经不在的。
    pub(crate) fn keep_directions(&self) {
        let Ok(contents) = self.state.lock().map(|guard| {
            guard
                .conscience
                .memories
                .iter()
                .filter(|memory| memory.invalid_at_ms.is_none())
                .map(|memory| memory.content.clone())
                .collect::<BTreeSet<String>>()
        }) else {
            return;
        };
        self.sense
            .directions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|text, _| contents.contains(text));
        for text in &contents {
            if self.sense.known(text).is_none() {
                let Some(meaning) = self.sense.meaning() else {
                    return;
                };
                self.sense.learn(meaning, text);
            }
        }
    }
}
