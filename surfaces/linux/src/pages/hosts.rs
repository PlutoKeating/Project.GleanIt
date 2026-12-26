#![forbid(unsafe_code)]

//! 工具：每个工具先是六个开关（它看得到哪几类、能不能记），再是四格检查——送核心、送往事、收新事、压缩后不丢。
//! 状态都写成字：通的说一句现状，不通的说下一步怎么做。

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gleanit_daemon::access::{Category, HostAccess, Origin};
use gleanit_daemon::product_desk::{ProductAct, ProductRow, ProductsView};
use gleanit_daemon::product_giving::GivingView;
use gleanit_daemon::sea_governance::{HostCheck, HostView, HostsView};
use gleanit_daemon::standing::{AgentStanding, MineView, StandingView};
use gtk::prelude::*;
use gtk4 as gtk;

use crate::api::ApiError;
use crate::aside::Provenance;
use crate::ctx::{Ctx, Page, upgrade};
use crate::routes::PageKey;
use crate::timefmt::format_date_time;
use crate::ui::{
    Fact, Situation, Step, Tone, actions, amber_hint, button_outline, button_text, cell, code_chip,
    command_block, hbox, heading, line, rail, rail_head, section, state_word, text, vbox,
};

use super::{Frame, empty_page, frame, pickable_cell, unavailable};

struct CheckInfo {
    key: &'static str,
    label: &'static str,
    /// 这一项查的是什么。
    meaning: &'static str,
}

/// 四项的顺序固定：先送进去，再收回来，最后看压缩之后还在不在。
const CHECKS: [CheckInfo; 4] = [
    CheckInfo {
        key: "core",
        label: "送核心",
        meaning: "每次模型调用之前，把他的核心和你的底线送进去。",
    },
    CheckInfo {
        key: "recall",
        label: "送往事",
        meaning: "把和眼前这件事相关的往事送进去。",
    },
    CheckInfo {
        key: "signal",
        label: "收新事",
        meaning: "聊完一轮，把新的事收回来。",
    },
    CheckInfo {
        key: "compaction",
        label: "压缩后不丢",
        meaning: "编程工具压缩上下文之后，他的核心和往事仍然在。",
    },
];

/// 六个开关，顺序固定：先是看得到哪几类，最后是能不能记。
const SWITCHES: [(Category, &str); 6] = [
    (Category::Myself, "他是谁"),
    (Category::AboutYou, "关于你的"),
    (Category::Us, "你们之间的"),
    (Category::Past, "往事"),
    (Category::Products, "SayIt 与 JellIt 来的"),
    (Category::Write, "记下新的"),
];

const fn allows(access: &HostAccess, category: Category) -> bool {
    match category {
        Category::Myself => access.myself,
        Category::AboutYou => access.about_you,
        Category::Us => access.us,
        Category::Past => access.past,
        Category::Products => access.products,
        Category::Write => access.write,
    }
}

/// 产品的内容不必绕一圈送回去，产品也不往这里写，所以这两类没有开关。
fn switches(host: &HostView) -> impl Iterator<Item = (Category, &'static str)> + use<> {
    let product = host.giving.is_some();
    SWITCHES.into_iter().filter(move |(category, _)| {
        !(product && matches!(category, Category::Products | Category::Write))
    })
}

/// 开关合起来的那句话。
fn access_summary(host: &HostView) -> String {
    let access = &host.access;
    let named = |wanted: bool| {
        switches(host)
            .filter(|(category, _)| *category != Category::Write)
            .filter(|(category, _)| allows(access, *category) == wanted)
            .map(|(_, label)| label)
            .collect::<Vec<_>>()
            .join("、")
    };
    let (seen, unseen) = (named(true), named(false));
    if host.giving.is_some() {
        return match (seen.is_empty(), unseen.is_empty()) {
            (true, _) => String::from("什么都不交回去。"),
            (false, true) => format!("交回去：{seen}。"),
            (false, false) => format!("交回去：{seen}。不交：{unseen}。"),
        };
    }
    let mut summary = if seen.is_empty() {
        String::from("什么都看不到。")
    } else {
        format!("看得到：{seen}。")
    };
    if !unseen.is_empty() {
        summary.push_str(&format!("看不到：{unseen}。"));
    }
    summary.push_str(if access.write {
        "能记下新的。"
    } else {
        "不能记下新的。"
    });
    summary
}

