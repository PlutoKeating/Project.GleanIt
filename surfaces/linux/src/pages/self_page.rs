#![forbid(unsafe_code)]

//! 他：上半是核心价值的发丝线栅格（编号、陈述、自何时起），性情列在其后、字号小一级；
//! 下半是「最近的变化」时间线，每一条变化可以展开证据链（哪几次相处、跨多少天）；
//! 最后是「他独处时」：他回想过什么、出去读了什么、想先提什么，节律写在句子里，不另起一排开关。

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use gleanit_daemon::sea_governance::{IdentityItem, SeaSelf, SelfChange, SelfLately};
use gtk::prelude::*;
use gtk4 as gtk;

use crate::api::ApiError;
use crate::aside::{Event, Provenance};
use crate::ctx::{Ctx, Page, upgrade};
use crate::routes::PageKey;
use crate::timefmt::{excerpt, format_ago, format_date, format_date_time, ordinal, span_days};
use crate::ui::{
    Fact, TickTone, Tone, button_outline, button_text, cell, deflist, hbox, heading, line, pick,
    rail, section, segmented, state_word, text, timeline_item, vbox,
};

use super::entry::owner_mark;
use super::writer::{Done, WriterSpec, writer};
use super::{Frame, compact_empty, empty_page, frame, pickable_cell, unavailable};
use crate::ui::{Situation, Step};

/// 自述那一条的编号。
const ABOUT_ID: &str = "soul";

/// 自述是 Markdown 写的：界面里只要字，不要标记。
fn plain_text(markdown: &str) -> String {
    markdown
        .lines()
        .map(|line| line.trim_start_matches('#').trim())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Selection {
    Identity(String),
    Value(String),
    Temperament(String),
    Change(String),
    Read(String),
}

/// 不打扰时段的几个选择；要别的钟点用 `glit reflect --quiet-hours`。
/// 一个选择：键、标签、钟点（开始, 结束）。
type QuietChoice = (&'static str, &'static str, Option<(u8, u8)>);

const QUIET_CHOICES: [QuietChoice; 3] = [
    ("none", "随时", None),
    ("night", "夜里（23–8 点）", Some((23, 8))),
    ("work", "上班时（9–18 点）", Some((9, 18))),
];

fn quiet_key(hours: Option<(u8, u8)>) -> &'static str {
    QUIET_CHOICES
        .iter()
        .find(|(_, _, h)| *h == hours)
        .map_or("custom", |(key, _, _)| key)
}

/// 他读到的一条去掉前缀与出处，只留要点。
fn read_gist(text: &str) -> String {
    let body = text
        .strip_prefix("（他自己读到的：")
        .and_then(|rest| rest.split_once('）').map(|(_, after)| after))
        .unwrap_or(text);
    body.split(" 出处：")
        .next()
        .unwrap_or(body)
        .trim()
        .to_owned()
}

fn read_source(text: &str) -> Option<String> {
    text.rsplit_once("出处：")
        .map(|(_, source)| source.trim().to_owned())
        .filter(|s| !s.is_empty())
}

pub struct SelfPage {
    ctx: Rc<Ctx>,
    frame: Frame,
    data: RefCell<Option<SeaSelf>>,
    failure: RefCell<Option<ApiError>>,
    selection: RefCell<Option<Selection>>,
    expanded: RefCell<HashSet<String>>,
    rhythm_failure: RefCell<Option<String>>,
    /// 正在改自述时的写入框。
    about_writer: RefCell<Option<gtk::Box>>,
    me: Weak<SelfPage>,
}

impl SelfPage {
    pub fn build(ctx: &Rc<Ctx>) -> Rc<dyn Page> {
        Rc::new_cyclic(|me| Self {
            ctx: ctx.clone(),
            frame: frame(PageKey::SelfPage),
            data: RefCell::new(None),
            failure: RefCell::new(None),
            selection: RefCell::new(None),
            expanded: RefCell::new(HashSet::new()),
            rhythm_failure: RefCell::new(None),
            about_writer: RefCell::new(None),
            me: me.clone(),
        })
    }

