//! 编程工具的评分与担保。
//!
//! 担保名册随程序带着（`spec/agents.json`）：还没有足够评分的工具，由我们写明凭什么担保。
//! 评分只在用户点的时候去取，也只在用户点的时候送出。
//!
//! 打一次分分两步走：先登录着领一张盲化的票，再隔一段随机的时间，用一条不带账号的新连接投出去。
//! 云端知道哪个账号领过票，也验得出投来的票是真的，对不上这两件事。

use std::collections::BTreeMap;
use std::path::Path;

use gleanit_crypto::{BlindTicket, hex_decode, hex_encode, new_ticket, unblind};
use gleanit_fabric::metadata::{Published, Rating};
use gleanit_types::{GleanItError, Result};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};

use crate::daemon::{SharedDaemonCore, now_unix_ms, write_private_file_atomic};
use crate::network_account::{Command, Reply, StandingCall, StandingReply};

const FILE: &str = "standing/ratings.json";
const REGISTER: &str = include_str!("../../../spec/agents.json");
/// 领票与投票之间隔多久：十分钟到十二小时里随机取。隔得越开，越对不上是谁投的。
const SOONEST_MS: u64 = 10 * 60 * 1000;
const LATEST_MS: u64 = 12 * 60 * 60 * 1000;

#[derive(Clone, Debug, Deserialize)]
struct Register {
    agents: Vec<Vouched>,
    reasons: Vec<Reason>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Vouched {
    id: String,
    name: String,
    vouched_on: String,
    why: Vec<String>,
}

/// 可以勾的理由。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reason {
    pub id: String,
    /// 投票时的二进制位；只在后台用，不随接口送出。
    #[serde(skip_serializing, default)]
    pub bit: u8,
    pub good: bool,
    pub text: String,
}