/// 会交回去的每一条原文，和还差的那一步。
fn giving_block(name: &str, giving: &GivingView) -> gtk::Box {
    let block = vbox(8);
    block.set_widget_name("host-giving");
    let note = |words: &str| text(words, &["gleanit-section-note"]);
    if !giving.paired {
        let row = actions();
        row.set_widget_name("giving-pair");
        row.append(&state_word(
            Tone::Amber,
            &if giving.stopped {
                format!("{name} 换过钥匙，要重新接一下")
            } else {
                String::from("还差一步")
            },
        ));
        row.append(&note("核对过六位数才开始送，在上面点「核对六位数」。"));
        block.append(&row);
    }
    if giving.paused {
        block.append(&note(&format!("你在 {name} 里停用了，现在什么都不送。")));
    }
    let items: Vec<&str> = giving
        .items
        .iter()
        .filter(|item| !item.refused)
        .map(|item| item.text.as_str())
        .collect();
    block.append(&note(&if items.is_empty() {
        String::from("照现在的开关，没有要交回的。")
    } else {
        format!(
            "照现在的开关，会交回这 {} 条。送之前在本机封好，只有你的 {name} 设备打得开。",
            items.len()
        )
    }));
    for item in items {
        block.append(&text(item, &["gleanit-body"]));
    }
    if giving.refused > 0 {
        block.append(&note(&format!("你在 {name} 里删过的不再送。")));
    }
    block
}

/// 五根柱子，从 1 分到 5 分；人数写在读屏文字里。
fn spread(scores: [u32; 5]) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(94);
    area.set_content_height(36);
    area.set_valign(gtk::Align::Center);
    let words = scores
        .iter()
        .enumerate()
        .map(|(index, count)| format!("{} 分 {count} 份", index + 1))
        .collect::<Vec<_>>()
        .join("，");
    area.update_property(&[gtk::accessible::Property::Label(&words)]);
    area.set_draw_func(move |area, canvas, _, height| {
        let ink = area.color();
        canvas.set_source_rgba(
            f64::from(ink.red()),
            f64::from(ink.green()),
            f64::from(ink.blue()),
            f64::from(ink.alpha()),
        );
        let most = f64::from(scores.iter().copied().max().unwrap_or(1).max(1));
        let height = f64::from(height);
        let mut left = 0.0;
        for count in scores {
            let tall = (f64::from(count) / most * height).max(2.0);
            canvas.rectangle(left, height - tall, 14.0, tall);
            left += 20.0;
        }
        let _ = canvas.fill();
    });
    area
}

fn mine_words(mine: &MineView) -> String {
    let score = format!("你打了 {} 分", mine.score);
    match (&mine.problem, mine.send_by_ms, mine.sent) {
        (Some(problem), _, _) => format!("{score}。{problem}"),
        (None, Some(at), _) => format!("{score}，{} 匿名送出。", format_date_time(at)),
        (None, None, true) => format!("{score}，已经匿名送出。"),
        (None, None, false) => format!("{score}，没有送出。"),
    }
}

/// 正在给谁打分，选到哪里了。
#[derive(Clone, Default)]
struct Draft {
    agent: String,
    score: Option<u8>,
    reasons: Vec<String>,
    problem: Option<String>,
}

/// 一排按得下去的按钮。
fn toggles(names: Vec<(String, String, bool)>, act: Rc<dyn Fn(usize)>) -> gtk::FlowBox {
    let row = gtk::FlowBox::new();
    row.set_selection_mode(gtk::SelectionMode::None);
    row.set_max_children_per_line(7);
    row.set_column_spacing(8);
    row.set_row_spacing(8);
    row.set_halign(gtk::Align::Start);
    for (index, (name, label, on)) in names.into_iter().enumerate() {
        let button = button_outline(&label, true);
        button.set_widget_name(&name);
        if on {
            button.add_css_class("is-pressed");
        }
        button.update_state(&[gtk::accessible::State::Pressed(if on {
            gtk::AccessibleTristate::True
        } else {
            gtk::AccessibleTristate::False
        })]);
        let act = act.clone();
        button.connect_clicked(move |_| act(index));
        let child = gtk::FlowBoxChild::new();
        child.set_focusable(false);
        child.set_child(Some(&button));
        row.insert(&child, -1);
    }
    row
}

/// 用系统的浏览器打开。
fn browse(url: &str) {
    gtk::UriLauncher::new(url).launch(gtk::Window::NONE, gtk::gio::Cancellable::NONE, |_| {});
}

