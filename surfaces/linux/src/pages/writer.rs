#![forbid(unsafe_code)]

//! 本人亲手写一段：一个标签、一个文本框、一个按钮。没写成时原因留在框下，写过的字还在。

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk4 as gtk;

use crate::ctx::Ctx;
use crate::ui::{actions, amber_hint, button_outline, button_text, field, hbox, vbox};

/// 收场：成了给 `Ok`，没成给一句人话。
pub type Done = Rc<dyn Fn(Result<(), String>)>;

pub struct WriterSpec {
    /// 控件名，也用来给按钮与文本框起名。
    pub name: &'static str,
    pub label: &'static str,
    pub submit: &'static str,
    pub when_empty: &'static str,
    pub initial: String,
    pub height: i32,
    pub cancel: Option<Rc<dyn Fn()>>,
    pub save: Rc<dyn Fn(String, Done)>,
}

/// 建一个写入框。页面重画时把同一个控件放回去，写到一半的字不会丢。
#[must_use]
pub fn writer(ctx: &Rc<Ctx>, spec: WriterSpec) -> gtk::Box {
    let root = vbox(10);
    root.set_widget_name(spec.name);
    root.set_margin_top(20);

    let view = gtk::TextView::new();
    view.set_wrap_mode(gtk::WrapMode::WordChar);
    view.set_widget_name(&format!("{}-text", spec.name));
    view.set_accepts_tab(false);
    view.set_top_margin(8);
    view.set_bottom_margin(8);
    view.set_left_margin(2);
    view.set_right_margin(2);
    view.set_hexpand(true);
    view.buffer().set_text(&spec.initial);
    crate::a11y::set_label(&view, spec.label);
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroller.set_min_content_height(spec.height);
    scroller.set_hexpand(true);
    scroller.set_child(Some(&view));
    let shell = hbox(0);
    shell.add_css_class("gleanit-input");
    shell.append(&scroller);
    root.append(&field(spec.label, &shell, None));

    let failure = vbox(0);
    root.append(&failure);
    let row = actions();
    let save = button_outline(spec.submit, true);
    save.set_widget_name(&format!("{}-save", spec.name));
    row.append(&ctx.guard(save.clone()));
    if let Some(cancel) = spec.cancel {
        let button = button_text("取消");
        button.set_widget_name(&format!("{}-cancel", spec.name));
        button.connect_clicked(move |_| cancel());
        row.append(&button);
    }
    root.append(&row);

    let show = {
        let ctx = ctx.clone();
        let failure = failure.downgrade();
        Rc::new(move |message: Option<&str>| {
            let Some(failure) = failure.upgrade() else {
                return;
            };
            crate::ui::clear(&failure);
            if let Some(message) = message {
                ctx.alert(message);
                failure.append(&amber_hint(message));
            }
        })
    };
    let busy = Rc::new(RefCell::new(false));
    let write = spec.save;
    let when_empty = spec.when_empty;
    save.connect_clicked(move |_| {
        if *busy.borrow() {
            return;
        }
        let buffer = view.buffer();
        let text = buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .trim()
            .to_owned();
        if text.is_empty() {
            show(Some(when_empty));
            return;
        }
        *busy.borrow_mut() = true;
        let busy: Weak<RefCell<bool>> = Rc::downgrade(&busy);
        let show = show.clone();
        write(
            text,
            Rc::new(move |result| {
                if let Some(busy) = busy.upgrade() {
                    *busy.borrow_mut() = false;
                }
                show(result.err().as_deref());
            }),
        );
    });
    root
}
