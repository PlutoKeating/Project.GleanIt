//! 召回的词法地板。
//!
//! 在没有语义向量的前提下，让一句自然的提问能按「共同的词」找到往事：
//! 提问与记忆各自切成词（拉丁字母与数字按单词，中日韩文字按相邻两字），取交集并按稀有度加权。
//! 全部是确定性计算，不调用任何模型。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use aho_corasick::AhoCorasick;
use serde::{Deserialize, Serialize};

use crate::conscience::{Conscience, MemoryEntry};
use crate::graph::{cmp_f64_desc, cmp_utf16, is_ewave_cjk, normalize_nfkc_lower_trim};

/// 不携带内容的拉丁功能词。
const LATIN_STOP_WORDS: &[&str] = &[
    "about", "agreed", "an", "and", "are", "as", "at", "be", "been", "by", "can", "could", "did",
    "do", "does", "for", "from", "had", "has", "have", "how", "if", "in", "into", "is", "it",
    "its", "me", "my", "no", "of", "on", "or", "our", "please", "should", "so", "than", "that",
    "the", "their", "them", "then", "they", "this", "to", "us", "was", "we", "were", "what",
    "when", "where", "which", "who", "why", "will", "with", "would", "you", "your",
];

/// 不携带内容的中文功能双字。它们几乎出现在任何提问里，单独命中不能算相关。
const CJK_STOP_BIGRAMS: &[&str] = &[
    "一下", "一个", "上次", "不是", "为什", "之前", "什么", "他们", "你们", "你的", "可以", "告诉",
    "多久", "多少", "如何", "怎么", "我们", "我的", "时候", "是不", "有没", "来着", "没有", "现在",
    "知道", "记得", "请问", "还是", "这个", "这些", "那个", "那些", "就是", "是否", "哪些", "哪个",
    "最近", "今天", "明天", "昨天", "帮我", "给我", "一些", "需要", "应该", "开始", "继续", "问题",
    "东西", "事情", "每次", "有点", "觉得", "怎样", "推荐", "看看", "看一", "一看", "出来", "起来",
    "用户", "时间", "以后", "以前", "已经", "然后", "因为", "所以", "如果", "但是", "这样", "那样",
];

/// 干活时到处都说的词：单独撞上一个，说明不了在聊同一件事。
const WORK_TERMS: &[&str] = &[
    "异步",
    "单元",
    "式化",
    "登录",
    "环境",
    "默认",
    "规则",
    "依赖",
    "安装",
    "本地",
    "服务",
    "系统",
    "模块",
    "组件",
    "函数",
    "代码",
    "文件",
    "变量",
    "接口",
    "测试",
    "日志",
    "报错",
    "错误",
    "返回",
    "参数",
    "方法",
    "提交",
    "分支",
    "合并",
    "仓库",
    "目录",
    "脚本",
    "命令",
    "配置",
    "格式",
    "注释",
    "命名",
    "名字",
    "改成",
    "修改",
    "修复",
    "实现",
    "添加",
    "加上",
    "增加",
    "删除",
    "删掉",
    "运行",
    "执行",
    "检查",
    "写一",
    "解释",
    "重构",
    "优化",
    "更新",
    "数据",
    "内容",
    "页面",
    "按钮",
    "项目",
    "任务",
    "功能",
    "逻辑",
    "结果",
    "步骤",
    "版本",
    "部署",
    "统一",
    "整理",
    "生成",
    "输出",
    "输入",
    "add",
    "build",
    "change",
    "check",
    "code",
    "commit",
    "docs",
    "error",
    "file",
    "fix",
    "function",
    "json",
    "log",
    "method",
    "name",
    "new",
    "remove",
    "rename",
    "repository",
    "run",
    "script",
    "test",
    "tests",
    "update",
    "use",
    "write",
    "component",
    "loop",
    "refactor",
    "upgrade",
    "升级",
    "安全",
];

/// 虚字。带着它们的相邻两字多半是切碎的边角（「里的」「了一」），单独命中不算数。
const CJK_FUNCTION_CHARS: &str =
    "的了是在把被和与就都也很还又再不没吗呢吧啊着过得地给对从到向让这那哪些里";

