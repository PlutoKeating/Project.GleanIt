//! 让检索图跟着良知走。
//!
//! 良知由签名事件重放得到，是唯一的真相；检索图只是它在本机的索引。这里把索引对齐到
//! 良知：还有效的往事都查得到，不再有效或已抹除的条目不留下任何文字。
//! 重复对齐不产生改动，所以提交之后、收到别的设备的变更之后、启动时都用同一个入口。

use std::collections::{BTreeMap, BTreeSet};

use gleanit_types::Result;

use crate::conscience::Conscience;
use crate::graph::{NodeId, ObserveOptions, SerpentineGraph};

impl SerpentineGraph {
    /// 对齐到 `conscience`，返回是否有改动。
    pub fn align_with_conscience(&mut self, conscience: &Conscience, at_ms: u64) -> Result<bool> {
        let memories: BTreeMap<&str, _> = conscience
            .memories
            .iter()
            .filter(|m| m.invalid_at_ms.is_none())
            .map(|m| (m.id.as_str(), m))
            .collect();
        let values: BTreeSet<&str> = conscience
            .values
            .iter()
            .filter(|v| v.invalid_at_ms.is_none())
            .map(|v| v.id.as_str())
            .collect();

        let mut stale: Vec<NodeId> = Vec::new();
        let mut indexed: BTreeSet<&str> = BTreeSet::new();
        for node in self.nodes.values() {
            let Some(entry) = ["conscience_id", "memory_id"]
                .iter()
                .find_map(|key| node.data.get(*key).and_then(serde_json::Value::as_str))
            else {
                continue;
            };
            match memories.get_key_value(entry) {
                Some((id, memory)) => {
                    if !node.is_valid() {
                        continue;
                    }
                    if node.text.as_deref() == Some(memory.content.as_str()) {
                        indexed.insert(id);
                    } else {
                        stale.push(node.id.clone());
                    }
                }
                None if values.contains(entry) => {}
                None => stale.push(node.id.clone()),
            }
        }
        let missing: Vec<_> = memories
            .values()
            .filter(|m| !indexed.contains(m.id.as_str()))
            .collect();
        let changed = !stale.is_empty() || !missing.is_empty();
        self.redact_nodes(&stale, at_ms)?;
        for memory in missing {
            self.observe(
                serde_json::json!({"memory_id": memory.id}),
                ObserveOptions {
                    // 编号被旧版本的节点占着时另取一个；召回靠 memory_id 回指到条目。
                    id: (!self.has(&memory.id)).then(|| memory.id.clone()),
                    text: Some(memory.content.clone()),
                    at: Some(memory.valid_from_ms),
                    ..Default::default()
                },
            )?;
        }
        Ok(changed)
    }
}
