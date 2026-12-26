//! 本人词表：送往云端模型之前，除了按写法认得出的号码与地址，还要抹掉哪些属于本人的词。
//!
//! 来源有四处：用户亲手加的、这台机器的用户名、git 里写的姓名与邮箱、往事里记着的用户姓名。
//! 只在本机用，不进日志，不同步。

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use gleanit_ewave::{Conscience, MemoryEntry};
use gleanit_redact::{Kind, Redactor, Term};
use gleanit_types::{GleanItError, Result};

use crate::sea_ops::is_about_user;

const TERMS_FILE: &str = "privacy/terms.json";
/// 往事里这样写时，后面跟着的是用户的名字。
const NAME_MARKERS: &[&str] = &[
    "用户的名字是",
    "用户的名字叫",
    "用户的姓名是",
    "用户姓名是",
    "用户姓名：",
    "用户名叫",
    "用户本名",
    "用户叫",
    "The user's name is ",
    "The user is called ",
];

/// 用户亲手加的词。没有这个文件就是没加过；有却读不懂就停下，不能当成没加过。
pub fn own_terms(glit_home: &Path) -> Result<Vec<Term>> {
    let raw = match fs::read(glit_home.join(TERMS_FILE)) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(GleanItError::StorageError {
                detail: format!("读不到本人词表 {TERMS_FILE}: {e}"),
            });
        }
    };
    serde_json::from_slice(&raw).map_err(|_| GleanItError::IntegrityViolation {
        detail: format!(
            "本人词表 {TERMS_FILE} 读不懂，什么都没有送出去，也没有改动它。修好或移走这个文件再试。"
        ),
    })
}

/// 改一次用户亲手加的词：`keep` 为真时加上，为假时去掉。
pub fn change_own_terms(glit_home: &Path, text: &str, keep: bool) -> Result<Vec<Term>> {
    let text = text.trim();
    if text.chars().count() < 2 {
        return Err(GleanItError::PermissionDenied {
            detail: String::from("至少写两个字：单个字会把别的话也抹掉。"),
        });
    }
    let mut terms = own_terms(glit_home)?;
    terms.retain(|term| term.text != text);
    if keep {
        terms.push(Term {
            kind: Kind::Name,
            text: String::from(text),
        });
    }
    terms.sort();
    let bytes =
        serde_json::to_vec_pretty(&terms).map_err(|e| GleanItError::SerializationError {
            detail: e.to_string(),
        })?;
    crate::daemon::write_private_file_atomic(&glit_home.join(TERMS_FILE), &bytes)?;
    Ok(terms)
}

fn git_identity() -> Vec<Term> {
    let Some(raw) =
        std::env::home_dir().and_then(|home| fs::read_to_string(home.join(".gitconfig")).ok())
    else {
        return Vec::new();
    };
    let mut in_user = false;
    let mut terms = Vec::new();
    for line in raw.lines().map(str::trim) {
        if line.starts_with('[') {
            in_user = line.eq_ignore_ascii_case("[user]");
        } else if in_user && let Some((key, value)) = line.split_once('=') {
            let kind = match key.trim() {
                "name" => Kind::Name,
                "email" => Kind::Email,
                _ => continue,
            };
            terms.push(Term {
                kind,
                text: String::from(value.trim().trim_matches('"')),
            });
        }
    }
    terms
}

fn names_in_memories(memories: &[MemoryEntry]) -> Vec<Term> {
    let mut names = Vec::new();
    for memory in memories
        .iter()
        .filter(|memory| memory.invalid_at_ms.is_none() && is_about_user(memory))
    {
        for marker in NAME_MARKERS {
            if let Some((_, rest)) = memory.content.split_once(marker) {
                let rest = rest.trim_start_matches([' ', '「', '“', '"', '：']);
                names.extend(gleanit_redact::name_at_start(rest).map(Term::name));
                break;
            }
        }
    }
    names
}

/// 属于本人的全部词。
pub(crate) fn terms_for(glit_home: &Path, conscience: &Conscience) -> Result<BTreeSet<Term>> {
    let mut terms: BTreeSet<Term> = own_terms(glit_home)?.into_iter().collect();
    for variable in ["USER", "USERNAME"] {
        if let Ok(name) = std::env::var(variable)
            && !gleanit_redact::is_generic_user(&name)
        {
            terms.insert(Term::name(name));
        }
    }
    terms.extend(git_identity());
    terms.extend(names_in_memories(&conscience.memories));
    Ok(terms)
}

/// 这次往返用的抹除器，已经装好本人词表。
pub(crate) fn redactor_for(glit_home: &Path, conscience: &Conscience) -> Result<Redactor> {
    terms_for(glit_home, conscience).map(Redactor::new)
}

#[cfg(test)]
mod tests {
    use super::{change_own_terms, names_in_memories, own_terms};
    use crate::sea_ops::{About, Note, new_entry};

    #[test]
    fn a_name_kept_in_memories_joins_the_word_list_and_stops_in_time() {
        let mut memories = Vec::new();
        for (about, text) in [
            (About::User, "用户的名字是沈书宁，做包装设计"),
            (About::User, "用户叫外卖喜欢选晚一点送"),
            (About::World, "用户的名字是顾安琪"),
        ] {
            let note = Note {
                text,
                about,
                ..Note::default()
            };
            memories.push(new_entry(&note, String::from(text), "owner", 1));
        }
        let names: Vec<String> = names_in_memories(&memories)
            .into_iter()
            .map(|term| term.text)
            .collect();
        assert_eq!(names, ["沈书宁"]);
    }

    #[test]
    fn a_damaged_word_list_stops_everything_and_is_never_overwritten()
    -> Result<(), Box<dyn std::error::Error>> {
        let home = std::env::temp_dir().join(format!("terms-{}", uuid::Uuid::new_v4().simple()));
        assert!(own_terms(&home)?.is_empty(), "没有文件就是没加过");
        assert_eq!(change_own_terms(&home, "桂花小区", true)?.len(), 1);
        let file = home.join(super::TERMS_FILE);
        std::fs::write(&file, b"[{\"kind\":\"NAME\",\"te")?;
        assert!(own_terms(&home).is_err());
        assert!(change_own_terms(&home, "林晚", true).is_err());
        assert_eq!(std::fs::read(&file)?, b"[{\"kind\":\"NAME\",\"te");
        std::fs::remove_dir_all(&home)?;
        Ok(())
    }
}
