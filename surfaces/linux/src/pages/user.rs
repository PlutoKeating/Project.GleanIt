#![forbid(unsafe_code)]

//! 我：两栏对照——左是偏好（他据此调整做法），右是事实（他据此理解我）。
//! 选中一条，出处栏显示它从哪次相处来、有没有被纠正过；选中的那一行下面是改、不主动提、抹除。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use gleanit_daemon::reflection::SentView;
use gleanit_daemon::sea_governance::{MemoryItem, SeaUser};
use gtk::prelude::*;
use gtk4 as gtk;

use crate::api::ApiError;
use crate::aside::Provenance;
use crate::ctx::{Ctx, Page, upgrade};
use crate::routes::PageKey;
use crate::timefmt::{format_ago, format_date};
use crate::ui::{
    Situation, Step, Tone, amber_hint, button_text, hbox, heading, line, pick, section, segmented,
    text, vbox, vline,
};

use super::entry::{DetailCache, EntryProvenance, Outcome, entry_actions, muted_mark, owner_mark};
use super::writer::{Done, WriterSpec, writer};
use super::{Frame, compact_empty, empty_page, frame, unavailable};

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    id: String,
    text: String,
    since_ms: u64,
    by_owner: bool,
    muted: bool,
    item: Option<MemoryItem>,
}

pub struct UserPage {
    ctx: Rc<Ctx>,
    frame: Frame,
    data: RefCell<Option<SeaUser>>,
    failure: RefCell<Option<ApiError>>,
    selected: RefCell<Option<String>>,
    notice: RefCell<Option<String>>,
    recent: RefCell<HashMap<String, String>>,
    details: Rc<DetailCache>,
    /// 上次送出去的样子与抹不抹；没读到时那一段不出现。
    sent: RefCell<Option<SentView>>,
    sent_open: Cell<bool>,
    sent_failure: RefCell<Option<String>>,
    /// 不离开这台机器的词；没读到时那一段不出现。
    private: RefCell<Option<Vec<String>>>,
    private_failure: RefCell<Option<String>>,
    private_writer: RefCell<Option<gtk::Box>>,
    me: Weak<UserPage>,
}

impl UserPage {
    pub fn build(ctx: &Rc<Ctx>) -> Rc<dyn Page> {
        Rc::new_cyclic(|me| Self {
            ctx: ctx.clone(),
            frame: frame(PageKey::User),
            data: RefCell::new(None),
            failure: RefCell::new(None),
            selected: RefCell::new(None),
            notice: RefCell::new(None),
            recent: RefCell::new(HashMap::new()),
            details: Rc::new(DetailCache::default()),
            sent: RefCell::new(None),
            sent_open: Cell::new(false),
            sent_failure: RefCell::new(None),
            private: RefCell::new(None),
            private_failure: RefCell::new(None),
            private_writer: RefCell::new(None),
            me: me.clone(),
        })
    }

    fn entries(data: &SeaUser) -> (Vec<Entry>, Vec<Entry>) {
        let preferences = data
            .preferences
            .iter()
            .map(|p| Entry {
                id: p.id.clone(),
                text: p.statement.clone(),
                since_ms: p.since_ms,
                by_owner: p.by_owner,
                muted: p.muted,
                item: None,
            })
            .collect();
        let facts = data
            .facts
            .iter()
            .map(|f| Entry {
                id: f.id.clone(),
                text: f.text.clone(),
                since_ms: f.since_ms,
                by_owner: f.by_owner,
                muted: f.muted,
                item: Some(f.clone()),
            })
            .collect();
        (preferences, facts)
    }

    fn find(&self, id: &str) -> Option<Entry> {
        let data = self.data.borrow();
        let data = data.as_ref()?;
        let (preferences, facts) = Self::entries(data);
        preferences
            .into_iter()
            .chain(facts)
            .find(|entry| entry.id == id)
    }

    fn select(&self, id: &str) {
        {
            let mut selected = self.selected.borrow_mut();
            *selected = if selected.as_deref() == Some(id) {
                None
            } else {
                Some(id.to_owned())
            };
        }
        *self.notice.borrow_mut() = None;
        if let Some(id) = self.selected.borrow().clone() {
            self.load_detail(&id);
        }
        self.render();
    }

    fn load_detail(&self, id: &str) {
        let weak = self.me.clone();
        self.details.load(&self.ctx, &self.details, id, move || {
            upgrade(&weak, |page| page.show_provenance());
        });
    }