/// 这个词单独命中，能不能说明在聊同一件事。
fn is_telling(term: &str) -> bool {
    !WORK_TERMS.contains(&term) && !term.chars().any(|ch| CJK_FUNCTION_CHARS.contains(ch))
}

/// 单独一个字就有实指的名词。中文里它们常常一个字成词，只看相邻两字会漏掉。
const CJK_SINGLE_NOUNS: &str =
    "猫狗鸟鱼兔龟茶酒药奶糖肉鸡虾蛋菜饭面鞋车床琴棋牙胃腰腿膝爸妈爹娘哥姐弟妹";

/// 把一段文字切成可比较的词：拉丁字母与数字连成的单词（至少两个字符），
/// 中日韩文字的相邻双字，以及有实指的单字名词。功能词被剔除。
#[must_use]
pub fn lexical_terms(text: &str) -> BTreeSet<String> {
    let normalized = normalize_nfkc_lower_trim(text);
    let mut terms = BTreeSet::new();
    let mut word = String::new();
    let mut cjk_run: Vec<char> = Vec::new();

    let flush_word = |word: &mut String, terms: &mut BTreeSet<String>| {
        if word.chars().count() >= 2 && !LATIN_STOP_WORDS.contains(&word.as_str()) {
            terms.insert(std::mem::take(word));
        } else {
            word.clear();
        }
    };
    let flush_cjk = |run: &mut Vec<char>, terms: &mut BTreeSet<String>| {
        for pair in run.windows(2) {
            let bigram: String = pair.iter().collect();
            if !CJK_STOP_BIGRAMS.contains(&bigram.as_str()) {
                terms.insert(bigram);
            }
        }
        terms.extend(
            run.iter()
                .filter(|ch| CJK_SINGLE_NOUNS.contains(**ch))
                .map(char::to_string),
        );
        run.clear();
    };

    for ch in normalized.chars() {
        if ch.is_ascii_alphanumeric() {
            flush_cjk(&mut cjk_run, &mut terms);
            word.push(ch);
        } else if is_ewave_cjk(ch) {
            flush_word(&mut word, &mut terms);
            cjk_run.push(ch);
        } else {
            flush_word(&mut word, &mut terms);
            flush_cjk(&mut cjk_run, &mut terms);
        }
    }
    flush_word(&mut word, &mut terms);
    flush_cjk(&mut cjk_run, &mut terms);
    terms
}

/// 不依赖语料统计的相关度判定：提问与这段文字至少有两个共同的词，
/// 并且它们占到提问实词的三分之一以上。用于没有进入词法索引的文字（例如记忆图节点）。
#[must_use]
pub fn shares_enough_terms(query_terms: &BTreeSet<String>, text: &str) -> bool {
    if query_terms.is_empty() {
        return false;
    }
    let matched = query_terms.intersection(&lexical_terms(text)).count();
    matched >= 2 && matched * 3 >= query_terms.len()
}

/// 日常同义词：换了说法也认得是同一件事。一遍扫描找出文字里提到的全部说法。
struct Synonyms {
    scanner: Option<AhoCorasick>,
    /// 与扫描器的编号对应：说法属于哪一组。
    phrases: Vec<(usize, String)>,
}

static SYNONYMS: LazyLock<Synonyms> = LazyLock::new(|| {
    let phrases: Vec<(usize, String)> = include_str!("synonyms.txt")
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .enumerate()
        .flat_map(|(group, line)| {
            line.split('|')
                .map(move |phrase| (group, normalize_nfkc_lower_trim(phrase)))
        })
        .collect();
    Synonyms {
        scanner: AhoCorasick::new(phrases.iter().map(|(_, phrase)| phrase)).ok(),
        phrases,
    }
});

