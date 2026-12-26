#![forbid(unsafe_code)]

//! 随包的模型装得起来、算得对、够快。

use gleanit_sense::{Meaning, Names, Sort, closeness};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn names_are_found_where_they_stand() -> TestResult {
    let names = Names::load().ok_or("认名字的模型装不起来")?;
    let text = "昨天和蒋雨桐去锦澜中学开家长会\nPlease ask Philippa about the lease";
    let found: Vec<(Sort, &str)> = names
        .find(text)
        .into_iter()
        .map(|name| (name.sort, &text[name.start..name.end]))
        .collect();
    assert_eq!(
        found,
        [
            (Sort::Person, "蒋雨桐"),
            (Sort::Group, "锦澜中学"),
            (Sort::Person, "Philippa"),
        ]
    );
    // 比一次能看的长得多，也不漏后面的。
    let long = format!(
        "{}昨天和蒋雨桐吃饭",
        "今天继续改代码，测试都过了。".repeat(60)
    );
    assert!(
        names
            .find(&long)
            .iter()
            .any(|name| &long[name.start..name.end] == "蒋雨桐")
    );
    assert!(names.find("").is_empty());
    Ok(())
}

#[test]
fn the_same_meaning_in_other_words_is_close() -> TestResult {
    let meaning = Meaning::load().ok_or("比较意思的模型装不起来")?;
    let memory = meaning.of("用户对花生过敏，点菜要避开");
    let near = closeness(&memory, &meaning.of("帮我看看这份菜单有没有我不能吃的"));
    let far = closeness(&memory, &meaning.of("帮我把这个函数改成异步的"));
    assert!(near > far + 0.2, "{near} {far}");
    Ok(())
}

/// `cargo test --release -p gleanit-sense -- --ignored --nocapture`
#[test]
#[ignore = "量用时"]
fn how_long_it_takes() -> TestResult {
    let clock = std::time::Instant::now();
    let names = Names::load().ok_or("装不起来")?;
    println!("装认名字的模型 {:?}", clock.elapsed());
    let talk = "用户：昨天和蒋雨桐去锦澜中学开家长会，回来路上堵了一个小时，明天还要早起赶方案。\n"
        .repeat(600);
    let clock = std::time::Instant::now();
    let count = names.find(&talk).len();
    println!(
        "{} 字认出 {count} 处 {:?}",
        talk.chars().count(),
        clock.elapsed()
    );
    let clock = std::time::Instant::now();
    let meaning = Meaning::load().ok_or("装不起来")?;
    println!("装比较意思的模型 {:?}", clock.elapsed());
    let clock = std::time::Instant::now();
    for _ in 0..50 {
        let _ =
            meaning.of("用户家里定下每年清明节前一天下午一起去公墓，今年因为下雨改到上午九点。");
    }
    println!("一句话的方向 {:?}", clock.elapsed() / 50);
    Ok(())
}
