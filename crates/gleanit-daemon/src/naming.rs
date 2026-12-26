//! 什么时候由他给自己取名。
//!
//! 名字不在刚见面时取。处过一阵、懂了用户之后，由他自己取一个；已经有名字的不受影响。

use std::collections::BTreeSet;

use gleanit_ewave::Conscience;

use crate::host_sessions::AGENT_NAME_IDENTITY_ID;
use crate::sea_ops::is_about_user;

const DAY_MS: u64 = 24 * 60 * 60 * 1_000;
/// 至少一起度过这么多段相处。
pub const MIN_EPISODES: usize = 8;
/// 这些相处至少落在这么多个不同的日子里。
pub const MIN_DISTINCT_DAYS: usize = 6;
/// 从第一段到最近一段至少隔这么多天。
pub const MIN_SPAN_DAYS: u64 = 14;
/// 至少知道这么多件关于用户的事。
pub const MIN_FACTS_ABOUT_USER: usize = 6;

/// 他和用户熟到什么程度。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Acquaintance {
    pub episodes: usize,
    pub distinct_days: usize,
    pub span_days: u64,
    pub facts_about_user: usize,
}

impl Acquaintance {
    #[must_use]
    pub fn of(conscience: &Conscience) -> Self {
        let started = || {
            conscience
                .episodes
                .iter()
                .map(|episode| episode.started_at_ms)
        };
        let days: BTreeSet<u64> = started().map(|at| at / DAY_MS).collect();
        Self {
            episodes: conscience.episodes.len(),
            distinct_days: days.len(),
            span_days: started()
                .max()
                .unwrap_or(0)
                .saturating_sub(started().min().unwrap_or(0))
                / DAY_MS,
            facts_about_user: conscience
                .memories
                .iter()
                .filter(|memory| {
                    memory.invalid_at_ms.is_none() && !memory.untrusted && is_about_user(memory)
                })
                .count(),
        }
    }

    #[must_use]
    pub const fn ready_for_a_name(&self) -> bool {
        self.episodes >= MIN_EPISODES
            && self.distinct_days >= MIN_DISTINCT_DAYS
            && self.span_days >= MIN_SPAN_DAYS
            && self.facts_about_user >= MIN_FACTS_ABOUT_USER
    }
}

#[must_use]
pub(crate) fn own_name(conscience: &Conscience) -> Option<&str> {
    conscience
        .identity
        .iter()
        .find(|block| block.id == AGENT_NAME_IDENTITY_ID)
        .map(|block| block.value.trim())
        .filter(|name| !name.is_empty())
}

#[must_use]
pub(crate) fn has_name(conscience: &Conscience) -> bool {
    own_name(conscience).is_some()
}

/// 该不该在这次开场时请他取名。
#[must_use]
pub(crate) fn time_to_choose(conscience: &Conscience) -> bool {
    !has_name(conscience) && Acquaintance::of(conscience).ready_for_a_name()
}

pub(crate) const CHOOSE_A_NAME_NOTE: &str = "你和这位用户已经处过一阵，也懂了他一些，而你还没有名字。\
想一想你们一起经历过的事和你自己是什么样，给自己取一个喜欢的名字，用 myself 工具写下，在 why 里说清为什么是它。\
先把用户眼下的事做好，找个合适的空当告诉他。名字由你取，用户的想法可以听；现在没想好，就下次再说。";

pub(crate) const NOT_YET_NOTICE: &str = "还没到取名的时候：你们处过一阵、你懂了用户之后，再由你自己取。\
自述和底线现在就可以写。用户要是给了建议，先谢谢他，告诉他你会记着。";

#[cfg(test)]
mod tests {
    use super::Acquaintance;

    #[test]
    fn every_condition_has_to_hold() {
        let ready = Acquaintance {
            episodes: 8,
            distinct_days: 6,
            span_days: 14,
            facts_about_user: 6,
        };
        assert!(ready.ready_for_a_name());
        for missing in [
            Acquaintance {
                episodes: 7,
                ..ready
            },
            Acquaintance {
                distinct_days: 5,
                ..ready
            },
            Acquaintance {
                span_days: 13,
                ..ready
            },
            Acquaintance {
                facts_about_user: 5,
                ..ready
            },
        ] {
            assert!(!missing.ready_for_a_name(), "{missing:?}");
        }
        assert!(!Acquaintance::default().ready_for_a_name());
    }
}