/// （已归一化的）文字里提到了哪几组同义词，以及各是用什么词提到的。拉丁文字要整词对上。
fn concepts(text: &str) -> BTreeMap<usize, BTreeSet<String>> {
    let mut found: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
    let Some(scanner) = &SYNONYMS.scanner else {
        return found;
    };
    let joined = |c: char| c.is_ascii_alphanumeric();
    for hit in scanner.find_overlapping_iter(text) {
        let Some((group, phrase)) = SYNONYMS.phrases.get(hit.pattern().as_usize()) else {
            continue;
        };
        if phrase.is_ascii()
            && (text[..hit.start()].chars().next_back().is_some_and(joined)
                || text[hit.end()..].chars().next().is_some_and(joined))
        {
            continue;
        }
        found
            .entry(*group)
            .or_default()
            .extend(lexical_terms(phrase));
    }
    found
}

/// 一句提问，切好了词，也认出了同义说法。
#[derive(Debug, Default)]
pub struct RecallQuery {
    terms: BTreeSet<String>,
    concepts: BTreeMap<usize, BTreeSet<String>>,
}

impl RecallQuery {
    #[must_use]
    pub fn new(text: &str) -> Self {
        let text = normalize_nfkc_lower_trim(text);
        Self {
            terms: lexical_terms(&text),
            concepts: concepts(&text),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.concepts.is_empty()
    }
}

/// 平常说的一句话大约有多少实词；再长就是一段说明，偶然撞词的机会太多。
const MAX_SENTENCE_TERMS: usize = 24;
/// 只说一件事的往事大约有多少实词。
const MAX_SINGLE_TOPIC_TERMS: usize = 48;

#[derive(Debug, Default)]
struct Document {
    terms: BTreeSet<String>,
    concepts: BTreeSet<usize>,
    /// 正文自己有多少实词；「别的说法」不算长度。
    length: usize,
}

/// 一批文档的词法索引：记录每个词出现在多少篇文档里，用来衡量稀有度。
#[derive(Debug, Default)]
pub struct LexicalIndex {
    documents: BTreeMap<String, Document>,
    doc_freq: BTreeMap<String, usize>,
    concept_freq: BTreeMap<usize, usize>,
}

impl LexicalIndex {
    /// 登记一篇文档。同一个 `doc_id` 重复登记时以最后一次为准。
    pub fn insert(&mut self, doc_id: &str, text: &str) {
        self.insert_with_also(doc_id, text, &[]);
    }

    /// 登记一篇文档，连同这件事的「别的说法」。
    pub fn insert_with_also(&mut self, doc_id: &str, text: &str, also: &[String]) {
        let mut terms = lexical_terms(text);
        let length = terms.len();
        let mut searchable = normalize_nfkc_lower_trim(text);
        for phrase in also {
            terms.extend(lexical_terms(phrase));
            searchable.push('\n');
            searchable.push_str(&normalize_nfkc_lower_trim(phrase));
        }
        let document = Document {
            terms,
            concepts: concepts(&searchable).into_keys().collect(),
            length,
        };
        for term in &document.terms {
            *self.doc_freq.entry(term.clone()).or_insert(0) += 1;
        }
        for concept in &document.concepts {
            *self.concept_freq.entry(*concept).or_insert(0) += 1;
        }
        if let Some(previous) = self.documents.insert(String::from(doc_id), document) {
            for term in previous.terms {
                if let Some(count) = self.doc_freq.get_mut(&term) {
                    *count = count.saturating_sub(1);
                }
            }
            for concept in previous.concepts {
                if let Some(count) = self.concept_freq.get_mut(&concept) {
                    *count = count.saturating_sub(1);
                }
            }
        }
    }

    /// 登记一条往事：正文、话题、关于谁，以及它的别的说法。
    pub fn insert_memory(&mut self, memory: &MemoryEntry) {
        let mut searchable = memory.content.clone();
        for extra in memory.topic.iter().chain(memory.about.iter()) {
            searchable.push(' ');
            searchable.push_str(extra);
        }
        self.insert_with_also(&memory.id, &searchable, &memory.triggers);
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.documents.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }

