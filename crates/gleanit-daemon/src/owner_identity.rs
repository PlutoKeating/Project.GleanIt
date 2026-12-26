//! 本人词表：送往云端模型之前，除了按写法认得出的号码与地址，还要抹掉哪些属于本人的词。
//!
//! 来源有四处：用户亲手加的、这台机器的用户名、git 里写的姓名与邮箱、往事里记着的用户姓名。
//! 只在本机用，不进日志，不同步。

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use gleanit_ewave::Conscience;
use gleanit_redact::{Kind, Redactor, Term};
use gleanit_types::{GleanItError, Result};

use crate::sea_ops::is_about_user;

const TERMS_FILE: &str = "privacy/terms.json";
/// 到处都一样的用户名，认不出是谁。
const GENERIC_USERS: &[&str] = &[
    "root",
    "user",
    "admin",
    "administrator",
    "ubuntu",
    "debian",
    "runner",
    "home",
    "guest",
];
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

/// 用户亲手加的词。
#[must_use]
pub fn own_terms(glit_home: &Path) -> Vec<Term> {
    fs::read(glit_home.join(TERMS_FILE))
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

/// 改一次用户亲手加的词：`keep` 为真时加上，为假时去掉。
pub fn change_own_terms(glit_home: &Path, text: &str, keep: bool) -> Result<Vec<Term>> {
    let text = text.trim();
    if text.chars().count() < 2 {
        return Err(GleanItError::PermissionDenied {
            detail: String::from("至少写两个字：单个字会把别的话也抹掉。"),
        });
    }
    let mut terms = own_terms(glit_home);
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

fn names_in_memories(conscience: &Conscience) -> Vec<Term> {
    let mut names = Vec::new();
    for memory in conscience
        .memories
        .iter()
        .filter(|memory| memory.invalid_at_ms.is_none() && is_about_user(memory))
    {
        for marker in NAME_MARKERS {
            if let Some((_, rest)) = memory.content.split_once(marker) {
                let name: String = rest
                    .trim_start_matches([' ', '「', '“', '"', '：'])
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || matches!(c, ' ' | '·' | '-' | '\''))
                    .take(32)
                    .collect();
                names.push(Term::name(name.trim()));
                break;
            }
        }
    }
    names
}

/// 这次往返用的抹除器，已经装好本人词表。
#[must_use]
pub(crate) fn redactor_for(glit_home: &Path, conscience: &Conscience) -> Redactor {
    let mut terms: BTreeSet<Term> = own_terms(glit_home).into_iter().collect();
    for variable in ["USER", "USERNAME"] {
        if let Ok(name) = std::env::var(variable)
            && name.chars().count() >= 3
            && !GENERIC_USERS.contains(&name.to_ascii_lowercase().as_str())
        {
            terms.insert(Term::name(name));
        }
    }
    terms.extend(git_identity());
    terms.extend(names_in_memories(conscience));
    Redactor::new(terms)
}
