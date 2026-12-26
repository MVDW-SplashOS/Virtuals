//! Snapshots: the machine as it was, to go back to.

use super::mainwin::Window;
use crate::disk;
use crate::run::{State, Vm};
use adw::prelude::*;
use gtk::glib;
use std::rc::Rc;

pub fn open(w: &Rc<Window>, v: &Rc<Vm>) {
    let page = adw::PreferencesPage::new();
    let header = adw::HeaderBar::new();
    let add = gtk::Button::builder().icon_name("list-add-symbolic").tooltip_text("Take a Snapshot").build();
    header.pack_start(&add);
    let view = adw::ToolbarView::builder().content(&page).build();
    view.add_top_bar(&header);
    let d = adw::Dialog::builder().title("Snapshots").content_width(520).content_height(520).child(&view).build();
    let l = Rc::new(List { w: w.clone(), v: v.clone(), page, dialog: d.clone(), group: Default::default() });
    l.fill();
    let me = Rc::downgrade(&l);
    add.connect_clicked(move |b| {
        let (Some(l), b) = (me.upgrade(), b.clone()) else { return };
        glib::spawn_future_local(async move {
            if let Some(name) = l.name().await {
                b.set_sensitive(false);
                let r = l.v.take_snapshot(&name).await;
                b.set_sensitive(true);
                l.done(r);
            }
        });
    });
    // the rows hold the list and the list holds the rows
    let keep = std::cell::RefCell::new(Some(l));
    d.connect_closed(move |_| if let Some(l) = keep.take() {
        if let Some(g) = l.group.take() {
            l.page.remove(&g);
        }
    });
    d.present(Some(&w.window));
}

struct List {
    w: Rc<Window>,
    v: Rc<Vm>,
    page: adw::PreferencesPage,
    dialog: adw::Dialog,
    group: std::cell::RefCell<Option<adw::PreferencesGroup>>,
}

impl List {
    fn done(self: &Rc<Self>, r: disk::Res<()>) {
        if let Err(e) = r {
            self.w.alert("That Did Not Work", &e);
        }
        self.fill();
    }

    async fn name(&self) -> Option<String> {
        let now = glib::DateTime::now_local().and_then(|d| d.format("%e %B, %H:%M")).map(|s| s.trim().to_string()).unwrap_or_default();
        let e = gtk::Entry::builder().text(now).activates_default(true).max_length(80).build();
        let running = self.v.state().on();
        let d = adw::AlertDialog::new(Some("Take a Snapshot"), Some(if running { "With everything that is open in the machine. It stands still for a moment" } else { "Of the disks and settings of the system" }));
        d.set_extra_child(Some(&e));
        d.add_responses(&[("no", "_Cancel"), ("yes", "_Take")]);
        d.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("yes"));
        d.set_close_response("no");
        d.set_focus(Some(&e));
        let ok = d.choose_future(&self.dialog).await == "yes";
        // (qemu-img reads a = as an option)
        let t = e.text().trim().replace(['=', ',', '/'], " ");
        (ok && !t.is_empty()).then_some(t)
    }

    fn fill(self: &Rc<Self>) {
        if let Some(g) = self.group.take() {
            self.page.remove(&g);
        }
        let all = self.v.snapshots();
        let g = adw::PreferencesGroup::builder().description(if all.is_empty() { "Take a snapshot before trying something. You can go back to it, also when the system does not start any more" } else { "Going back throws away what changed since then" }).build();
        for s in all {
            let when = glib::DateTime::from_unix_local(s.date_sec).and_then(|d| d.format("%e %B %Y, %H:%M")).map(|s| s.trim().to_string()).unwrap_or_default();
            let live = if s.vm_state_size > 0 { format!("running, {}", disk::size(s.vm_state_size)) } else { "off".into() };
            let r = adw::ActionRow::builder().title(glib::markup_escape_text(&s.name)).subtitle(format!("{when} · {live}")).build();
            let back = gtk::Button::builder().icon_name("edit-undo-symbolic").tooltip_text("Go Back to This").valign(gtk::Align::Center).css_classes(["flat"]).build();
            let bin = gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text("Delete").valign(gtk::Align::Center).css_classes(["flat"]).build();
            let (l, n) = (self.clone(), s.clone());
            back.connect_clicked(move |_| {
                let (l, n) = (l.clone(), n.clone());
                glib::spawn_future_local(async move {
                    if l.w.ask(&format!("Go Back to “{}”?", n.name), "Everything that changed in the machine since then is lost.", "Go Back", true).await {
                        l.dialog.close();
                        let r = l.v.restore(&n).await;
                        match r {
                            Ok(()) => l.w.toast(&format!("Back at “{}”", n.name)),
                            Err(e) => l.w.alert("That Did Not Work", &e),
                        }
                    }
                });
            });
            let l = self.clone();
            bin.connect_clicked(move |b| {
                b.set_sensitive(false);
                let (l, n) = (l.clone(), s.clone());
                glib::spawn_future_local(async move {
                    let r = if l.w.ask(&format!("Delete “{}”?", n.name), "The machine stays as it is now. You cannot go back to this snapshot any more.", "Delete", true).await { l.v.delete_snapshot(&n.name).await } else { Ok(()) };
                    l.done(r);
                });
            });
            let ready = matches!(self.v.state(), State::Off | State::Running | State::Paused);
            back.set_sensitive(ready);
            bin.set_sensitive(ready);
            r.add_suffix(&back);
            r.add_suffix(&bin);
            g.add(&r);
        }
        self.page.add(&g);
        self.group.replace(Some(g));
    }
}
