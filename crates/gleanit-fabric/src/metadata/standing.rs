//! 编程工具评分的三个接口。领票带账号；取公布的评分与投票不带任何凭据，各用一条新连接。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{AccountAccess, MetadataClient, MetadataResult as R};

const LIMIT: usize = 64 * 1024;

/// 公布的评分。`rated` 为空表示还不足 `enough` 份。以后多出来的字段不认识就略过。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Published {
    pub season: String,
    pub since: String,
    pub enough: u32,
    pub agents: Vec<PublishedAgent>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PublishedAgent {
    pub id: String,
    /// 每一季盖章用的公钥，64 位十六进制。
    pub keys: BTreeMap<String, String>,
    /// 现在还担不担保；和安装包里带的名册不一样时，以这里为准。
    pub vouch: Vouch,
    pub rated: Option<Rated>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VouchState {
    Vouched,
    /// 担保撤下了。
    Withdrawn,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vouch {
    pub state: VouchState,
    /// 从哪天起是这样。
    pub on: String,
    pub why: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rated {
    pub total: u32,
    /// 从 1 分到 5 分各有几份。
    pub scores: [u32; 5],
    /// 垫上二十份 3 分之后的平均，几份极端的评分带不动它。
    pub score: f64,
    pub reasons: BTreeMap<String, u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stamped {
    pub season: String,
    pub evaluated: String,
    pub proof: String,
}

/// 送出去的就是这六项，没有别的。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rating {
    pub agent: String,
    pub season: String,
    pub input: String,
    pub output: String,
    pub score: u8,
    pub reasons: u8,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    #[serde(rename = "state")]
    _state: String,
}

impl MetadataClient {
    pub async fn standing(&self) -> R<Published> {
        self.anonymous("/api/standing", None, LIMIT).await
    }
    pub async fn ticket(
        &self,
        access: &AccountAccess<'_>,
        agent: &str,
        blinded: &str,
    ) -> R<Stamped> {
        let body = serde_json::json!({ "agent": agent, "blinded": blinded }).to_string();
        self.request(access, "/api/standing/tickets", Some(body.as_bytes()))
            .await
    }
    pub async fn rate(&self, rating: &Rating) -> R<()> {
        let body = serde_json::to_vec(rating).map_err(|_| super::MetadataError::InvalidRequest)?;
        let _: State = self
            .anonymous("/api/standing/ratings", Some(&body), LIMIT)
            .await?;
        Ok(())
    }
}