pub struct HostsPage {
    ctx: Rc<Ctx>,
    frame: Frame,
    data: RefCell<Option<HostsView>>,
    failure: RefCell<Option<ApiError>>,
    picked: RefCell<Option<(String, &'static str)>>,
    access_failure: RefCell<Option<(String, String)>>,
    products: RefCell<Option<ProductsView>>,
    product_failure: RefCell<Option<(String, String)>>,
    polling: Cell<bool>,
    standing: RefCell<Option<StandingView>>,
    draft: RefCell<Option<Draft>>,
    standing_failure: RefCell<Option<String>>,
    me: Weak<HostsPage>,
}

impl HostsPage {
    pub fn build(ctx: &Rc<Ctx>) -> Rc<dyn Page> {
        Rc::new_cyclic(|me| Self {
            ctx: ctx.clone(),
            frame: frame(PageKey::Hosts),
            data: RefCell::new(None),
            failure: RefCell::new(None),
            picked: RefCell::new(None),
            access_failure: RefCell::new(None),
            products: RefCell::new(None),
            product_failure: RefCell::new(None),
            polling: Cell::new(false),
            standing: RefCell::new(None),
            draft: RefCell::new(None),
            standing_failure: RefCell::new(None),
            me: me.clone(),
        })
    }

    fn result_of<'a>(host: &'a HostView, key: &str) -> Option<&'a HostCheck> {
        host.checks.iter().find(|check| check.key == key)
    }

    fn pick(&self, host: &str, key: &'static str) {
        {
            let mut picked = self.picked.borrow_mut();
            let same = picked.as_ref().is_some_and(|(h, k)| h == host && *k == key);
            *picked = if same {
                None
            } else {
                Some((host.to_owned(), key))
            };
        }
        self.render();
    }

    fn check_cell(&self, host: &HostView, info: &CheckInfo) -> gtk::Widget {
        let current = self
            .picked
            .borrow()
            .as_ref()
            .is_some_and(|(h, k)| h == &host.host && *k == info.key);
        let result = Self::result_of(host, info.key);
        let (state, sentence) = match result {
            None => (
                state_word(Tone::Quiet, "没有检查"),
                String::from("后台程序没有报告这一项。"),
            ),
            Some(check) if check.ok => (state_word(Tone::Ice, "通"), check.detail.clone()),
            Some(check) => (state_word(Tone::Amber, "不通"), check.detail.clone()),
        };
        let inner = cell();
        let head = hbox(8);
        let title = heading(info.label, &["gleanit-cell-title"]);
        title.set_hexpand(true);
        head.append(&title);
        head.append(&state);
        inner.append(&head);
        inner.append(&text(&sentence, &["gleanit-body"]));
        let weak = self.me.clone();
        let host_id = host.host.clone();
        let key = info.key;
        let widget = pickable_cell(&inner, current, move || {
            upgrade(&weak, |page| page.pick(&host_id, key));
        });
        widget.set_widget_name(&format!("check-{}-{}", host.host, info.key));
        widget
    }

    /// 六个开关，和它们合起来的那句话。状态写在字里，不只靠颜色。
    fn access_block(&self, host: &HostView) -> gtk::Box {
        let block = vbox(12);
        block.set_widget_name(&format!("access-{}", host.host));
        block.set_margin_bottom(20);
        block.append(&text(&access_summary(host), &["gleanit-section-note"]));
        let row = gtk::FlowBox::new();
        row.set_selection_mode(gtk::SelectionMode::None);
        row.set_max_children_per_line(6);
        row.set_column_spacing(8);
        row.set_row_spacing(8);
        row.set_halign(gtk::Align::Start);
        for (category, label) in switches(host) {
            let on = allows(&host.access, category);
            let button = button_outline(label, true);
            button.set_widget_name(&format!("access-{}-{label}", host.host));
            if on {
                button.add_css_class("is-pressed");
            }
            button.update_state(&[gtk::accessible::State::Pressed(if on {
                gtk::AccessibleTristate::True
            } else {
                gtk::AccessibleTristate::False
            })]);
            let weak = self.me.clone();
            let id = host.host.clone();
            button.connect_clicked(move |_| {
                upgrade(&weak, |page| page.set_access(&id, Some(category), !on));
            });
            let child = gtk::FlowBoxChild::new();
            child.set_focusable(false);
            child.set_child(Some(&self.ctx.guard(button)));
            row.insert(&child, -1);
        }
        block.append(&row);
        if host.access.origin == Origin::CarriedOver {
            let note = actions();
            note.set_widget_name("access-carried");
            note.append(&state_word(Tone::Amber, "沿用以前的范围"));
            note.append(&text(
                "有这些开关之前它就接上了，所以全开着。",
                &["gleanit-section-note"],
            ));
            let keep = button_text("就这样");
            keep.set_widget_name(&format!("access-keep-{}", host.host));
            let weak = self.me.clone();
            let id = host.host.clone();
            keep.connect_clicked(move |_| upgrade(&weak, |page| page.set_access(&id, None, true)));
            note.append(&self.ctx.guard(keep));
            block.append(&note);
        }
        if let Some((failed, message)) = self.access_failure.borrow().as_ref()
            && failed == &host.host
        {
            block.append(&amber_hint(message));
        }
        block
    }

    fn set_access(&self, host: &str, category: Option<Category>, allowed: bool) {
        let weak = self.me.clone();
        let ctx = self.ctx.clone();
        let id = host.to_owned();
        self.ctx
            .api
            .host_access_set(host.to_owned(), category, allowed, move |result| {
                ctx.note(&result);
                upgrade(&weak, |page| {
                    match result {
                        Ok(data) => {
                            *page.access_failure.borrow_mut() = None;
                            page.ctx.say(match (category, allowed) {
                                (None, _) => "就按现在的范围。",
                                (Some(_), true) => "打开了。",
                                (Some(_), false) => "关上了。",
                            });
                            *page.data.borrow_mut() = Some(data);
                        }
                        Err(error) => {
                            let message = format!("没有改成：{}", error.describe());
                            page.ctx.alert(&message);
                            *page.access_failure.borrow_mut() = Some((id, message));
                        }
                    }
                    page.render();
                });
            });
    }

    /// 从你的产品接：每款一格，点一下就去浏览器里同意，回来在这里核对。
    fn products_block(&self) -> Option<gtk::Box> {
        let products = self.products.borrow();
        let cells: Vec<gtk::Widget> = products
            .as_ref()?
            .products
            .iter()
            .map(|row| self.product_cell(row))
            .collect();
        let group = vbox(0);
        group.set_widget_name("products");
        group.set_margin_bottom(32);
        group.append(&rail_head("接你的产品", &[]));
        group.append(&rail(&cells, 2));
        Some(group)
    }

    fn product_cell(&self, product: &ProductRow) -> gtk::Widget {
        let inner = cell();
        inner.set_widget_name(&format!("product-{}", product.product));
        let head = hbox(8);
        let title = heading(&product.name, &["gleanit-cell-title"]);
        title.set_hexpand(true);
        head.append(&title);
        let tone = if product.connected {
            Tone::Ice
        } else if product.state == "没接" {
            Tone::Quiet
        } else {
            Tone::Amber
        };
        head.append(&state_word(tone, &product.state));
        inner.append(&head);
        inner.append(&text(&product.note, &["gleanit-body"]));
        if let Some(code) = &product.code {
            let digits = line(
                &code
                    .split_at_checked(3)
                    .map_or_else(|| code.clone(), |(a, b)| format!("{a} {b}")),
                &["gleanit-title"],
            );
            digits.set_widget_name("product-code");
            inner.append(&digits);
        }
        let failed = self.product_failure.borrow();
        let failed = failed
            .as_ref()
            .filter(|(id, _)| *id == product.product)
            .map(|(_, message)| message.as_str());
        if let Some(problem) = failed.or(product.problem.as_deref()) {
            inner.append(&amber_hint(problem));
        }
        let row = actions();
        for item in &product.buttons {
            let weak = self.me.clone();
            let (id, act) = (product.product.clone(), item.act);
            if let Some(url) = item.url.clone() {
                let open = button_text(&item.label);
                open.connect_clicked(move |_| browse(&url));
                row.append(&open);
                continue;
            }
            let button = button_outline(&item.label, true);
            button.set_widget_name(&format!("product-{id}-{act:?}"));
            button.connect_clicked(move |_| {
                upgrade(&weak, |page| page.product_act(&id, act));
            });
            row.append(&self.ctx.guard(button));
        }
        inner.append(&row);
        inner.upcast()
    }

    fn product_act(&self, product: &str, act: ProductAct) {
        let (weak, ctx, id) = (self.me.clone(), self.ctx.clone(), product.to_owned());
        self.ctx
            .api
            .product_act(product.to_owned(), act, move |result| {
                ctx.note(&result);
                upgrade(&weak, |page| match result {
                    Ok(mut view) => {
                        if let Some(url) = view.open.take() {
                            browse(&url);
                        }
                        *page.product_failure.borrow_mut() = None;
                        if let Some(now) = view.products.iter().find(|row| row.product == id) {
                            page.ctx
                                .say(&format!("{}：{}。{}", now.name, now.state, now.note));
                        }
                        page.take_products(view);
                        page.render();
                        page.load_hosts();
                    }
                    Err(error) => {
                        let message = error.describe();
                        page.ctx.alert(&message);
                        *page.product_failure.borrow_mut() = Some((id, message));
                        page.render();
                    }
                });
            });
    }

    /// 在等你同意、等你核对的时候，隔两秒看一次；离开这一页就停。
    fn take_products(&self, view: ProductsView) {
        let waiting = view.products.iter().any(|row| row.waiting);
        let changed = self.products.borrow().as_ref() != Some(&view);
        *self.products.borrow_mut() = Some(view);
        if changed {
            self.render();
        }
        if !waiting || self.polling.replace(true) {
            return;
        }
        let weak = self.me.clone();
        gtk::glib::timeout_add_local_once(Duration::from_secs(2), move || {
            upgrade(&weak, |page| {
                page.polling.set(false);
                if page.frame.root.is_mapped() {
                    page.load_products();
                }
            });
        });
    }

    fn load_products(&self) {
        let weak = self.me.clone();
        self.ctx.api.products(move |result| {
            upgrade(&weak, |page| {
                let view = result.ok().or_else(|| page.products.borrow().clone());
                if let Some(view) = view {
                    page.take_products(view);
                }
            });
        });
    }

    fn load_hosts(&self) {
        let weak = self.me.clone();
        let ctx = self.ctx.clone();
        self.ctx.api.hosts(move |result| {
            ctx.note(&result);
            upgrade(&weak, |page| match result {
                Ok(data) => {
                    *page.failure.borrow_mut() = None;
                    if page.data.borrow().as_ref() != Some(&data) {
                        *page.data.borrow_mut() = Some(data);
                        page.render();
                    }
                }
                Err(error) => {
                    if page.data.borrow().is_none() {
                        *page.failure.borrow_mut() = Some(error);
                        page.render();
                    }
                }
            });
        });
    }

    fn edit(&self, draft: Option<Draft>) {
        *self.draft.borrow_mut() = draft;
        self.render();
    }

    /// 信不信得过：满了人数看大家的评分，不满由我们写明凭什么担保；自己也能匿名打一份。
    fn standing_block(&self, view: &StandingView, agent: &AgentStanding) -> gtk::Box {
        let block = vbox(8);
        block.set_widget_name(&format!("standing-{}", agent.id));
        block.set_margin_top(16);
        let note = |words: &str| text(words, &["gleanit-section-note"]);
        let vouch = if agent.vouched {
            String::from("由我们担保：")
        } else {
            format!("我们从 {} 起不再担保：", agent.on)
        };
        let vouch = match &agent.rated {
            None => format!("评分还不足 {} 份，{vouch}", view.enough),
            Some(rated) => {
                let row = hbox(16);
                row.append(&spread(rated.scores));
                let words = vbox(4);
                words.append(&note(&format!(
                    "{:.1} 分，{} 份匿名评分。",
                    rated.score, rated.total
                )));
                if !rated.reasons.is_empty() {
                    words.append(&note(
                        &rated
                            .reasons
                            .iter()
                            .map(|reason| format!("{} {}", reason.text, reason.count))
                            .collect::<Vec<_>>()
                            .join(" · "),
                    ));
                }
                row.append(&words);
                block.append(&row);
                vouch
            }
        };
        block.append(&note(&vouch));
        for why in &agent.why {
            block.append(&note(why));
        }
        let draft = self
            .draft
            .borrow()
            .clone()
            .filter(|draft| draft.agent == agent.id);
        if let Some(draft) = draft {
            block.append(&self.rate_form(view, agent, &draft));
            return block;
        }
        let row = actions();
        if let Some(mine) = &agent.mine {
            row.append(&note(&mine_words(mine)));
        }
        if let Some(barrier) = &agent.barrier {
            row.append(&note(barrier));
            block.append(&row);
            return block;
        }
        let open = button_text(if agent.mine.is_some() {
            "改"
        } else {
            "给它打分"
        });
        open.set_widget_name(&format!("rate-{}", agent.id));
        let weak = self.me.clone();
        let start = Draft {
            agent: agent.id.clone(),
            score: agent.mine.as_ref().map(|mine| mine.score),
            reasons: agent
                .mine
                .as_ref()
                .map(|mine| mine.reasons.clone())
                .unwrap_or_default(),
            problem: None,
        };
        open.connect_clicked(move |_| {
            let start = start.clone();
            upgrade(&weak, |page| page.edit(Some(start)));
        });
        row.append(&self.ctx.guard(open));
        if agent
            .mine
            .as_ref()
            .is_some_and(|mine| mine.send_by_ms.is_some())
        {
            let stop = button_text("不送了");
            stop.set_widget_name(&format!("rate-withhold-{}", agent.id));
            let weak = self.me.clone();
            let id = agent.id.clone();
            stop.connect_clicked(move |_| {
                upgrade(&weak, |page| {
                    let done = page.take_standing("这一份不送了。");
                    page.ctx.api.agent_rate_withhold(id.clone(), done);
                });
            });
            row.append(&self.ctx.guard(stop));
        }
        block.append(&row);
        block
    }

    fn rate_form(&self, view: &StandingView, agent: &AgentStanding, draft: &Draft) -> gtk::Box {
        let form = vbox(8);
        form.set_widget_name("rate-form");
        let note = |words: &str| text(words, &["gleanit-section-note"]);
        form.append(&note("几分"));
        let (weak, now) = (self.me.clone(), draft.clone());
        form.append(&toggles(
            (1..=5_u8)
                .map(|score| {
                    (
                        format!("score-{score}"),
                        score.to_string(),
                        draft.score == Some(score),
                    )
                })
                .collect(),
            Rc::new(move |index| {
                let mut next = now.clone();
                next.score = u8::try_from(index + 1).ok();
                next.problem = None;
                upgrade(&weak, |page| page.edit(Some(next)));
            }),
        ));
        form.append(&note("凭什么，可以不选"));
        let (weak, now) = (self.me.clone(), draft.clone());
        let ids: Vec<String> = view.reasons.iter().map(|r| r.id.clone()).collect();
        form.append(&toggles(
            view.reasons
                .iter()
                .map(|reason| {
                    (
                        format!("reason-{}", reason.id),
                        reason.text.clone(),
                        draft.reasons.contains(&reason.id),
                    )
                })
                .collect(),
            Rc::new(move |index| {
                let mut next = now.clone();
                let Some(id) = ids.get(index) else { return };
                if next.reasons.contains(id) {
                    next.reasons.retain(|other| other != id);
                } else {
                    next.reasons.push(id.clone());
                }
                upgrade(&weak, |page| page.edit(Some(next)));
            }),
        ));
        if let Some(score) = draft.score {
            let picked: String = view
                .reasons
                .iter()
                .filter(|reason| draft.reasons.contains(&reason.id))
                .map(|reason| reason.text.as_str())
                .collect::<Vec<_>>()
                .join("、");
            let why = if picked.is_empty() {
                String::new()
            } else {
                format!("，{picked}")
            };
            let preview = note(&format!(
                "会送出：{}，{score} 分{why}。先用账号领一张认不出是谁的票，半天之内再不带账号地投出去。以后只能在这台设备上改。",
                agent.name
            ));
            preview.set_widget_name("rate-preview");
            form.append(&preview);
        }
        if let Some(problem) = &draft.problem {
            form.append(&amber_hint(problem));
        }
        let row = actions();
        let send = button_outline("匿名送出", true);
        send.set_widget_name("rate-send");
        let (weak, now) = (self.me.clone(), draft.clone());
        send.connect_clicked(move |_| {
            let now = now.clone();
            upgrade(&weak, |page| page.send_rating(now));
        });
        row.append(&self.ctx.guard(send));
        let cancel = button_text("取消");
        let weak = self.me.clone();
        cancel.connect_clicked(move |_| upgrade(&weak, |page| page.edit(None)));
        row.append(&cancel);
        form.append(&row);
        form
    }

    fn send_rating(&self, draft: Draft) {
        let Some(score) = draft.score else {
            self.ctx.alert("先选几分。");
            self.edit(Some(Draft {
                problem: Some(String::from("先选几分。")),
                ..draft
            }));
            return;
        };
        let weak = self.me.clone();
        let ctx = self.ctx.clone();
        self.ctx.api.agent_rate(
            draft.agent.clone(),
            score,
            draft.reasons.clone(),
            move |result| {
                ctx.note(&result);
                upgrade(&weak, |page| match result {
                    Ok(view) => {
                        *page.standing.borrow_mut() = Some(view);
                        page.ctx.say("记下了，晚一点匿名送出。");
                        page.edit(None);
                    }
                    Err(error) => {
                        let problem = error.describe();
                        page.ctx.alert(&problem);
                        page.edit(Some(Draft {
                            problem: Some(problem),
                            ..draft
                        }));
                    }
                });
            },
        );
    }

    fn take_standing(
        &self,
        said: &'static str,
    ) -> impl FnOnce(Result<StandingView, ApiError>) + 'static {
        let (weak, ctx) = (self.me.clone(), self.ctx.clone());
        move |result| {
            ctx.note(&result);
            upgrade(&weak, |page| {
                *page.standing_failure.borrow_mut() = match result {
                    Ok(view) => {
                        *page.standing.borrow_mut() = Some(view);
                        page.ctx.say(said);
                        None
                    }
                    Err(error) => {
                        let problem = error.describe();
                        page.ctx.alert(&problem);
                        Some(problem)
                    }
                };
                page.render();
            });
        }
    }

    /// 评分只在点的时候去取。
    fn ratings(&self, view: &StandingView) -> gtk::Box {
        let block = vbox(8);
        let row = actions();
        let refresh = button_outline("取最新的", true);
        refresh.set_widget_name("ratings-refresh");
        let weak = self.me.clone();
        refresh.connect_clicked(move |_| {
            upgrade(&weak, |page| {
                let done = page.take_standing("取到了最新的评分。");
                page.ctx.api.standing(true, done);
            });
        });
        row.append(&self.ctx.guard(refresh));
        block.append(&row);
        if let Some(problem) = self.standing_failure.borrow().as_ref() {
            block.append(&amber_hint(problem));
        }
        let fetched = view.fetched_ms.map_or_else(
            || String::from("还没有取过。"),
            |at| format!("{} 取的。", format_date_time(at)),
        );
        section("大家的评分", true, Some(&fetched), &block)
    }

    fn host_group(&self, host: &HostView) -> gtk::Box {
        let group = vbox(0);
        group.set_widget_name(&format!("host-{}", host.host));
        group.set_margin_bottom(32);
        let state = if !host.installed {
            state_word(Tone::Quiet, "未安装")
        } else if host.connected {
            state_word(Tone::Ice, "已接上")
        } else {
            state_word(Tone::Amber, "未接上")
        };
        let mut trailing: Vec<gtk::Widget> = vec![state.upcast()];
        if let Some(version) = &host.version {
            trailing.push(line(version, &["gleanit-meta"]).upcast());
        }
        group.append(&rail_head(&host.name, &trailing));
        if host.connected || host.access.origin == Origin::Chosen {
            group.append(&self.access_block(host));
        }
        // 没接上时四项都不通、原因相同：只说一句该做什么，不铺四格一样的「不通」。
        if let Some(giving) = &host.giving {
            group.append(&giving_block(&host.name, giving));
        } else if host.connected && host.checks.is_empty() {
            group.append(&text(
                "它自己连上来的，不在 glit connect 的名单里，所以没有检查可看。",
                &["gleanit-section-note"],
            ));
        } else if host.connected {
            let cells: Vec<gtk::Widget> = CHECKS
                .iter()
                .map(|info| self.check_cell(host, info))
                .collect();
            let grid = rail(&cells, 4);
            grid.set_widget_name("host-checks");
            group.append(&grid);
        } else {
            let note = hbox(6);
            note.set_widget_name(if host.installed {
                "host-not-connected"
            } else {
                "host-not-installed"
            });
            note.append(&text(
                if host.installed {
                    "装了，还没接上。在终端运行"
                } else {
                    "这台设备上没有装它。装上之后在终端运行"
                },
                &["gleanit-section-note"],
            ));
            note.append(&code_chip("glit connect"));
            note.append(&text("，四项检查会列在这里。", &["gleanit-section-note"]));
            group.append(&note);
        }
        if let Some(view) = self.standing.borrow().as_ref()
            && let Some(agent) = view.agents.iter().find(|agent| agent.id == host.host)
        {
            group.append(&self.standing_block(view, agent));
        }
        group
    }

    fn failing(data: &HostsView) -> usize {
        data.hosts
            .iter()
            .filter(|host| host.connected)
            .map(|host| host.checks.iter().filter(|check| !check.ok).count())
            .sum()
    }

    fn draw(&self, data: &HostsView) {
        let body = &self.frame.body;
        crate::ui::clear(body);
        if data.hosts.is_empty() {
            self.frame
                .head
                .set_state(Some((Tone::Amber, String::from("还没有接上"))));
            *self.picked.borrow_mut() = None;
            empty_page(
                body,
                &self.ctx,
                &Situation {
                    kind: "hosts-empty",
                    tone: Tone::Amber,
                    word: "还没有接上",
                    title: "还没有接上任何编程工具",
                    body: "编程工具是你已经在用的工具。聊天和思考都在那里；每次开口前把该记得的带进去，聊完再把新的收回来。",
                    steps: &[
                        Step {
                            title: "装一个编程工具",
                            text: "Claude Code、Codex、OpenCode 都可以。已经在用的那个最好。",
                        },
                        Step {
                            title: "接上一个",
                            text: "在终端运行 glit connect。",
                        },
                        Step {
                            title: "回来看四项",
                            text: "每个编程工具会在这里列出四项检查，逐项写明通不通。",
                        },
                    ],
                    command: Some(("在终端接上这台机器的编程工具：", "glit connect")),
                    facts: Vec::new(),
                    compact: false,
                },
                None,
            );
            if let Some(products) = self.products_block() {
                body.append(&products);
            }
            return;
        }
        let failing = Self::failing(data);
        self.frame.head.set_state(Some(if failing == 0 {
            (Tone::Ice, String::from("每一步都通"))
        } else {
            (Tone::Amber, format!("{failing} 步不通"))
        }));
        if let Some(products) = self.products_block() {
            body.append(&products);
        }
        for host in &data.hosts {
            body.append(&self.host_group(host));
        }
        if let Some(view) = self.standing.borrow().as_ref() {
            body.append(&self.ratings(view));
        }
        let doctor = command_block("逐个编程工具查这四项：", "glit doctor");
        body.append(&section(
            "重新体检",
            true,
            Some("改过编程工具的配置之后，在终端再查一遍。"),
            &doctor,
        ));
    }

    fn provenance(&self) -> Provenance {
        let data = self.data.borrow();
        let picked = self.picked.borrow().clone();
        let found = data.as_ref().and_then(|data| {
            let (host_id, key) = picked?;
            let host = data.hosts.iter().find(|h| h.host == host_id)?;
            let info = CHECKS.iter().find(|c| c.key == key)?;
            Some((host, info))
        });
        let Some((host, info)) = found else {
            return Provenance::sentence(PageKey::Hosts.info().sentence);
        };
        let result = Self::result_of(host, info.key);
        let outcome = match result {
            None => "没有检查",
            Some(check) if check.ok => "通",
            Some(_) => "不通",
        };
        Provenance {
            title: Some(format!("{} · {}", host.name, info.label)),
            lead: info.meaning.to_owned(),
            facts: vec![
                Fact::new("结果", outcome),
                Fact::new("工具", host.name.clone()),
                Fact::mono(
                    "版本",
                    host.version.clone().unwrap_or_else(|| String::from("未知")),
                ),
                Fact::new("接上", if host.connected { "是" } else { "否" }),
            ],
            list: result.map(|check| {
                (
                    String::from(if check.ok {
                        "后台程序报告"
                    } else {
                        "下一步"
                    }),
                    vec![check.detail.clone()],
                )
            }),
            ..Provenance::default()
        }
    }
}

impl Page for HostsPage {
    fn key(&self) -> PageKey {
        PageKey::Hosts
    }

    fn root(&self) -> gtk::Widget {
        self.frame.root.clone().upcast()
    }

    fn load(&self) {
        self.load_products();
        let weak = self.me.clone();
        self.ctx.api.standing(false, move |result| {
            upgrade(&weak, |page| {
                if let Ok(view) = result
                    && page.standing.borrow().as_ref() != Some(&view)
                {
                    *page.standing.borrow_mut() = Some(view);
                    page.render();
                }
            });
        });
        self.load_hosts();
    }

    fn render(&self) {
        let data = self.data.borrow().clone();
        if let Some(data) = data {
            self.draw(&data);
        } else if let Some(error) = self.failure.borrow().clone() {
            let weak = self.me.clone();
            unavailable(
                &self.frame.body,
                &error,
                Rc::new(move || upgrade(&weak, |page| page.load())),
            );
        }
        self.show_provenance();
    }

    fn show_provenance(&self) {
        self.ctx.provenance_for(PageKey::Hosts, self.provenance());
    }
}
