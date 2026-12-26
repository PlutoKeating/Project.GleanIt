#![forbid(unsafe_code)]

//! 工具：每个工具先是六个开关（它看得到哪几类、能不能记），再是四格检查——送核心、送往事、收新事、压缩后不丢。
//! 状态都写成字：通的说一句现状，不通的说下一步怎么做。

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gleanit_daemon::access::{Category, HostAccess, Origin};
use gleanit_daemon::product_giving::GivingView;
use gleanit_daemon::sea_governance::{HostCheck, HostView, HostsView};
use gtk::prelude::*;
use gtk4 as gtk;

use crate::api::ApiError;
use crate::aside::Provenance;
use crate::ctx::{Ctx, Page, upgrade};
use crate::routes::PageKey;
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
    if let Some(url) = giving.pairing_url.clone() {
        let row = actions();
        row.append(&state_word(Tone::Amber, "还差一步"));
        row.append(&note(&format!("在 {name} 里点同意之后才开始送。")));
        let open = button_text(&format!("打开 {name}"));
        open.set_widget_name("giving-pair");
        open.connect_clicked(move |button| {
            let window = button.root().and_downcast::<gtk::Window>();
            gtk::UriLauncher::new(&url).launch(
                window.as_ref(),
                gtk::gio::Cancellable::NONE,
                |_| {},
            );
        });
        row.append(&open);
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

pub struct HostsPage {
    ctx: Rc<Ctx>,
    frame: Frame,
    data: RefCell<Option<HostsView>>,
    failure: RefCell<Option<ApiError>>,
    picked: RefCell<Option<(String, &'static str)>>,
    access_failure: RefCell<Option<(String, String)>>,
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
            return;
        }
        let failing = Self::failing(data);
        self.frame.head.set_state(Some(if failing == 0 {
            (Tone::Ice, String::from("每一步都通"))
        } else {
            (Tone::Amber, format!("{failing} 步不通"))
        }));
        for host in &data.hosts {
            body.append(&self.host_group(host));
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
