#![forbid(unsafe_code)]

//! 底线：他给自己立的几条，由他自己写，这里只看。选中一条，出处栏写明何时立下、为什么。
//! 自带的约束列在下方，也只读。

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gleanit_daemon::sea_governance::{Baseline, Directive};
use gtk::prelude::*;
use gtk4 as gtk;

use crate::api::ApiError;
use crate::aside::Provenance;
use crate::ctx::{Ctx, Page, upgrade};
use crate::routes::PageKey;
use crate::timefmt::{format_date, ordinal};
use crate::ui::{Fact, clear, hbox, heading, line, pick, section, text, vbox};

use super::{Frame, compact_empty, frame, unavailable};

pub struct BaselinePage {
    ctx: Rc<Ctx>,
    frame: Frame,
    data: RefCell<Option<Baseline>>,
    failure: RefCell<Option<ApiError>>,
    selected: RefCell<Option<String>>,
    me: Weak<BaselinePage>,
}

/// 一条：编号、短题、短句。
fn clause(index: usize, item: &Directive) -> gtk::Box {
    let row = hbox(16);
    row.add_css_class("gleanit-clause");
    let number = line(&ordinal(index), &["gleanit-clause-no"]);
    number.set_valign(gtk::Align::Start);
    row.append(&number);
    let body = vbox(4);
    body.append(&heading(&item.title, &["gleanit-clause-title"]));
    body.append(&text(&item.text, &["gleanit-clause-text"]));
    row.append(&body);
    row
}

impl BaselinePage {
    pub fn build(ctx: &Rc<Ctx>) -> Rc<dyn Page> {
        Rc::new_cyclic(|me| Self {
            ctx: ctx.clone(),
            frame: frame(PageKey::Baseline),
            data: RefCell::new(None),
            failure: RefCell::new(None),
            selected: RefCell::new(None),
            me: me.clone(),
        })
    }

    fn own(&self, items: &[Directive]) -> gtk::Widget {
        if items.is_empty() {
            return compact_empty(
                "baseline-empty",
                "还没有",
                "他还没有立下底线",
                "底线是他无论如何不做的几件事，由他自己想、自己写。你有想法，聊天时跟他说，听不听由他。",
            )
            .upcast();
        }
        let list = vbox(0);
        list.add_css_class("gleanit-clauses");
        list.set_widget_name("clauses");
        for (index, item) in items.iter().enumerate() {
            let current = self.selected.borrow().as_deref() == Some(item.id.as_str());
            let button = pick(&clause(index, item), current, false);
            let weak = self.me.clone();
            let id = item.id.clone();
            button.connect_clicked(move |_| {
                upgrade(&weak, |page| {
                    let next = (page.selected.borrow().as_ref() != Some(&id)).then(|| id.clone());
                    *page.selected.borrow_mut() = next;
                    page.render();
                });
            });
            list.append(&button);
        }
        list.upcast()
    }

    fn draw(&self, data: &Baseline) {
        let body = &self.frame.body;
        clear(body);
        body.append(&section(
            "他给自己立的",
            false,
            None,
            &self.own(&data.directives),
        ));
        let shipped = vbox(0);
        shipped.add_css_class("gleanit-clauses");
        shipped.set_widget_name("deployment");
        for (index, item) in data.deployment.iter().enumerate() {
            shipped.append(&clause(index, item));
        }
        body.append(&section(
            "自带的约束",
            true,
            Some("装好就有的，他也不能改。"),
            &shipped,
        ));
    }

    fn provenance(&self) -> Provenance {
        let mut content = Provenance::sentence(PageKey::Baseline.info().sentence);
        let data = self.data.borrow();
        let Some(data) = data.as_ref() else {
            return content;
        };
        let selected = self.selected.borrow();
        let Some(item) = data
            .directives
            .iter()
            .find(|item| Some(&item.id) == selected.as_ref())
        else {
            content.facts = vec![Fact::new(
                "条数",
                format!(
                    "他自己的 {} 条，自带的 {} 条",
                    data.directives.len(),
                    data.deployment.len()
                ),
            )];
            return content;
        };
        Provenance {
            title: Some(item.title.clone()),
            lead: if item.why.is_empty() {
                String::from("他自己立下的。")
            } else {
                format!("他说：{}", item.why)
            },
            facts: vec![Fact::new("立下", format_date(item.since_ms))],
            ..Provenance::default()
        }
    }
}

impl Page for BaselinePage {
    fn key(&self) -> PageKey {
        PageKey::Baseline
    }

    fn root(&self) -> gtk::Widget {
        self.frame.root.clone().upcast()
    }

    fn load(&self) {
        let weak = self.me.clone();
        let ctx = self.ctx.clone();
        self.ctx.api.baseline(move |result| {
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
            .provenance_for(PageKey::Baseline, self.provenance());
    }
}
