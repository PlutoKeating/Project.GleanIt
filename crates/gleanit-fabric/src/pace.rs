//! 一台一直开着的设备多久问云端一次。
//!
//! 有事发生（登录、换网络、连接断开或接上、用户打开界面）时问得勤，之后逐渐放慢。
//! 稳定时每 5 分钟读一次名册；有连不上的设备时，同一个 Agent 的设备每 5 分钟在同一时刻碰头一次。
//! 勤的那部分有每天的份额，用完就只按稳定的节奏走，所以一天的总数有上限。
use gleanit_types::DeviceId;
use std::collections::BTreeSet;

const DAY_MS: u64 = 86_400_000;
/// 会合以 10 秒为一格，与 `gleanit-api` 相同。
const SLOT_MS: u64 = 10_000;
/// 每 30 格（5 分钟）碰头一次。
const WINDOW: u64 = 30;
/// 一次碰头里先报到，再约这么多轮。
const ROUNDS: u64 = 2;
/// 一件事发生后，勤快这么久。
const EAGER_MS: u64 = 6 * 60_000;
/// 勤快时隔这么久重新报到，与云端保留的时长留出余量。
const ANNOUNCE_MS: u64 = 30_000;
const SOONEST_MS: u64 = 5_000;
const LATEST_MS: u64 = 5 * 60_000;
const ROSTER_ALLOWANCE: u32 = 100;
const DIRECT_ALLOWANCE: u32 = 200;

struct Allowance {
    limit: u32,
    left: u32,
    day: u64,
}
impl Allowance {
    const fn new(limit: u32) -> Self {
        Self {
            limit,
            left: limit,
            day: 0,
        }
    }
    fn left(&mut self, now_ms: u64) -> bool {
        let day = now_ms / DAY_MS;
        if day != self.day {
            (self.day, self.left) = (day, self.limit);
        }
        self.left > 0
    }
    fn spend(&mut self) {
        self.left = self.left.saturating_sub(1);
    }
}