/// 评分页要的全部内容。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StandingView {
    /// 上一次取评分的时间。没取过为空。
    pub fetched_ms: Option<u64>,
    /// 满多少份才公布。
    pub enough: u32,
    pub reasons: Vec<Reason>,
    pub agents: Vec<AgentStanding>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentStanding {
    pub id: String,
    pub name: String,
    pub vouched_on: String,
    pub why: Vec<String>,
    pub rated: Option<RatedView>,
    pub mine: Option<MineView>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RatedView {
    pub total: u32,
    pub scores: [u32; 5],
    pub score: f64,
    /// 有人勾过的理由，多的在前。
    pub reasons: Vec<CountedReason>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountedReason {
    pub text: String,
    pub good: bool,
    pub count: u32,
}

/// 我打的那一份。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MineView {
    pub score: u8,
    pub reasons: Vec<String>,
    /// 还没送出时，最晚什么时候送出；送出之后为空。
    pub send_by_ms: Option<u64>,
    pub sent: bool,
    /// 没送成的原因。
    pub problem: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    published: Option<Published>,
    #[serde(default)]
    fetched_ms: Option<u64>,
    #[serde(default)]
    mine: BTreeMap<String, Mine>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Mine {
    season: String,
    score: u8,
    reasons: u8,
    input: String,
    /// 领票途中断了，凭它再要一次同一张；拆盲之后就删掉。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    blind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    blinded: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output: Option<String>,
    #[serde(default)]
    send_at_ms: Option<u64>,
    #[serde(default)]
    sent: bool,
    #[serde(default)]
    problem: Option<String>,
}

fn refused(detail: impl Into<String>) -> GleanItError {
    GleanItError::PermissionDenied {
        detail: detail.into(),
    }
}

fn register() -> Result<Register> {
    serde_json::from_str(REGISTER).map_err(|e| GleanItError::SerializationError {
        detail: format!("担保名册读不懂：{e}"),
    })
}

fn load(home: &Path) -> Saved {
    std::fs::read(home.join(FILE))
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

fn save(home: &Path, saved: &Saved) -> Result<()> {
    let raw = serde_json::to_vec_pretty(saved).map_err(|e| GleanItError::SerializationError {
        detail: format!("评分写不出来：{e}"),
    })?;
    write_private_file_atomic(&home.join(FILE), &raw)
}

fn bytes<const N: usize>(text: &str) -> Result<[u8; N]> {
    hex_decode("评分票据", text)?
        .try_into()
        .map_err(|_| refused("评分票据的长短不对。"))
}

fn view(saved: &Saved) -> Result<StandingView> {
    let register = register()?;
    let published = saved.published.as_ref();
    let agents = register
        .agents
        .into_iter()
        .map(|agent| {
            let rated = published
                .and_then(|all| all.agents.iter().find(|item| item.id == agent.id))
                .and_then(|item| item.rated.as_ref())
                .map(|rated| {
                    let mut reasons: Vec<CountedReason> = register
                        .reasons
                        .iter()
                        .filter_map(|reason| {
                            let count = *rated.reasons.get(&reason.id)?;
                            (count > 0).then(|| CountedReason {
                                text: reason.text.clone(),
                                good: reason.good,
                                count,
                            })
                        })
                        .collect();
                    reasons.sort_by_key(|reason| std::cmp::Reverse(reason.count));
                    RatedView {
                        total: rated.total,
                        scores: rated.scores,
                        score: rated.score,
                        reasons,
                    }
                });
            let mine = saved.mine.get(&agent.id).map(|mine| MineView {
                score: mine.score,
                reasons: register
                    .reasons
                    .iter()
                    .filter(|reason| mine.reasons & reason.bit != 0)
                    .map(|reason| reason.id.clone())
                    .collect(),
                send_by_ms: mine.send_at_ms,
                sent: mine.sent,
                problem: mine.problem.clone(),
            });
            AgentStanding {
                id: agent.id,
                name: agent.name,
                vouched_on: agent.vouched_on,
                why: agent.why,
                rated,
                mine,
            }
        })
        .collect();
    Ok(StandingView {
        fetched_ms: saved.fetched_ms,
        enough: published.map_or(20, |all| all.enough),
        reasons: register.reasons,
        agents,
    })
}

impl SharedDaemonCore {
    fn ask_standing(&self, call: StandingCall) -> Result<StandingReply> {
        let account = self
            .account
            .get()
            .ok_or_else(|| refused("后台程序还没准备好，等几秒再试。"))?;
        match account
            .call(Command::Standing(call))
            .map_err(|_| refused("现在忙着同步，等几秒再试。"))?
        {
            Reply::Standing(StandingReply::Refused(why)) => Err(refused(why)),
            Reply::Standing(reply) => Ok(reply),
            _ => Err(refused("评分没有得到回答。")),
        }
    }

    fn fetch_standing(&self, saved: &mut Saved) -> Result<()> {
        if let StandingReply::Published(published) = self.ask_standing(StandingCall::Fetch)? {
            saved.published = Some(*published);
            saved.fetched_ms = Some(now_unix_ms());
        }
        Ok(())
    }

    /// 各个工具的担保与评分。`refresh` 为真才去取新的。
    pub(crate) fn agent_standing(&self, refresh: bool) -> Result<StandingView> {
        let home = &self.config.gleanit_home;
        let mut saved = load(home);
        if refresh {
            self.fetch_standing(&mut saved)?;
            save(home, &saved)?;
        }
        view(&saved)
    }

    /// 打一份分，或者改主意。领到票以后随机等一阵再投。
    pub(crate) fn rate_agent(
        &self,
        agent: &str,
        score: u8,
        reasons: &[String],
    ) -> Result<StandingView> {
        let known = register()?;
        if !known.agents.iter().any(|item| item.id == agent) {
            return Err(refused("担保名册里没有这个工具，现在还不能给它打分。"));
        }
        if !(1..=5).contains(&score) {
            return Err(refused("分数是 1 到 5。"));
        }
        let mut bits = 0;
        for id in reasons {
            bits |= known
                .reasons
                .iter()
                .find(|reason| &reason.id == id)
                .ok_or_else(|| refused(format!("没有这条理由：{id}")))?
                .bit;
        }
        let home = &self.config.gleanit_home;
        let mut saved = load(home);
        // 盖章用的公钥要先从不带账号的连接上取到：领票时若换了一把，拆盲就会发现。
        self.fetch_standing(&mut saved)?;
        let published = saved
            .published
            .clone()
            .ok_or_else(|| refused("没有取到公布的评分。"))?;
        let key = published
            .agents
            .iter()
            .find(|item| item.id == agent)
            .and_then(|item| item.keys.get(&published.season))
            .ok_or_else(|| refused("评分服务还不认识这个工具。"))?;
        let mut mine = match saved.mine.remove(agent) {
            Some(mine) if mine.season == published.season => mine,
            _ => {
                let ticket = new_ticket();
                Mine {
                    season: published.season.clone(),
                    score,
                    reasons: bits,
                    input: hex_encode(&ticket.input),
                    blind: Some(hex_encode(&ticket.blind)),
                    blinded: Some(hex_encode(&ticket.blinded)),
                    output: None,
                    send_at_ms: None,
                    sent: false,
                    problem: None,
                }
            }
        };
        (mine.score, mine.reasons, mine.problem) = (score, bits, None);
        if let (Some(blind), Some(blinded)) = (mine.blind.clone(), mine.blinded.clone()) {
            // 先存下再去领：回复丢了，凭同一个盲化值还能要回同一张。
            saved.mine.insert(String::from(agent), mine.clone());
            save(home, &saved)?;
            let StandingReply::Stamped(stamped) = self.ask_standing(StandingCall::Ticket {
                agent: String::from(agent),
                blinded: blinded.clone(),
            })?
            else {
                return Err(refused("评分没有得到回答。"));
            };
            if stamped.season != mine.season {
                return Err(refused("正好换季，再点一次。"));
            }
            let output = unblind(
                &BlindTicket {
                    input: bytes(&mine.input)?,
                    blind: bytes(&blind)?,
                    blinded: bytes(&blinded)?,
                },
                &bytes(&stamped.evaluated)?,
                &bytes(&stamped.proof)?,
                &bytes(key)?,
            )?;
            mine.output = Some(hex_encode(&output));
            (mine.blind, mine.blinded) = (None, None);
        }
        mine.send_at_ms =
            Some(now_unix_ms() + SOONEST_MS + OsRng.next_u64() % (LATEST_MS - SOONEST_MS));
        mine.sent = false;
        saved.mine.insert(String::from(agent), mine);
        save(home, &saved)?;
        view(&saved)
    }

    /// 还没送出的不送了。送出去的收不回，可以改分。
    pub(crate) fn withhold_rating(&self, agent: &str) -> Result<StandingView> {
        let home = &self.config.gleanit_home;
        let mut saved = load(home);
        if let Some(mine) = saved.mine.get_mut(agent) {
            mine.send_at_ms = None;
        }
        save(home, &saved)?;
        view(&saved)
    }

    /// 把到了时间的投出去。
    pub(crate) fn send_due_ratings(&self) -> Result<()> {
        let home = &self.config.gleanit_home;
        let now = now_unix_ms();
        let due: Vec<(String, Mine)> = load(home)
            .mine
            .into_iter()
            .filter(|(_, mine)| mine.send_at_ms.is_some_and(|at| at <= now))
            .collect();
        for (agent, mine) in due {
            let Some(output) = mine.output.clone() else {
                continue;
            };
            let answer = self.ask_standing(StandingCall::Rate(Rating {
                agent: agent.clone(),
                season: mine.season.clone(),
                input: mine.input.clone(),
                output,
                score: mine.score,
                reasons: mine.reasons,
            }));
            let mut saved = load(home);
            let Some(kept) = saved.mine.get_mut(&agent) else {
                continue;
            };
            // 送的途中又改了主意：留给下一次。
            if kept.send_at_ms != mine.send_at_ms {
                continue;
            }
            match answer {
                Ok(_) => (kept.sent, kept.send_at_ms, kept.problem) = (true, None, None),
                Err(err) => {
                    kept.problem = Some(match err {
                        GleanItError::PermissionDenied { detail } => detail,
                        other => other.to_string(),
                    });
                    kept.send_at_ms = Some(now_unix_ms() + SOONEST_MS);
                }
            }
            save(home, &saved)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn everyone_on_the_register_says_why_and_every_reason_has_its_own_bit() {
        let register = register().unwrap();
        assert!(
            register
                .agents
                .iter()
                .all(|agent| !agent.why.is_empty() && agent.vouched_on.len() == 10)
        );
        let bits = register
            .reasons
            .iter()
            .fold(0_u8, |all, reason| all ^ reason.bit);
        assert_eq!(bits, 127);
        assert_eq!(register.reasons.len(), 7);
        for host in ["claude-code", "codex", "opencode", "dsh"] {
            assert!(register.agents.iter().any(|agent| agent.id == host));
        }
    }

    #[test]
    fn a_new_agent_is_vouched_for_until_there_are_enough_ratings() {
        let mut saved = Saved::default();
        let fresh = view(&saved).unwrap();
        assert!(fresh.agents.iter().all(|agent| agent.rated.is_none()));
        saved.published = Some(
            serde_json::from_value(serde_json::json!({
                "season": "2026Q4", "since": "2026Q1", "enough": 20,
                "agents": [
                    { "id": "codex", "keys": {}, "rated": {
                        "total": 21, "scores": [1, 0, 0, 0, 20], "score": 3.9,
                        "reasons": { "listens": 3, "pushy": 9, "honest": 0 } } },
                    { "id": "opencode", "keys": {}, "rated": null },
                ],
            }))
            .unwrap(),
        );
        let now = view(&saved).unwrap();
        let of = |id: &str| now.agents.iter().find(|agent| agent.id == id).unwrap();
        let reasons: Vec<&str> = of("codex")
            .rated
            .as_ref()
            .unwrap()
            .reasons
            .iter()
            .map(|reason| reason.text.as_str())
            .collect();
        assert_eq!(reasons, ["老在推着我", "听得进纠正"]);
        assert!(of("opencode").rated.is_none() && !of("opencode").why.is_empty());
    }
}
