//! 来历：每一条记下的东西，都说得出是谁、在哪里、怎么留下的。

use gleanit_ewave::ProvenanceRecord;

use crate::sea_governance::MemorySource;
use crate::sea_ops::{SEA_ACTOR_OWNER, SEA_ACTOR_OWNER_EVIDENCE, SEA_ACTOR_SELF};

const HOSTS: &[(&str, &str)] = &[
    ("claude-code", "Claude Code"),
    ("opencode", "OpenCode"),
    ("codex", "Codex"),
    ("dsh", "DeepSeek Harness"),
];

pub(crate) fn host_display_name(host: &str) -> &str {
    HOSTS
        .iter()
        .find(|(id, _)| *id == host)
        .map_or(host, |(_, name)| name)
}

/// 相处编号写成 `ep-<工具>-<会话>`，工具名里也可能有连字符，按认得的名单对。
fn host_of_episode(episode_id: &str) -> Option<&'static str> {
    let rest = episode_id.strip_prefix("ep-")?;
    HOSTS
        .iter()
        .find(|(id, _)| {
            rest.strip_prefix(id)
                .is_some_and(|tail| tail.starts_with('-'))
        })
        .map(|(_, name)| *name)
}

/// 从来历记录说出一句人话。
pub(crate) fn origin_of(provenance: &ProvenanceRecord) -> MemorySource {
    let written_by = provenance.written_by.as_str();
    let sources = &provenance.source_event_ids;
    // 早先有些条目没写来源，但留下了是谁提议的。
    let source = sources
        .first()
        .map(String::as_str)
        .or_else(|| {
            provenance
                .model
                .as_ref()
                .map(|model| model.reference.as_str())
        })
        .unwrap_or_default();
    let product = provenance
        .dependencies
        .first()
        .map(|dependency| dependency.product.as_str())
        .unwrap_or_else(|| source.split(':').next().unwrap_or_default());
    let (kind, label) = if product == "sayit" {
        ("sayit", String::from("来自你在 SayIt 里说的话"))
    } else if product == "jellit" {
        ("jellit", String::from("来自你在 JellIt 里交给他的事"))
    } else if let Some(rest) = source.strip_prefix("import:") {
        let batch = rest.split(':').next().unwrap_or_default();
        ("import", format!("你带进来的笔记（批次 {batch}）"))
    } else if written_by.contains("import") || source.starts_with("v1") {
        ("import", String::from("从 V1 导入"))
    } else if source == "explore" || source.starts_with("explore:") {
        ("explore", String::from("他自己读到的"))
    } else if source == "governance" {
        ("owner", String::from("你在管理页里写的"))
    } else if source.starts_with("ep-") {
        let label = match (sources.len(), host_of_episode(source)) {
            (1, Some(host)) => format!("他回想你们在 {host} 里的一段相处时留下的"),
            (1, None) => String::from("他回想你们的一段相处时留下的"),
            (count, _) => format!("他在你们的 {count} 段相处里都看到了，才留下的"),
        };
        ("reflection", label)
    } else if let Some(host) = source.strip_prefix("host:") {
        let host = host_display_name(host.split('/').next().unwrap_or(host));
        match written_by {
            SEA_ACTOR_OWNER => ("owner", format!("你在 {host} 里说的")),
            SEA_ACTOR_OWNER_EVIDENCE => ("owner_evidence", format!("来自你在 {host} 里的原话")),
            SEA_ACTOR_SELF => ("self", format!("他自己在 {host} 里写下的")),
            _ => ("host", format!("{host} 里的模型记下的")),
        }
    } else {
        match written_by {
            SEA_ACTOR_OWNER => ("owner", String::from("你亲手写的")),
            SEA_ACTOR_SELF => ("self", String::from("他自己写下的")),
            "genesis" => ("system", String::from("出厂就有的")),
            _ => ("host", String::from("早先的版本记下的，没有留下更细的来历")),
        }
    };
    MemorySource {
        kind: String::from(kind),
        label,
    }
}

#[cfg(test)]
mod tests {
    use super::origin_of;
    use gleanit_ewave::{ModelRef, ModelRole, ProvenanceRecord, SourceDependency};

    fn record(written_by: &str, sources: &[&str]) -> ProvenanceRecord {
        ProvenanceRecord {
            written_by: String::from(written_by),
            at_ms: 1,
            source_event_ids: sources.iter().map(|s| String::from(*s)).collect(),
            model: None,
            supersedes: None,
            dependencies: Vec::new(),
        }
    }

    #[test]
    fn every_way_in_has_an_origin_a_person_can_read() {
        for (written_by, sources, kind, says) in [
            (
                "owner",
                vec!["host:claude-code/s1"],
                "owner",
                "你在 Claude Code 里说的",
            ),
            (
                "owner_evidence",
                vec!["host:codex/s1"],
                "owner_evidence",
                "Codex",
            ),
            (
                "agent_reflection",
                vec!["host:dsh/s1"],
                "host",
                "DeepSeek Harness",
            ),
            (
                "agent_reflection",
                vec!["ep-claude-code-abc"],
                "reflection",
                "Claude Code",
            ),
            (
                "agent_reflection",
                vec!["ep-codex-a", "ep-dsh-b"],
                "reflection",
                "2 段相处",
            ),
            ("agent_reflection", vec!["explore"], "explore", "读到"),
            ("agent_reflection", vec!["sayit:slice-1"], "sayit", "SayIt"),
            ("owner", vec!["governance"], "owner", "管理页"),
            ("import", vec!["import:b1:notes"], "import", "b1"),
            ("self", vec!["host:opencode/s"], "self", "OpenCode"),
            ("genesis", vec![], "system", "出厂"),
        ] {
            let origin = origin_of(&record(written_by, &sources));
            assert_eq!(origin.kind, kind, "{written_by} {sources:?}");
            assert!(origin.label.contains(says), "{}", origin.label);
        }
    }

    #[test]
    fn entries_from_earlier_versions_recover_what_they_can() {
        let mut old = record("agent_reflection", &[]);
        assert_eq!(origin_of(&old).kind, "host");
        old.model = Some(ModelRef {
            role: ModelRole::Primary,
            reference: String::from("explore"),
            provider_hash: None,
            model_hash: None,
            params_b: None,
            is_on_device_small: false,
        });
        assert_eq!(origin_of(&old).kind, "explore", "没写来源时看是谁提议的");
        old.dependencies.push(SourceDependency {
            product: String::from("jellit"),
            account_hash: None,
            object_id: String::from("item-1"),
            revision: 1,
            snapshot_sha256: None,
        });
        assert_eq!(origin_of(&old).kind, "jellit");
    }
}
