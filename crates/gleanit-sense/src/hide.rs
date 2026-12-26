//! 把认出来的名字变成抹除用的词。

use std::collections::BTreeSet;

use gleanit_redact::{Kind, Term};

use crate::{Names, Sort};

const fn kind_of(sort: Sort) -> Option<Kind> {
    match sort {
        Sort::Person => Some(Kind::Name),
        Sort::Place => Some(Kind::Address),
        Sort::Group | Sort::Own | Sort::Account => Some(Kind::Other),
        Sort::Region => None,
    }
}

/// 个人主页在这些网站上，网址的第一段就是谁。
const PROFILE_SITES: &[&str] = &[
    "github.com",
    "gitlab.com",
    "gitee.com",
    "x.com",
    "twitter.com",
    "instagram.com",
    "facebook.com",
    "linkedin.com",
    "medium.com",
    "tiktok.com",
    "youtube.com",
    "reddit.com",
    "t.me",
    "weibo.com",
    "zhihu.com",
    "bilibili.com",
    "douyin.com",
    "xiaohongshu.com",
    "douban.com",
    "jianshu.com",
    "juejin.cn",
];
/// 网址里这几段只说明后面跟着的是人。
const PROFILE_WORDS: &[&str] = &["u", "in", "user", "users", "people", "profile"];

/// 网址里写着的是谁。
fn people_in_links(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices("://").filter_map(|(at, mark)| {
        let link = text[at + mark.len()..]
            .split(|c: char| c.is_whitespace() || !c.is_ascii() || "\"'`<>)]?#".contains(c))
            .next()?;
        let mut parts = link.split('/');
        let host = parts.next()?.to_ascii_lowercase();
        PROFILE_SITES
            .iter()
            .any(|site| {
                host.strip_suffix(site)
                    .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
            })
            .then(|| parts.find(|part| !PROFILE_WORDS.contains(part)))
            .flatten()
            .map(|part| {
                part.trim_start_matches('@')
                    .trim_end_matches(['.', ',', ';'])
            })
            .filter(|part| part.len() > 2)
    })
}

/// 这几段文字里认得出是谁的词：私人的名字、单位、地点、自家的专名、账号。
#[must_use]
pub fn terms_in<'a>(names: &Names, texts: impl IntoIterator<Item = &'a str>) -> BTreeSet<Term> {
    let mut terms = BTreeSet::new();
    for text in texts {
        terms.extend(people_in_links(text).map(|who| Term {
            kind: Kind::Other,
            text: String::from(who),
        }));
        for named in names.find(text) {
            // 「姓邵」：一个字的姓连着前面的「姓」一起抹，单抹一个字会误伤整篇。
            let start = if named.sort == Sort::Person && text[..named.start].ends_with('姓') {
                named.start - '姓'.len_utf8()
            } else {
                named.start
            };
            if let (Some(kind), Some(word)) = (kind_of(named.sort), text.get(start..named.end)) {
                terms.insert(Term {
                    kind,
                    text: String::from(word),
                });
            }
        }
    }
    terms
}

#[cfg(test)]
mod tests {
    use super::people_in_links;

    #[test]
    fn links_tell_who_someone_is() {
        let text = "看 https://github.com/mossy-fern/site.git，还有 https://www.linkedin.com/in/mossy-fern-7/ 和 https://docs.rs/serde";
        assert_eq!(
            people_in_links(text).collect::<Vec<_>>(),
            ["mossy-fern", "mossy-fern-7"]
        );
    }
}