    fn outcome(&self, old: &str, outcome: &Outcome) {
        let mut current = old.to_owned();
        match outcome {
            Outcome::Updated { id, .. } | Outcome::Muted { id, .. } => {
                // 守护进程让新的一条接替旧的：选中跟着走。
                current.clone_from(id);
                if self.selected.borrow().as_deref() == Some(old) {
                    *self.selected.borrow_mut() = Some(id.clone());
                }
                self.recent
                    .borrow_mut()
                    .insert(id.clone(), String::from("刚刚由你修改"));
                self.details.forget(old);
                self.details.forget(id);
            }
            Outcome::Erased => {
                *self.selected.borrow_mut() = None;
                *self.notice.borrow_mut() = Some(String::from("刚刚由你抹除"));
            }
        }
        self.ctx.overview_changed();
        self.load();
        if *outcome != Outcome::Erased {
            self.load_detail(&current);
        }
    }

    fn row(&self, entry: &Entry) -> gtk::Box {
        let current = self.selected.borrow().as_deref() == Some(entry.id.as_str());
        let holder = vbox(0);
        holder.add_css_class("gleanit-row");
        holder.set_widget_name(&format!("entry-row-{}", entry.id));
        let content = vbox(6);
        content.add_css_class("gleanit-row-pad");
        content.append(&text(&entry.text, &["gleanit-row-text"]));
        let meta = hbox(12);
        meta.append(&line(
            &format!("自 {} 起", format_date(entry.since_ms)),
            &["gleanit-meta"],
        ));
        if entry.by_owner {
            meta.append(&owner_mark());
        }
        if entry.muted {
            meta.append(&muted_mark());
        }
        content.append(&meta);
        let button = pick(&content, current, true);
        let weak = self.me.clone();
        let id = entry.id.clone();
        button.connect_clicked(move |_| upgrade(&weak, |page| page.select(&id)));
        holder.append(&button);
        if current {
            let detail = vbox(0);
            detail.set_margin_start(16);
            detail.set_margin_end(16);
            detail.set_margin_bottom(16);
            let weak = self.me.clone();
            let id = entry.id.clone();
            detail.append(&entry_actions(
                &self.ctx,
                &entry.id,
                &entry.text,
                entry.muted,
                Rc::new(move |outcome| {
                    upgrade(&weak, |page| page.outcome(&id, &outcome));
                }),
            ));
            holder.append(&detail);
        }
        holder
    }

    fn column(
        &self,
        key: &str,
        title: &str,
        sub: &str,
        entries: &[Entry],
        empty: (&str, &str),
    ) -> gtk::Box {
        let column = vbox(10);
        column.set_hexpand(true);
        column.set_widget_name(&format!("column-{key}"));
        column.set_valign(gtk::Align::Start);
        let head = hbox(10);
        let name = heading(title, &["gleanit-cell-title"]);
        name.set_hexpand(true);
        head.append(&name);
        head.append(&line(&format!("{} 条", entries.len()), &["gleanit-meta"]));
        column.append(&head);
        column.append(&text(sub, &["gleanit-section-note"]));
        if entries.is_empty() {
            column.append(&compact_empty(
                &format!("{key}-empty"),
                "还没有",
                empty.0,
                empty.1,
            ));
        } else {
            let list = vbox(0);
            list.add_css_class("gleanit-list");
            for entry in entries {
                list.append(&self.row(entry));
            }
            column.append(&list);
        }
        column
    }

    fn load_sent(&self) {
        let weak = self.me.clone();
        self.ctx.api.sent(move |result| {
            upgrade(&weak, |page| {
                if let Ok(view) = result
                    && page.sent.borrow().as_ref() != Some(&view)
                {
                    *page.sent.borrow_mut() = Some(view);
                    page.render();
                }
            });
        });
    }

    fn set_hide(&self, hide: bool) {
        if self.sent.borrow().as_ref().is_some_and(|v| v.hide == hide) {
            return;
        }
        let weak = self.me.clone();
        let ctx = self.ctx.clone();
        self.ctx.api.sent_hide_set(hide, move |result| {
            ctx.note(&result);
            upgrade(&weak, |page| {
                match result {
                    Ok(view) => {
                        *page.sent.borrow_mut() = Some(view);
                        *page.sent_failure.borrow_mut() = None;
                        ctx.say(if hide {
                            "以后先抹掉再送。"
                        } else {
                            "以后照原样送，密码一类仍会抹掉。"
                        });
                    }
                    Err(error) => {
                        *page.sent_failure.borrow_mut() =
                            Some(format!("没有改成：{}", error.describe()));
                    }
                }
                page.render();
            });
        });
    }