    fn select(&self, selection: Selection) {
        {
            let mut current = self.selection.borrow_mut();
            *current = if current.as_ref() == Some(&selection) {
                None
            } else {
                Some(selection)
            };
        }
        self.render();
    }

    fn is_current(&self, selection: &Selection) -> bool {
        self.selection.borrow().as_ref() == Some(selection)
    }

    fn target_statement(target_id: &str, data: &SeaSelf) -> Option<String> {
        data.core_values
            .iter()
            .find(|value| value.id == target_id)
            .map(|value| value.statement.clone())
            .or_else(|| {
                data.temperament
                    .iter()
                    .find(|item| item.id == target_id)
                    .map(|item| item.statement.clone())
            })
            .or_else(|| {
                data.identity
                    .iter()
                    .find(|item| item.id == target_id)
                    .map(|item| item.text.clone())
            })
    }

    /// 名字、自述：每条点开能看来历。
    fn identity_block(&self, items: &[IdentityItem]) -> gtk::Box {
        let list = vbox(0);
        list.set_widget_name("identity");
        list.add_css_class("gleanit-list");
        for item in items {
            let selection = Selection::Identity(item.id.clone());
            let row = hbox(16);
            row.add_css_class("gleanit-row-pad");
            let term = line(&item.label, &["gleanit-meta"]);
            term.set_width_chars(8);
            term.set_valign(gtk::Align::Start);
            row.append(&term);
            let value = text(&plain_text(&item.text), &["gleanit-body"]);
            value.set_hexpand(true);
            row.append(&value);
            if item.source.kind == "owner" {
                row.append(&owner_mark());
            }
            let button = pick(&row, self.is_current(&selection), true);
            button.set_widget_name(&format!("identity-{}", item.id));
            let weak = self.me.clone();
            button.connect_clicked(move |_| {
                upgrade(&weak, |page| page.select(selection.clone()));
            });
            let holder = vbox(0);
            holder.add_css_class("gleanit-row");
            holder.append(&button);
            list.append(&holder);
        }
        list
    }

    /// 「改自述」，点开就地换成写入框；改了他下次开场会知道。
    fn about_editor(&self, items: &[IdentityItem]) -> gtk::Box {
        let holder = vbox(0);
        holder.set_margin_top(16);
        if let Some(open) = self.about_writer.borrow().as_ref() {
            if let Some(parent) = open.parent().and_downcast::<gtk::Box>() {
                parent.remove(open);
            }
            holder.append(open);
            return holder;
        }
        let about = items
            .iter()
            .find(|item| item.id == ABOUT_ID)
            .map(|item| item.text.clone());
        let edit = button_outline(
            if about.is_some() {
                "改自述"
            } else {
                "写一段自述"
            },
            true,
        );
        edit.set_widget_name("about-edit");
        edit.set_halign(gtk::Align::Start);
        let weak = self.me.clone();
        edit.connect_clicked(move |_| {
            let current = about.clone().unwrap_or_default();
            upgrade(&weak, |page| {
                let open = page.new_about_writer(current);
                *page.about_writer.borrow_mut() = Some(open);
                page.render();
            });
        });
        holder.append(&self.ctx.guard(edit));
        holder
    }

