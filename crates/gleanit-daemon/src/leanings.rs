//! 正在成形的看法。
//!
//! 核心价值要在几段互不相干的相处里都看得到才会沉淀。一次回想只看得到一段，所以证据要跨回想累积：
//! 同一个看法再次出现时归到同一条，攒够了再交给仲裁器。只在本机，记在回想的账本里。

use std::collections::BTreeSet;

use gleanit_ewave::lexical_terms;
use serde::{Deserialize, Serialize};

/// 攒到几段相处才交给仲裁器判断。
pub(crate) const READY_EPISODES: usize = 5;
/// 同时留着的看法最多这么多条；满了丢掉证据最少、最久没动静的。
const MAX_LEANINGS: usize = 40;
/// 这么久没有再出现，就不再算正在成形。
const FADE_MS: u64 = 180 * 24 * 60 * 60 * 1_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Leaning {
    pub id: String,
    pub statement: String,
    /// 在哪几段相处里各自看到过一次，按看到的先后。
    pub episodes: Vec<String>,
    pub last_seen_ms: u64,
}

/// 两句话说的是不是同一个意思：共同的词占到两边合起来的一半。
#[must_use]
pub(crate) fn same_meaning(left: &str, right: &str) -> bool {
    let (left, right): (BTreeSet<String>, BTreeSet<String>) =
        (lexical_terms(left), lexical_terms(right));
    let shared = left.intersection(&right).count();
    shared >= 2 && shared * 2 >= left.union(&right).count()
}

/// 说的是不是同一件事：两个字以上的词至少有两个相同。
#[must_use]
pub(crate) fn same_subject(left: &str, right: &str) -> bool {
    let words = |text: &str| -> BTreeSet<String> {
        lexical_terms(text)
            .into_iter()
            .filter(|word| word.chars().count() >= 2)
            .collect()
    };
    words(left).intersection(&words(right)).count() >= 2
}

/// 又看到一次。`known_id` 是模型认出的那一条；没认出时按意思对。返回这条看法现在的样子。
pub(crate) fn seen_again(
    leanings: &mut Vec<Leaning>,
    known_id: Option<&str>,
    statement: &str,
    episode_id: &str,
    now_ms: u64,
) -> Leaning {
    leanings.retain(|leaning| now_ms.saturating_sub(leaning.last_seen_ms) < FADE_MS);
    let at = known_id
        .and_then(|id| leanings.iter().position(|leaning| leaning.id == id))
        .or_else(|| {
            leanings
                .iter()
                .position(|leaning| same_meaning(&leaning.statement, statement))
        });
    if let Some(leaning) = at.and_then(|at| leanings.get_mut(at)) {
        if !leaning.episodes.iter().any(|known| known == episode_id) {
            leaning.episodes.push(String::from(episode_id));
        }
        leaning.last_seen_ms = now_ms;
        return leaning.clone();
    }
    if leanings.len() >= MAX_LEANINGS
        && let Some(weakest) = leanings
            .iter()
            .enumerate()
            .min_by_key(|(_, leaning)| (leaning.episodes.len(), leaning.last_seen_ms))
            .map(|(at, _)| at)
    {
        leanings.remove(weakest);
    }
    let fresh = Leaning {
        id: format!("val-{}", uuid::Uuid::new_v4().simple()),
        statement: String::from(statement),
        episodes: vec![String::from(episode_id)],
        last_seen_ms: now_ms,
    };
    leanings.push(fresh.clone());
    fresh
}

#[cfg(test)]
mod tests {
    use super::{MAX_LEANINGS, same_meaning, seen_again};

    #[test]
    fn the_same_belief_gathers_evidence_across_reflections() {
        let mut leanings = Vec::new();
        let first = seen_again(&mut leanings, None, "拿不准的事要先查证再开口", "ep-1", 1);
        let again = seen_again(
            &mut leanings,
            None,
            "先查证再开口，拿不准的事不乱说",
            "ep-2",
            2,
        );
        assert_eq!(first.id, again.id, "换了语序还是同一个看法");
        let named = seen_again(&mut leanings, Some(&first.id), "说话要有出处", "ep-3", 3);
        assert_eq!(named.id, first.id, "模型认出是同一条就归到同一条");
        let repeat = seen_again(&mut leanings, Some(&first.id), "说话要有出处", "ep-3", 4);
        assert_eq!(
            repeat.episodes,
            ["ep-1", "ep-2", "ep-3"],
            "同一段相处只算一次"
        );
        let other = seen_again(
            &mut leanings,
            None,
            "朋友难过时先陪着，不急着给办法",
            "ep-3",
            5,
        );
        assert_ne!(other.id, first.id);
        assert!(!same_meaning("喜欢安静", "讨厌吵闹"));
    }

    #[test]
    fn the_list_stays_bounded_and_keeps_the_strongest() {
        let mut leanings = Vec::new();
        for episode in ["ep-a", "ep-b"] {
            seen_again(
                &mut leanings,
                None,
                "代码评审里先说优点再说问题",
                episode,
                1,
            );
        }
        for n in 0..100 {
            let text = format!("看法甲{n}乙 第{n}条独立主张{n}");
            seen_again(&mut leanings, None, &text, "ep-c", 2 + n);
        }
        assert!(leanings.len() <= MAX_LEANINGS);
        assert!(leanings.iter().any(|leaning| leaning.episodes.len() == 2));
    }
}