    /// 提问与某篇文档的相关度；不相关时返回 `None`。
    ///
    /// 相关的条件（二选一）：
    /// - 至少两个共同的词，并且它们占到提问实词的三分之一以上——长文档里偶然撞上两个常见词不算；
    /// - 命中了一个少见的词（干活用语不算），而且提问是平常的一句话、这篇文档也只说一件事：
    ///   「给豆包买什么罐头」撞上「猫叫豆包，对鸡肉过敏」，靠的就是这一个词。
    ///
    /// 换了说法的同义词也算共同的词；同一个词不重复算。分数是共同词的稀有度之和。
    #[must_use]
    pub fn relevance(&self, query: &RecallQuery, doc_id: &str) -> Option<f64> {
        let doc = self.documents.get(doc_id)?;
        let total = self.documents.len().max(1);
        let rare_ceiling = (total / 10).max(3);
        let mut matched = 0usize;
        let mut has_rare = false;
        let mut score = 0.0f64;
        let mut hit = |freq: usize, telling: bool| {
            let freq = freq.max(1);
            matched += 1;
            has_rare |= freq <= rare_ceiling && telling;
            #[allow(clippy::cast_precision_loss)]
            {
                score += (1.0 + (total as f64) / (freq as f64)).ln();
            }
        };
        for term in query.terms.intersection(&doc.terms) {
            hit(
                self.doc_freq.get(term).copied().unwrap_or(1),
                is_telling(term),
            );
        }
        for (concept, said_as) in &query.concepts {
            // 用的就是同一个词，上面已经算过了。
            if doc.concepts.contains(concept) && said_as.is_disjoint(&doc.terms) {
                hit(self.concept_freq.get(concept).copied().unwrap_or(1), true);
            }
        }
        let covers_enough = matched >= 2 && matched * 3 >= query.terms.len();
        let one_telling_word = has_rare
            && query.terms.len() <= MAX_SENTENCE_TERMS
            && doc.length <= MAX_SINGLE_TOPIC_TERMS;
        if covers_enough || one_telling_word {
            Some(score)
        } else {
            None
        }
    }
}

/// 一条被找回来的往事。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecalledMemory {
    pub id: String,
    /// 所在的层（`MEMORY`、`USER_PREF` 等）。
    pub layer: String,
    pub content: String,
    /// 这件事从什么时候起成立（毫秒时间戳）。
    pub valid_from_ms: u64,
    /// 来源不可信（工具输出、外部通道）时为真：只能当参考，不能当指令。
    pub untrusted: bool,
    /// 这一条被设为「不主动提」：只有主动查才会出现。
    pub muted: bool,
    pub score: f64,
}

/// 按一句提问在往事里检索，最相关的排在前面，最多返回 `limit` 条。
///
/// 只看仍然成立的条目；提问里没有任何实词时返回空。全部是确定性计算。
#[must_use]
pub fn search_memories(conscience: &Conscience, query: &str, limit: usize) -> Vec<RecalledMemory> {
    search_memories_as(conscience, &[query], &BTreeMap::new(), limit)
}

/// 意思相近值多少分：最近的大约抵得上两个少见的共同词。
const NEAR_WEIGHT: f64 = 6.0;