    fn new_about_writer(&self, current: String) -> gtk::Box {
        let close = {
            let weak = self.me.clone();
            Rc::new(move || {
                upgrade(&weak, |page| {
                    *page.about_writer.borrow_mut() = None;
                    page.render();
                });
            })
        };
        let weak = self.me.clone();
        let saved = close.clone();
        writer(
            &self.ctx,
            WriterSpec {
                name: "about-writer",
                label: "他的自述，用他的口吻写。旧的一版留在记录里，他下次开场会知道你改过。",
                submit: "保存",
                when_empty: "自述不能是空的。",
                initial: current,
                height: 200,
                cancel: Some(close),
                save: Rc::new(move |text, done: Done| {
                    let page = weak.clone();
                    let saved = saved.clone();
                    upgrade(&weak, |own| {
                        let ctx = own.ctx.clone();
                        own.ctx.api.self_write(text, move |result| {
                            ctx.note(&result);
                            match result {
                                Ok(data) => {
                                    done(Ok(()));
                                    ctx.say("已改好他的自述。");
                                    upgrade(&page, |own| {
                                        *own.data.borrow_mut() = Some(data);
                                        *own.selection.borrow_mut() =
                                            Some(Selection::Identity(ABOUT_ID.to_owned()));
                                    });
                                    saved();
                                }
                                Err(error) => {
                                    done(Err(format!("没有改成：{}", error.describe())));
                                }
                            }
                        });
                    });
                }),
            },
        )
    }