    /// 他回想时送给云端模型的：送之前抹不抹，以及上一次送出去的原样。
    fn sent_section(&self, view: &SentView) -> gtk::Box {
        let content = vbox(12);
        content.set_widget_name("sent");
        let weak = self.me.clone();
        let choice = segmented(
            &[("yes", "先抹掉再送"), ("no", "照原样送")],
            if view.hide { "yes" } else { "no" },
            move |key| upgrade(&weak, |page| page.set_hide(key == "yes")),
        );
        choice.set_widget_name("sent-hide");
        let sentence = hbox(16);
        sentence.add_css_class("gleanit-sentence");
        sentence.append(&line("你说过的话", &["gleanit-body"]));
        sentence.append(&self.ctx.guard(choice));
        content.append(&sentence);
        if let Some(message) = self.sent_failure.borrow().as_ref() {
            content.append(&amber_hint(message));
        }
        if let Some(last) = &view.last {
            let open = self.sent_open.get();
            let toggle = button_text(&if open {
                String::from("收起")
            } else {
                format!(
                    "看上次送出去的样子（{}）",
                    format_ago(last.at_ms, self.ctx.now())
                )
            });
            toggle.set_widget_name("sent-open");
            toggle.set_halign(gtk::Align::Start);
            let weak = self.me.clone();
            toggle.connect_clicked(move |_| {
                upgrade(&weak, |page| {
                    page.sent_open.set(!open);
                    page.render();
                });
            });
            content.append(&toggle);
            if open {
                let body = text(&last.text, &["gleanit-body"]);
                body.set_widget_name("sent-text");
                body.set_selectable(true);
                content.append(&body);
            }
        } else {
            content.append(&line("还没有送出去过。", &["gleanit-meta"]));
        }
        let block = section(
            "送出去之前",
            true,
            Some(
                "他回想时要用云端模型。认得出的人名、单位、地点和号码先在这台机器上换成代号，回来再换回去；难免有漏的。密码一类始终抹掉。",
            ),
            &content,
        );
        block.set_margin_top(40);
        block
    }

    fn load_private(&self) {
        let weak = self.me.clone();
        self.ctx.api.private_terms(move |result| {
            upgrade(&weak, |page| {
                if let Ok(terms) = result
                    && page.private.borrow().as_ref() != Some(&terms)
                {
                    *page.private.borrow_mut() = Some(terms);
                    page.render();
                }
            });
        });
    }

    fn set_private(&self, term: String, keep: bool, done: Option<Done>) {
        let weak = self.me.clone();
        let ctx = self.ctx.clone();
        self.ctx.api.private_term_set(term, keep, move |result| {
            ctx.note(&result);
            let outcome = match result {
                Ok(terms) => {
                    ctx.say(if keep { "加上了。" } else { "去掉了。" });
                    upgrade(&weak, |page| {
                        *page.private.borrow_mut() = Some(terms);
                        if keep {
                            *page.private_writer.borrow_mut() = None;
                        }
                    });
                    Ok(())
                }
                Err(error) => Err(format!("没有改成：{}", error.describe())),
            };
            if let Some(done) = done {
                done(outcome);
            } else {
                upgrade(&weak, |page| {
                    *page.private_failure.borrow_mut() = outcome.err();
                });
            }
            upgrade(&weak, |page| page.render());
        });
    }