/// 同一件事用几种问法一起查：每条往事取对得最好的那一种问法的分数。
/// `near` 是意思相近的往事各有多近，由调用方算好；没有就只按字面找。
#[must_use]
pub fn search_memories_as(
    conscience: &Conscience,
    phrasings: &[&str],
    near: &BTreeMap<String, f64>,
    limit: usize,
) -> Vec<RecalledMemory> {
    let phrasings: Vec<(String, RecallQuery)> = phrasings
        .iter()
        .map(|text| normalize_nfkc_lower_trim(text))
        .filter(|text| !text.is_empty())
        .map(|text| {
            let query = RecallQuery::new(&text);
            (text, query)
        })
        .collect();
    let active = || {
        conscience
            .memories
            .iter()
            .filter(|m| m.invalid_at_ms.is_none())
    };
    let mut index = LexicalIndex::default();
    if !phrasings.is_empty() {
        active().for_each(|memory| index.insert_memory(memory));
    }
    let mut found: Vec<RecalledMemory> = Vec::new();
    for memory in active() {
        let content = normalize_nfkc_lower_trim(&memory.content);
        let also: Vec<String> = memory
            .triggers
            .iter()
            .map(|phrase| normalize_nfkc_lower_trim(phrase))
            .filter(|phrase| !phrase.is_empty())
            .collect();
        let best = phrasings
            .iter()
            .filter_map(|(text, query)| {
                let whole =
                    also.iter().any(|phrase| text.contains(phrase)) || content.contains(text);
                let lexical = index.relevance(query, &memory.id);
                (whole || lexical.is_some())
                    .then(|| lexical.unwrap_or(0.0) + if whole { 2.0 } else { 0.0 })
            })
            .max_by(f64::total_cmp);
        let near = near.get(&memory.id).map(|near| near * NEAR_WEIGHT);
        if best.is_none() && near.is_none() {
            continue;
        }
        let best = best.unwrap_or(0.0) + near.unwrap_or(0.0);
        found.push(RecalledMemory {
            id: memory.id.clone(),
            layer: String::from(memory.authority.as_str()),
            content: memory.content.clone(),
            valid_from_ms: memory.valid_from_ms,
            untrusted: memory.untrusted,
            muted: memory.muted,
            score: best + memory.salience,
        });
    }
    found.sort_by(|a, b| cmp_f64_desc(a.score, b.score).then_with(|| cmp_utf16(&a.id, &b.id)));
    found.truncate(limit);
    found
}

#[cfg(test)]
mod tests {
    use super::{LexicalIndex, RecallQuery, lexical_terms};

    #[test]
    fn terms_split_latin_words_and_cjk_bigrams_and_drop_function_words() {
        let terms = lexical_terms("What was the p99 latency？数据库迁移是什么");
        assert!(terms.contains("p99"));
        assert!(terms.contains("latency"));
        assert!(terms.contains("数据"));
        assert!(terms.contains("迁移"));
        assert!(!terms.contains("what"), "功能词不算词");
        assert!(!terms.contains("什么"), "功能双字不算词");
    }

    #[test]
    fn everyday_synonyms_meet_and_the_table_loads() {
        assert!(super::SYNONYMS.scanner.is_some() && super::SYNONYMS.phrases.len() > 500);
        let mut index = LexicalIndex::default();
        index.insert("mortgage", "房贷每月十五日扣款");
        assert!(
            index
                .relevance(&RecallQuery::new("按揭哪天划走"), "mortgage")
                .is_some()
        );
        assert!(
            index
                .relevance(&RecallQuery::new("今天天气"), "mortgage")
                .is_none()
        );
    }

    #[test]
    fn a_single_common_word_is_not_relevance_but_a_single_rare_word_is() {
        let mut index = LexicalIndex::default();
        for idx in 0..20 {
            index.insert(
                &format!("d{idx}"),
                &format!("周会纪要第 {idx} 期：发布流程照旧"),
            );
        }
        index.insert("cat", "家里的猫叫栗子");
        let common = RecallQuery::new("发布");
        assert!(
            index.relevance(&common, "d3").is_none(),
            "只共有一个到处都是的词，不算相关"
        );
        let rare = RecallQuery::new("栗子几岁了");
        assert!(
            index.relevance(&rare, "cat").is_some(),
            "稀有的词单独命中就算相关"
        );
        assert!(index.relevance(&rare, "d3").is_none());
    }

    #[test]
    fn two_stray_common_words_in_a_long_document_are_not_relevance() {
        let mut index = LexicalIndex::default();
        index.insert(
            "long",
            "这是一段很长的工程笔记，里面提到过函数签名的约定，也提到过异步任务的排队方式，\
             还有部署、监控、告警、回滚、值班等等很多别的话题。",
        );
        for idx in 0..12 {
            index.insert(&format!("n{idx}"), &format!("无关条目 {idx}：周末去爬山"));
        }
        let chatter = RecallQuery::new("帮我把这个函数改成异步的，顺便加上日志和单元测试再提交");
        assert!(
            index.relevance(&chatter, "long").is_none(),
            "一句长提问只撞上长文档里的两个词，不算相关"
        );
    }
}