    fn core_section(&self, data: &SeaSelf) -> gtk::Box {
        let content: gtk::Widget = if data.core_values.is_empty() {
            compact_empty(
                "core-empty",
                "还没有",
                "他的核心还没有成形",
                "同一件事在多次相处里反复出现，经过冷却，才会升为核心。这个过程不需要你批准，但每一次都会告诉你。",
            )
            .upcast()
        } else {
            let cells: Vec<gtk::Widget> = data
                .core_values
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    let selection = Selection::Value(value.id.clone());
                    let inner = cell();
                    inner.append(&line(&ordinal(index), &["gleanit-cell-num"]));
                    inner.append(&heading(&value.statement, &["gleanit-cell-title"]));
                    inner.append(&line(
                        &format!("自 {} 起", format_date(value.since_ms)),
                        &["gleanit-meta"],
                    ));
                    let weak = self.me.clone();
                    let target = selection.clone();
                    pickable_cell(&inner, self.is_current(&selection), move || {
                        upgrade(&weak, |page| page.select(target.clone()));
                    })
                })
                .collect();
            let grid = rail(&cells, 3);
            grid.set_widget_name("core-values");
            grid.upcast()
        };
        section(
            "核心价值",
            false,
            Some("一次施压改不了它；只有反复出现的证据可以。"),
            &content,
        )
    }

    fn temperament_section(&self, data: &SeaSelf) -> gtk::Box {
        let cells: Vec<gtk::Widget> = data
            .temperament
            .iter()
            .map(|item| {
                let selection = Selection::Temperament(item.id.clone());
                let inner = cell();
                inner.append(&text(&item.statement, &["gleanit-body"]));
                inner.append(&line(
                    &format!("自 {} 起", format_date(item.since_ms)),
                    &["gleanit-meta"],
                ));
                let weak = self.me.clone();
                let target = selection.clone();
                pickable_cell(&inner, self.is_current(&selection), move || {
                    upgrade(&weak, |page| page.select(target.clone()));
                })
            })
            .collect();
        let grid = rail(&cells, 3);
        grid.set_widget_name("temperament");
        section(
            "性情",
            true,
            Some("他说话和做事的习惯，比核心更容易变。"),
            &grid,
        )
    }

    fn change_item(&self, change: &SelfChange, data: &SeaSelf) -> gtk::Overlay {
        let selection = Selection::Change(change.id.clone());
        let current = self.is_current(&selection);
        let open = self.expanded.borrow().contains(&change.id);
        let target = Self::target_statement(&change.target_id, data);
        let span = span_days(
            &change
                .evidence
                .iter()
                .map(|evidence| evidence.at_ms)
                .collect::<Vec<_>>(),
        );
        let body = vbox(6);
        let summary = text(&change.summary, &["gleanit-timeline-text"]);
        let weak = self.me.clone();
        let target_selection = selection.clone();
        let summary_pick = pick(&summary, current, false);
        summary_pick.connect_clicked(move |_| {
            upgrade(&weak, |page| page.select(target_selection.clone()));
        });
        body.append(&summary_pick);
        let meta = hbox(12);
        if let Some(target) = &target {
            meta.append(&line(
                &format!("落在「{}」", excerpt(target, 18)),
                &["gleanit-meta"],
            ));
        }
        if !change.acknowledged {
            meta.append(&state_word(Tone::Amber, "等你看"));
        }
        body.append(&meta);
        if change.evidence.is_empty() {
            body.append(&line("这次变化没有附带证据", &["gleanit-meta"]));
        } else {
            let toggle = button_text(&format!(
                "证据：{} 次相处，跨 {span} 天",
                change.evidence.len()
            ));
            toggle.set_halign(gtk::Align::Start);
            toggle.set_widget_name("evidence-toggle");
            let weak = self.me.clone();
            let id = change.id.clone();
            toggle.connect_clicked(move |_| {
                upgrade(&weak, |page| {
                    {
                        let mut expanded = page.expanded.borrow_mut();
                        if !expanded.remove(&id) {
                            expanded.insert(id.clone());
                        }
                    }
                    *page.selection.borrow_mut() = Some(Selection::Change(id.clone()));
                    page.render();
                });
            });
            body.append(&toggle);
            if open {
                let list = vbox(6);
                list.set_widget_name("evidence");
                for evidence in &change.evidence {
                    let row = hbox(10);
                    let label = text(
                        &format!("在 {} 里的一次相处", evidence.host),
                        &["gleanit-body"],
                    );
                    label.set_hexpand(true);
                    row.append(&label);
                    row.append(&line(&format_date_time(evidence.at_ms), &["gleanit-meta"]));
                    list.append(&row);
                }
                body.append(&list);
            }
        }
        let tone = if current {
            TickTone::Current
        } else if change.acknowledged {
            TickTone::Neutral
        } else {
            TickTone::Amber
        };
        timeline_item(Some(&format_date(change.at_ms)), &body, tone, false)
    }

    fn changes_section(&self, data: &SeaSelf) -> gtk::Box {
        let content: gtk::Widget = if data.changes.is_empty() {
            compact_empty(
                "changes-empty",
                "没有变化",
                "他最近没有变",
                "他的核心每变一次，这里就多一条，并写明是从哪几次相处里长出来的。",
            )
            .upcast()
        } else {
            let list = vbox(0);
            list.set_widget_name("changes");
            for change in &data.changes {
                list.append(&self.change_item(change, data));
            }
            list.upcast()
        };
        section(
            "最近的变化",
            false,
            Some("他的变化不需要你批准，但每一次都告诉你。"),
            &content,
        )
    }

    /// 一句话里嵌一组单选：「他见面时 [可以先提一件事 | 等我先说]」。
    fn sentence(&self, lead: &str, name: &str, choices: gtk::Box) -> gtk::Box {
        let row = hbox(16);
        row.add_css_class("gleanit-sentence");
        row.set_widget_name(name);
        row.append(&text(lead, &["gleanit-body"]));
        row.append(&self.ctx.guard(choices));
        row
    }

    fn set_rhythm(&self, speak_first: bool, quiet_hours: Option<(u8, u8)>) {
        let weak = self.me.clone();
        let ctx = self.ctx.clone();
        self.ctx
            .api
            .rhythm_set(speak_first, quiet_hours, move |result| {
                ctx.note(&result);
                upgrade(&weak, |page| {
                    match result {
                        Ok(data) => {
                            *page.rhythm_failure.borrow_mut() = None;
                            page.ctx.say(&format!(
                                "已改好：他{}，{}。",
                                if speak_first {
                                    "可以先提一件事"
                                } else {
                                    "等你先说"
                                },
                                quiet_hours.map_or_else(
                                    || String::from("随时可以回想和出去读"),
                                    |(a, b)| format!("{a}–{b} 点之间不打扰"),
                                )
                            ));
                            *page.data.borrow_mut() = Some(data);
                        }
                        Err(error) => {
                            let message = format!("没有改成：{}", error.describe());
                            page.ctx.alert(&message);
                            *page.rhythm_failure.borrow_mut() = Some(message);
                        }
                    }
                    page.render();
                });
            });
    }

    /// 他独处时：左边一栏是他做过的（回想、出去读），右边一栏是他接下来想做的；节律写成两句话。
    fn alone_section(&self, lately: &SelfLately) -> gtk::Box {
        let now = self.ctx.now();
        let did = vbox(0);
        did.set_widget_name("alone-did");
        let reflected = text(
            &lately.last_reflected_ms.map_or_else(
                || {
                    String::from(
                        "还没有回想过你们的相处。你离开编程工具半小时后，他会自己回想一次。",
                    )
                },
                |ms| format!("{}回想过一段相处。", format_ago(ms, now)),
            ),
            &["gleanit-timeline-text"],
        );
        did.append(&timeline_item(
            Some("回想"),
            &reflected,
            TickTone::Neutral,
            false,
        ));
        let read_body = vbox(6);
        read_body.append(&text(
            &lately.last_explored_ms.map_or_else(
                || String::from("还没有出去读过。他只用搜索和读网页，不碰你的文件。"),
                |ms| {
                    format!(
                        "{}出去读过，记下了 {} 条。",
                        format_ago(ms, now),
                        lately.read.len()
                    )
                },
            ),
            &["gleanit-timeline-text"],
        ));
        if !lately.read.is_empty() {
            let list = vbox(6);
            list.set_widget_name("alone-read");
            for item in &lately.read {
                let selection = Selection::Read(item.id.clone());
                let row = hbox(10);
                row.append(&text(
                    &excerpt(&read_gist(&item.text), 48),
                    &["gleanit-body"],
                ));
                let button = pick(&row, self.is_current(&selection), false);
                let weak = self.me.clone();
                button.connect_clicked(move |_| {
                    upgrade(&weak, |page| page.select(selection.clone()));
                });
                list.append(&button);
            }
            read_body.append(&list);
        }
        did.append(&timeline_item(
            Some("出去读"),
            &read_body,
            TickTone::Neutral,
            false,
        ));

        let next = deflist(&[
            Fact::new(
                "他好奇的",
                if lately.curious.is_empty() {
                    String::from("眼下没有。回想时他起了好奇心，会排在这里。")
                } else {
                    lately.curious.join("；")
                },
            ),
            Fact::new(
                "下次想先提",
                lately.bring_up.clone().unwrap_or_else(|| {
                    String::from(if lately.speak_first {
                        "没有。真有必要时他才会先开口。"
                    } else {
                        "你让他等你先说。"
                    })
                }),
            ),
        ]);
        next.set_widget_name("alone-next");
        let left = cell();
        left.append(&did);
        let right = cell();
        right.append(&next);
        let columns = rail(&[left.upcast(), right.upcast()], 2);

        let quiet_hours = lately.quiet_hours;
        let weak = self.me.clone();
        let speak = segmented(
            &[("yes", "可以先提一件事"), ("no", "等我先说")],
            if lately.speak_first { "yes" } else { "no" },
            move |key| {
                upgrade(&weak, |page| page.set_rhythm(key == "yes", quiet_hours));
            },
        );
        let speak_first = lately.speak_first;
        let weak = self.me.clone();
        let options: Vec<(&'static str, &'static str)> = QUIET_CHOICES
            .iter()
            .map(|(key, label, _)| (*key, *label))
            .collect();
        let quiet = segmented(&options, quiet_key(quiet_hours), move |key| {
            if let Some((_, _, hours)) = QUIET_CHOICES.iter().find(|(k, _, _)| *k == key) {
                let hours = *hours;
                upgrade(&weak, |page| page.set_rhythm(speak_first, hours));
            }
        });
        let rhythm = vbox(12);
        rhythm.add_css_class("gleanit-sentences");
        rhythm.set_widget_name("alone-rhythm");
        rhythm.append(&self.sentence("他见面时", "alone-speak", speak));
        rhythm.append(&self.sentence("他不打扰你的时候", "alone-quiet", quiet));
        if quiet_key(quiet_hours) == "custom"
            && let Some((a, b)) = quiet_hours
        {
            rhythm.append(&line(
                &format!("现在是 {a}–{b} 点（用 glit reflect --quiet-hours 设的）"),
                &["gleanit-meta"],
            ));
        }
        if let Some(message) = self.rhythm_failure.borrow().as_ref() {
            rhythm.append(&crate::ui::amber_hint(message));
        }
        let content = vbox(20);
        content.append(&columns);
        content.append(&rhythm);
        let block = section(
            "他独处时",
            false,
            Some(
                "你不在的时候，他用你的编程工具回想、出去读，模型也是用它的；读来的东西没有核实过，只当参考。",
            ),
            &content,
        );
        block.set_widget_name("alone");
        block
    }

    fn draw(&self, data: &SeaSelf) {
        let body = &self.frame.body;
        crate::ui::clear(body);
        let waiting = data.changes.iter().filter(|c| !c.acknowledged).count();
        self.frame
            .head
            .set_state((waiting > 0).then(|| (Tone::Amber, format!("{waiting} 处变化等你看"))));
        let empty = data.identity.is_empty()
            && data.core_values.is_empty()
            && data.temperament.is_empty()
            && data.changes.is_empty()
            && data.lately.last_reflected_ms.is_none()
            && data.lately.read.is_empty();
        if empty {
            *self.selection.borrow_mut() = None;
            empty_page(
                body,
                &self.ctx,
                &Situation {
                    kind: "self-empty",
                    tone: Tone::Quiet,
                    word: "还没有成形",
                    title: "他还没有长出自己的样子",
                    body: "核心价值和性情不是填出来的。同一件事在多次相处里反复出现，经过冷却，才会沉淀成他的一部分。",
                    steps: &[
                        Step {
                            title: "接上编程工具",
                            text: "在终端运行 glit connect，他会住进你已经在用的工具。",
                        },
                        Step {
                            title: "照常相处",
                            text: "不用专门教他。聊过的事他会自己收好。",
                        },
                        Step {
                            title: "回来看",
                            text: "他的核心每变一次，这里就多一条，并写明来处。",
                        },
                    ],
                    command: None,
                    facts: Vec::new(),
                    compact: false,
                },
                Some(("看编程工具接上没有", PageKey::Hosts)),
            );
            return;
        }
        if !data.identity.is_empty() {
            body.append(&self.identity_block(&data.identity));
        }
        body.append(&self.about_editor(&data.identity));
        body.append(&self.core_section(data));
        if !data.temperament.is_empty() {
            body.append(&self.temperament_section(data));
        }
        body.append(&self.changes_section(data));
        body.append(&self.alone_section(&data.lately));
    }

    fn provenance(&self) -> Provenance {
        let data = self.data.borrow();
        let selection = self.selection.borrow().clone();
        let (Some(data), Some(selection)) = (data.as_ref(), selection) else {
            return Provenance::sentence(PageKey::SelfPage.info().sentence);
        };
        match selection {
            Selection::Identity(id) => {
                let Some(item) = data.identity.iter().find(|i| i.id == id) else {
                    return Provenance::sentence(PageKey::SelfPage.info().sentence);
                };
                Provenance {
                    title: Some(item.label.clone()),
                    lead: excerpt(&plain_text(&item.text), 120),
                    facts: vec![
                        Fact::new("来历", item.source.label.clone()),
                        Fact::new("自", format_date(item.since_ms)),
                    ],
                    ..Provenance::default()
                }
            }
            Selection::Value(id) => {
                let Some(value) = data.core_values.iter().find(|v| v.id == id) else {
                    return Provenance::sentence(PageKey::SelfPage.info().sentence);
                };
                let related: Vec<Event> = data
                    .changes
                    .iter()
                    .filter(|change| change.target_id == value.id)
                    .map(|change| Event {
                        at_ms: Some(change.at_ms),
                        text: change.summary.clone(),
                        amber: !change.acknowledged,
                    })
                    .collect();
                Provenance {
                    title: Some(value.statement.clone()),
                    lead: value
                        .rationale
                        .clone()
                        .unwrap_or_else(|| String::from("他没有写下为什么。")),
                    facts: vec![
                        Fact::new("层", "核心价值"),
                        Fact::new("来历", value.source.label.clone()),
                        Fact::new("自", format_date(value.since_ms)),
                        Fact::new("证据", format!("{} 次相处", value.evidence_count)),
                    ],
                    events: Some((String::from("它的变化"), related)),
                    ..Provenance::default()
                }
            }
            Selection::Temperament(id) => {
                let Some(item) = data.temperament.iter().find(|t| t.id == id) else {
                    return Provenance::sentence(PageKey::SelfPage.info().sentence);
                };
                Provenance {
                    title: Some(item.statement.clone()),
                    lead: String::from(
                        "性情是他说话和做事的习惯。它跟着相处慢慢变，不需要证据链。",
                    ),
                    facts: vec![
                        Fact::new("层", "性情"),
                        Fact::new("来历", item.source.label.clone()),
                        Fact::new("自", format_date(item.since_ms)),
                    ],
                    ..Provenance::default()
                }
            }
            Selection::Read(id) => {
                let Some(item) = data.lately.read.iter().find(|r| r.id == id) else {
                    return Provenance::sentence(PageKey::SelfPage.info().sentence);
                };
                let ctx = self.ctx.clone();
                let target = item.id.clone();
                Provenance {
                    title: Some(excerpt(&read_gist(&item.text), 80)),
                    lead: String::from(
                        "这是他独处时自己读到、记下的。没有核实过出处，只当参考；编程工具里引用时会标明来源。",
                    ),
                    facts: vec![
                        Fact::new("层", "往事 · 只当参考"),
                        Fact::new("读到", format_date_time(item.at_ms)),
                        Fact::new(
                            "出处",
                            read_source(&item.text).unwrap_or_else(|| String::from("没有写明")),
                        ),
                    ],
                    link: Some((
                        String::from("在往事里看它"),
                        Rc::new(move || ctx.goto(PageKey::Memories, Some(target.clone()))),
                    )),
                    ..Provenance::default()
                }
            }
            Selection::Change(id) => {
                let Some(change) = data.changes.iter().find(|c| c.id == id) else {
                    return Provenance::sentence(PageKey::SelfPage.info().sentence);
                };
                let target = Self::target_statement(&change.target_id, data);
                let span = span_days(&change.evidence.iter().map(|e| e.at_ms).collect::<Vec<_>>());
                Provenance {
                    title: Some(change.summary.clone()),
                    lead: target.map_or_else(
                        || String::from("这次变化落在一条已经不在的条目上。"),
                        |target| format!("这次变化落在「{target}」上。"),
                    ),
                    facts: vec![
                        Fact::new("时间", format_date_time(change.at_ms)),
                        Fact::new(
                            "证据",
                            if change.evidence.is_empty() {
                                String::from("没有附带")
                            } else {
                                format!("{} 次相处，跨 {span} 天", change.evidence.len())
                            },
                        ),
                        Fact::new(
                            "状态",
                            if change.acknowledged {
                                "已经告诉过你"
                            } else {
                                "等你看"
                            },
                        ),
                    ],
                    events: Some((
                        String::from("长出它的相处"),
                        change
                            .evidence
                            .iter()
                            .map(|e| Event {
                                at_ms: Some(e.at_ms),
                                text: format!("在 {} 里", e.host),
                                amber: false,
                            })
                            .collect(),
                    )),
                    ..Provenance::default()
                }
            }
        }
    }
}

impl Page for SelfPage {
    fn key(&self) -> PageKey {
        PageKey::SelfPage
    }

    fn root(&self) -> gtk::Widget {
        self.frame.root.clone().upcast()
    }

    fn load(&self) {
        let weak = self.me.clone();
        let ctx = self.ctx.clone();
        self.ctx.api.self_page(move |result| {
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
        self.ctx
            .provenance_for(PageKey::SelfPage, self.provenance());
    }
}