/// 读名册的节奏。
pub struct RosterPace {
    event_ms: u64,
    last_ms: Option<u64>,
    extra: Allowance,
}
impl Default for RosterPace {
    fn default() -> Self {
        Self {
            event_ms: 0,
            last_ms: None,
            extra: Allowance::new(ROSTER_ALLOWANCE),
        }
    }
}
impl RosterPace {
    pub fn event(&mut self, now_ms: u64) {
        self.event_ms = now_ms;
    }
    /// `hurry`：正在配对，保持最勤。
    pub fn due(&mut self, now_ms: u64, hurry: bool) -> bool {
        let Some(last) = self.last_ms else {
            return true;
        };
        let since = now_ms.saturating_sub(last);
        if since >= LATEST_MS {
            return true;
        }
        if hurry {
            return since >= SOONEST_MS;
        }
        let gap = if last <= self.event_ms {
            SOONEST_MS
        } else {
            ((last - self.event_ms) / 2).clamp(SOONEST_MS, LATEST_MS)
        };
        since >= gap && self.extra.left(now_ms)
    }
    /// 没问成：什么时候再试由失败的退避决定。
    pub fn failed(&mut self) {
        self.last_ms = None;
    }
    pub fn asked(&mut self, now_ms: u64) {
        if self
            .last_ms
            .is_some_and(|last| now_ms.saturating_sub(last) < LATEST_MS)
        {
            self.extra.spend();
        }
        self.last_ms = Some(now_ms);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    Nothing,
    /// 报到：把自己现在的地址交给云端。
    Announce,
    /// 约这一台。
    Meet(DeviceId),
}

/// 约对端打洞的节奏。没有连不上的设备就一次也不问。
pub(crate) struct DirectPace {
    phase: u64,
    event_ms: Option<u64>,
    announced_ms: Option<u64>,
    slot: Option<u64>,
    cursor: usize,
    extra: Allowance,
}
impl DirectPace {
    /// `phase` 由 Agent 决定：它的几台设备相同，不同的人错开。
    pub(crate) fn new(phase: u64) -> Self {
        Self {
            phase: phase % WINDOW,
            event_ms: None,
            announced_ms: None,
            slot: None,
            cursor: 0,
            extra: Allowance::new(DIRECT_ALLOWANCE),
        }
    }
    /// 地址或名册变了，或者有人在等：重新报到。
    pub(crate) fn event(&mut self, now_ms: u64) {
        self.event_ms = Some(now_ms);
        self.announced_ms = None;
    }
    /// 报到没送到，隔几秒再试。
    pub(crate) fn not_announced(&mut self, now_ms: u64) {
        self.announced_ms = Some((now_ms + SOONEST_MS).saturating_sub(ANNOUNCE_MS));
    }
    /// 反复调用，直到得到 `Nothing` 或 `Meet`。`pending` 是连不上的设备，`ready` 是其中可以马上再试的。
    pub(crate) fn next(
        &mut self,
        now_ms: u64,
        me: DeviceId,
        members: &BTreeSet<DeviceId>,
        pending: &[DeviceId],
        ready: &[DeviceId],
    ) -> Ask {
        if pending.is_empty() {
            return Ask::Nothing;
        }
        let slot = now_ms / SLOT_MS;
        let (window, step) = ((slot + self.phase) / WINDOW, (slot + self.phase) % WINDOW);
        if step <= ROUNDS && self.slot != Some(slot) {
            self.slot = Some(slot);
            if step == 0 {
                self.announced_ms = Some(now_ms);
                return Ask::Announce;
            }
            if let Some(peer) = partner(me, members, window * ROUNDS + step - 1)
                && pending.contains(&peer)
            {
                return Ask::Meet(peer);
            }
        }
        let eager = self
            .event_ms
            .is_some_and(|at| now_ms.saturating_sub(at) < EAGER_MS);
        if !eager || !self.extra.left(now_ms) {
            return Ask::Nothing;
        }
        if self
            .announced_ms
            .is_none_or(|at| now_ms.saturating_sub(at) >= ANNOUNCE_MS)
        {
            self.extra.spend();
            self.announced_ms = Some(now_ms);
            return Ask::Announce;
        }
        if ready.is_empty() {
            return Ask::Nothing;
        }
        self.extra.spend();
        self.cursor = self.cursor.wrapping_add(1);
        Ask::Meet(ready[self.cursor % ready.len()])
    }
}

/// 循环赛的排法：第 `round` 轮里编号之和同余的两台配对。每台每轮至多一个对手，
/// 轮数走完一圈，每两台都碰过一次；双方各自算，得到同一个答案。
fn partner(me: DeviceId, members: &BTreeSet<DeviceId>, round: u64) -> Option<DeviceId> {
    let count = members.len();
    let mine = members.iter().position(|device| *device == me)?;
    let round = usize::try_from(round % count as u64).ok()?;
    let other = (round + count - mine) % count;
    (other != mine).then(|| members.iter().nth(other).copied())?
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::registry_witness::discovery::DirectWait;
    use std::{
        collections::BTreeMap,
        time::{Duration, Instant},
    };

    const START: u64 = 1_800_000_000_000 / DAY_MS * DAY_MS;

    fn devices(count: u128) -> BTreeSet<DeviceId> {
        (1..=count)
            .map(|n| {
                serde_json::from_value(serde_json::json!(uuid::Uuid::from_u128(n).to_string()))
                    .unwrap()
            })
            .collect()
    }

    /// 一整天里会合的请求数：对端一直离线，每次约都失败。节拍与线上循环相同，2 秒一次。
    fn direct_day(count: u128, events: &[u64]) -> u32 {
        let members = devices(count);
        let me = *members.first().unwrap();
        let pending: Vec<_> = members.iter().copied().skip(1).collect();
        let mut pace = DirectPace::new(7);
        let mut waits = BTreeMap::<DeviceId, DirectWait>::new();
        let (origin, mut asked) = (Instant::now(), 0);
        for tick in 0..DAY_MS / 2_000 {
            let now = START + tick * 2_000;
            let at = origin + Duration::from_millis(tick * 2_000);
            if events.contains(&(tick * 2)) {
                pace.event(now);
                waits.clear();
            }
            loop {
                let ready: Vec<_> = pending
                    .iter()
                    .copied()
                    .filter(|peer| waits.get(peer).is_none_or(|wait| wait.ready(at)))
                    .collect();
                match pace.next(now, me, &members, &pending, &ready) {
                    Ask::Nothing => break,
                    Ask::Announce => asked += 1,
                    Ask::Meet(peer) => {
                        asked += 1;
                        waits.entry(peer).or_default().failed(at);
                        break;
                    }
                }
            }
        }
        asked
    }

    fn roster_day(events: &[u64]) -> u32 {
        let (mut pace, mut asked) = (RosterPace::default(), 0);
        for tick in 0..DAY_MS / 5_000 {
            let now = START + tick * 5_000;
            if events.contains(&(tick * 5)) {
                pace.event(now);
            }
            if pace.due(now, false) {
                pace.asked(now);
                asked += 1;
            }
        }
        asked
    }

    #[test]
    fn a_device_that_is_always_on_stays_under_fifteen_hundred_requests_a_day() {
        // STUN 清单一天取一次。
        let day = |count, events: &[u64]| direct_day(count, events) + roster_day(events) + 1;
        let once = day(2, &[0]);
        assert!(once <= 900, "两台设备、另一台一直关着：{once}");
        for count in [2, 3, 5, 12] {
            // 每 10 分钟就出一次事，是远超平常的坏网络。
            let restless: Vec<u64> = (0..144).map(|n| n * 600).collect();
            let worst = day(count, &restless);
            assert!(worst <= 1_500, "{count} 台设备：{worst}");
        }
    }

    #[test]
    fn nobody_missing_means_no_meeting_requests() {
        let members = devices(3);
        let me = *members.first().unwrap();
        let mut pace = DirectPace::new(0);
        pace.event(START);
        for tick in 0..1_000 {
            assert_eq!(
                pace.next(START + tick * 2_000, me, &members, &[], &[]),
                Ask::Nothing
            );
        }
        assert!((280..=310).contains(&roster_day(&[0])));
    }

    #[test]
    fn two_quiet_devices_still_find_each_other_every_few_minutes() {
        for count in [2, 3, 6] {
            let members = devices(count);
            let mut met = BTreeSet::new();
            let mut paces: Vec<_> = members.iter().map(|me| (*me, DirectPace::new(3))).collect();
            let windows = count.div_ceil(2) as u64;
            for tick in 0..windows * 150 {
                let now = START + tick * 2_000;
                let mut asks = BTreeMap::new();
                for (me, pace) in &mut paces {
                    let others: Vec<_> = members.iter().copied().filter(|d| d != me).collect();
                    while let Ask::Meet(peer) = pace.next(now, *me, &members, &others, &[]) {
                        asks.insert(*me, peer);
                    }
                }
                for (me, peer) in &asks {
                    assert_eq!(asks.get(peer), Some(me), "双方在同一格里约对方");
                    met.insert((*me.min(peer), *me.max(peer)));
                }
            }
            let every = usize::try_from(count * (count - 1) / 2).unwrap();
            assert_eq!(met.len(), every, "{count} 台设备都碰过一次");
        }
    }

    #[test]
    fn an_event_brings_the_next_question_within_seconds() {
        let mut pace = RosterPace::default();
        assert!(pace.due(START, false));
        pace.asked(START);
        let quiet = START + 3_600_000;
        pace.asked(quiet);
        assert!(!pace.due(quiet + 60_000, false));
        assert!(pace.due(quiet + 60_000, true), "配对时保持最勤");
        pace.event(quiet + 60_000);
        assert!(pace.due(quiet + 60_000, false));
        pace.asked(quiet + 60_000);
        assert!(!pace.due(quiet + 62_000, false));
        assert!(pace.due(quiet + 65_000, false));
    }
}