    /// 不离开这台机器的词：送往云端模型之前先抹掉。
    fn private_section(&self, terms: &[String]) -> gtk::Box {
        let content = vbox(8);
        content.set_widget_name("private-terms");
        for term in terms {
            let row = hbox(12);
            row.append(&text(term, &["gleanit-body"]));
            let drop = button_text("去掉");
            drop.set_widget_name(&format!("private-drop-{term}"));
            crate::a11y::set_label(&drop, &format!("去掉「{term}」"));
            let weak = self.me.clone();
            let word = term.clone();
            drop.connect_clicked(move |_| {
                upgrade(&weak, |page| page.set_private(word.clone(), false, None));
            });
            row.append(&self.ctx.guard(drop));
            content.append(&row);
        }
        if let Some(message) = self.private_failure.borrow().as_ref() {
            content.append(&amber_hint(message));
        }
        let writer = {
            let mut slot = self.private_writer.borrow_mut();
            slot.get_or_insert_with(|| {
                let weak = self.me.clone();
                writer(
                    &self.ctx,
                    WriterSpec {
                        name: "private-writer",
                        label: "一个词，例如公司名、项目代号、街道名",
                        submit: "加上",
                        when_empty: "写一个词再点。",
                        initial: String::new(),
                        height: 36,
                        cancel: None,
                        save: Rc::new(move |word, done| {
                            upgrade(&weak, |page| page.set_private(word, true, Some(done)));
                        }),
                    },
                )
            })
            .clone()
        };
        if let Some(parent) = writer.parent().and_downcast::<gtk::Box>() {
            parent.remove(&writer);
        }
        content.append(&writer);
        let block = section(
            "不离开这台机器的词",
            true,
            Some(
                "他回想和出去读的时候，姓名、电话、邮箱、地址、证件号和密码会先抹掉。还有别的，写在这里。",
            ),
            &content,
        );
        block.set_margin_top(40);
        block
    }

    fn draw(&self, data: &SeaUser) {
        let body = &self.frame.body;
        crate::ui::clear(body);
        self.draw_entries(data);
        if let Some(view) = self.sent.borrow().as_ref() {
            body.append(&self.sent_section(view));
        }
        if let Some(terms) = self.private.borrow().as_ref() {
            body.append(&self.private_section(terms));
        }
    }

    fn draw_entries(&self, data: &SeaUser) {
        let body = &self.frame.body;
        let (preferences, facts) = Self::entries(data);
        if preferences.is_empty() && facts.is_empty() {
            *self.selected.borrow_mut() = None;
            empty_page(
                body,
                &self.ctx,
                &Situation {
                    kind: "user-empty",
                    tone: Tone::Quiet,
                    word: "还没有",
                    title: "他还没有记下关于你的事",
                    body: "偏好和事实都从相处里来：你怎么说话、在意什么、提到过什么。不用专门告诉他，也不用在这里填。",
                    steps: &[
                        Step {
                            title: "接上编程工具",
                            text: "在终端运行 glit connect。",
                        },
                        Step {
                            title: "照常用你的工具",
                            text: "聊过的会收回来，审过一遍才写下。",
                        },
                        Step {
                            title: "回来核对",
                            text: "他记下的每一条都在这里，可以改、不主动提或抹除。",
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
        let preferences_column = self.column(
            "preferences",
            "偏好",
            "他据此调整做法",
            &preferences,
            (
                "他还没有记下你的偏好",
                "你在相处里反复表现出的做法——怎么回答、多长、什么语气——会被记到这里。",
            ),
        );
        let facts_column = self.column(
            "facts",
            "事实",
            "他据此理解你",
            &facts,
            (
                "他还没有记下关于你的事实",
                "你提到过的、关于你自己的事会被记到这里：你做什么、在意什么、正在经历什么。",
            ),
        );
        let narrow = self.ctx.narrow();
        let columns = if narrow { vbox(28) } else { hbox(0) };
        columns.set_widget_name("user-columns");
        if narrow {
            columns.append(&preferences_column);
            columns.append(&facts_column);
        } else {
            preferences_column.set_margin_end(28);
            facts_column.set_margin_start(28);
            columns.append(&preferences_column);
            columns.append(&vline());
            columns.append(&facts_column);
        }
        body.append(&columns);
    }

    fn provenance(&self) -> Provenance {
        let selected = self.selected.borrow().clone();
        let Some(entry) = selected.and_then(|id| self.find(&id)) else {
            let mut content = Provenance::sentence(PageKey::User.info().sentence);
            content.recent = self.notice.borrow().clone();
            return content;
        };
        let detail = self.details.get(&entry.id);
        EntryProvenance {
            text: &entry.text,
            since_ms: entry.since_ms,
            by_owner: entry.by_owner,
            item: entry.item.as_ref(),
            detail: detail.as_ref(),
            recent: self.recent.borrow().get(&entry.id).cloned(),
            now: self.ctx.now(),
        }
        .build()
    }
}

impl Page for UserPage {
    fn key(&self) -> PageKey {
        PageKey::User
    }

    fn root(&self) -> gtk::Widget {
        self.frame.root.clone().upcast()
    }

    fn load(&self) {
        self.load_sent();
        self.load_private();
        let weak = self.me.clone();
        let ctx = self.ctx.clone();
        self.ctx.api.user(move |result| {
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
        self.ctx.provenance_for(PageKey::User, self.provenance());
    }
}
