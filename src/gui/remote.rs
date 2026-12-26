//! Another QEMU: asking for its address, and its page.

use super::mainwin::Window;
use super::widgets::{self, row};
use crate::display::Screen;
use crate::model::uuid;
use crate::remote::{self, Place};
use crate::vnc::Wrong;
use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::json;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// Where is it?
pub fn ask(w: &Rc<Window>) {
    let p = adw::PreferencesPage::new();
    let d = adw::Dialog::builder().title("Connect to a Running Machine").content_width(540).content_height(560).build();
    let running: Vec<remote::Found> = w.running.borrow().iter().filter(|f| !f.place.address.is_empty()).cloned().collect();
    if !running.is_empty() {
        let g = adw::PreferencesGroup::builder().title("Running on This Computer").build();
        for r in running {
            let (w, d, r2) = (w.clone(), d.downgrade(), r.place.clone());
            g.add(&row(&r.place.name, &r.by, Some("computer-symbolic"), move || {
                if let Some(d) = d.upgrade() {
                    d.force_close();
                }
                open(&w, r2.clone(), true);
            }));
        }
        p.add(&g);
    }
    let g = adw::PreferencesGroup::builder().title("Address").description("Of its screen (VNC or SPICE), as localhost:5901, or of the control socket of QEMU, as /run/vm.sock").build();
    let address = adw::EntryRow::builder().title("Address").build();
    let ssh = adw::EntryRow::builder().title("Through SSH, as user@computer (optional)").build();
    g.add(&address);
    g.add(&ssh);
    p.add(&g);
    p.add(&adw::PreferencesGroup::builder().description("VNC and SPICE hide nothing on the way: use SSH for other computers. With SSH, the address is as seen from there, and you need a key (ssh-copy-id)").build());
    let go = gtk::Button::builder().label("C_onnect").use_underline(true).css_classes(["suggested-action"]).sensitive(false).build();
    let h = adw::HeaderBar::new();
    h.pack_end(&go);
    let v = adw::ToolbarView::builder().content(&p).build();
    v.add_top_bar(&h);
    d.set_child(Some(&v));
    let b = go.clone();
    address.connect_changed(move |a| b.set_sensitive(!a.text().trim().is_empty()));
    for e in [&address, &ssh] {
        let b = go.clone();
        e.connect_entry_activated(move |_| b.emit_clicked());
    }
    let (w2, d2) = (w.clone(), d.downgrade());
    let ends = (address.clone(), ssh);
    go.connect_clicked(move |_| {
        let (a, s) = (ends.0.text().trim().to_string(), ends.1.text().trim().to_string());
        if let Some(d) = d2.upgrade() {
            d.force_close();
        }
        open(&w2, Place { name: if s.is_empty() { a.clone() } else { s.clone() }, address: a, ssh: s, ..Place::default() }, false);
    });
    d.set_focus(Some(&address));
    d.present(Some(&w.window));
}

pub struct Remote {
    w: Weak<Window>,
    place: RefCell<Place>,
    page: adw::NavigationPage,
    view: adw::ToolbarView,
    title: adw::WindowTitle,
    stack: gtk::Stack,
    status: adw::StatusPage,
    pub screen: Screen,
    keys: gtk::MenuButton,
    full: gtk::Button,
    more: gtk::MenuButton,
    link: RefCell<Option<remote::Remote>>,
    /// not to be put on the start page: it is there, or found by itself
    kept: bool,
}

/// `kept`: it is on the start page already.
pub fn open(w: &Rc<Window>, place: Place, kept: bool) {
    w.nav.pop_to_tag("all");
    let title = adw::WindowTitle::new(&place.name, "Connecting…");
    let header = adw::HeaderBar::builder().title_widget(&title).build();
    let more = gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text("Menu").visible(false).build();
    let full = gtk::Button::builder().icon_name("view-fullscreen-symbolic").tooltip_text("Full Screen").action_name("win.fullscreen").visible(false).build();
    let keys = gtk::MenuButton::builder().icon_name("input-keyboard-symbolic").tooltip_text("Send Keys").visible(false).build();
    header.pack_end(&more);
    header.pack_end(&full);
    header.pack_end(&keys);
    let screen = Screen::default();
    let s = screen.downgrade();
    keys.set_create_popup_func(move |b| if let Some(s) = s.upgrade() { b.set_popover(Some(&widgets::key_list(&s))) });
    let status = adw::StatusPage::builder().title("Connecting…").build();
    let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).build();
    stack.add_named(&status, Some("status"));
    stack.add_named(&screen, Some("screen"));
    let view = adw::ToolbarView::builder().content(&stack).build();
    view.add_top_bar(&header);
    let page = adw::NavigationPage::builder().title(&place.name).child(&view).build();
    let r = Rc::new(Remote { w: Rc::downgrade(w), place: RefCell::new(place), page, view, title, stack, status, screen, keys, full, more, link: RefCell::default(), kept });

    let acts = gio::SimpleActionGroup::new();
    for name in ["pause", "shutdown", "restart", "off", "again"] {
        let a = gio::SimpleAction::new(name, None);
        let me = Rc::downgrade(&r);
        a.connect_activate(move |_, _| if let Some(r) = me.upgrade() { glib::spawn_future_local(async move { r.act(name).await }); });
        acts.add_action(&a);
    }
    r.view.insert_action_group("remote", Some(&acts));
    super::page::edges(&r.view, w);
    let me = Rc::downgrade(&r);
    r.screen.watch_size(move || if let Some(r) = me.upgrade() { r.words() });
    w.nav.push(&r.page);
    w.shortcuts(false);
    w.remote.replace(Some(r.clone()));
    glib::spawn_future_local(async move { r.connect(kept).await });
}

impl Remote {
    fn here(self: &Rc<Self>) -> Option<Rc<Window>> {
        self.w.upgrade().filter(|w| w.remote.borrow().as_ref().is_some_and(|r| Rc::ptr_eq(r, self)))
    }

    fn words(&self) {
        let p = self.place.borrow();
        let size = self.screen.size().map_or(String::new(), |(w, h)| format!(" · {w} × {h}"));
        self.title.set_title(&p.name);
        let at = if p.address.starts_with("libvirt:") { "On this computer" } else if p.ssh.is_empty() { &p.address } else { &p.ssh };
        self.title.set_subtitle(&format!("{at}{size}"));
    }

    fn fail(&self, why: &str) {
        self.screen.disconnect();
        self.link.take();
        self.title.set_subtitle("Not connected");
        [self.keys.upcast_ref::<gtk::Widget>(), self.full.upcast_ref(), self.more.upcast_ref()].iter().for_each(|w| w.set_visible(false));
        self.status.set_icon_name(Some("network-offline-symbolic"));
        self.status.set_title("Not Connected");
        self.status.set_description(Some(&glib::markup_escape_text(why)));
        let b = gtk::Button::builder().label("Try Again").halign(gtk::Align::Center).css_classes(["pill", "suggested-action"]).action_name("remote.again").build();
        self.status.set_child(Some(&b));
        self.stack.set_visible_child_name("status");
    }

    async fn connect(self: &Rc<Self>, kept: bool) {
        self.status.set_icon_name(None);
        self.status.set_title("Connecting…");
        self.status.set_description(None);
        self.status.set_child(gtk::Widget::NONE);
        let place = self.place.borrow().clone();
        let Some(w) = self.here() else { return };
        let run = w.app.store.run.clone();
        let mut password: Option<String> = None;
        let link = loop {
            match remote::connect(&place, password.as_deref(), &run).await {
                Ok(l) => break l,
                Err(_) if self.here().is_none() => return,
                Err(Wrong::Password) => match self.password(&w, password.is_some()).await {
                    Some(p) => password = Some(p),
                    None => return self.fail("This machine wants a password"),
                },
                Err(Wrong::Other(e)) => return self.fail(&e),
            }
        };
        // left meanwhile
        if self.here().is_none() {
            return;
        }
        let me = Rc::downgrade(self);
        if let Some(v) = &link.screen {
            v.on_end(Box::new(move |e| if let Some(r) = me.upgrade() { r.fail(e) }));
            self.screen.connect_other(v.clone());
        } else if let Some(q) = &link.qmp {
            if let Err(e) = self.screen.connect_to(q, true).await {
                return self.fail(&e);
            }
        }
        if let Some(q) = &link.qmp {
            let me = Rc::downgrade(self);
            q.listen(move |event, _| if let Some(r) = me.upgrade() {
                match event {
                    "" => r.fail("The machine is off, or somebody else took over"),
                    "STOP" => r.screen.set_opacity(0.5),
                    "RESUME" => r.screen.set_opacity(1.),
                    _ => {}
                }
            });
        }
        if !kept && place.id.is_empty() {
            let mut p = place.clone();
            p.id = uuid();
            if !link.name.is_empty() {
                p.name = link.name.clone();
            }
            let mut all = remote::kept();
            // the same one again
            match all.iter().find(|o| (&o.address, &o.ssh) == (&p.address, &p.ssh)) {
                Some(o) => p = o.clone(),
                None => {
                    all.push(p.clone());
                    if let Err(e) = remote::keep(&all) {
                        w.toast(&e);
                    }
                }
            }
            self.place.replace(p);
        }
        let m = gio::Menu::new();
        let control = link.qmp.is_some() || link.libvirt.is_some();
        if control {
            for part in [&[("_Pause or Go On", "remote.pause")][..], &[("Shut _Down", "remote.shutdown"), ("_Restart", "remote.restart"), ("_Force Off", "remote.off")]] {
                let s = gio::Menu::new();
                part.iter().for_each(|(l, a)| s.append(Some(l), Some(a)));
                m.append_section(None, &s);
            }
        }
        self.more.set_menu_model(Some(&m));
        self.more.set_visible(control);
        self.keys.set_visible(true);
        self.full.set_visible(true);
        self.link.replace(Some(link));
        self.words();
        self.stack.set_visible_child_name("screen");
        self.screen.grab_focus();
    }

    async fn password(&self, w: &Rc<Window>, again: bool) -> Option<String> {
        let e = gtk::PasswordEntry::builder().show_peek_icon(true).activates_default(true).build();
        let d = adw::AlertDialog::new(Some("Password"), Some(if again { "That was not the password" } else { "This machine wants a password" }));
        d.set_extra_child(Some(&e));
        d.add_responses(&[("no", "_Cancel"), ("yes", "C_onnect")]);
        d.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("yes"));
        d.set_close_response("no");
        d.set_focus(Some(&e));
        (d.choose_future(&w.window).await == "yes").then(|| e.text().to_string())
    }

    async fn act(self: &Rc<Self>, what: &str) {
        let Some(w) = self.here() else { return };
        if what == "again" {
            return self.connect(self.kept).await;
        }
        let l = self.link.borrow().as_ref().and_then(|l| l.libvirt.clone());
        if let Some(l) = l {
            let r = match what {
                "pause" => l.act("toggle").await,
                "shutdown" => l.act("shutdown").await,
                "restart" if w.ask("Restart the Machine?", "The system in it is not asked: what is not saved is lost.", "Restart", true).await => l.act("reset").await,
                "off" if w.ask("Force the Machine Off?", "This is like pulling the plug: what is not saved is lost.", "Force Off", true).await => l.act("destroy").await,
                _ => Ok(()),
            };
            if let Err(e) = r {
                w.toast(&e);
            }
            return;
        }
        let q = self.link.borrow().as_ref().and_then(|l| l.qmp.clone());
        let Some(q) = q else { return };
        let r = match what {
            "pause" => {
                let on = q.run("query-status", json!({})).await.is_ok_and(|s| s["running"] == true);
                q.run(if on { "stop" } else { "cont" }, json!({})).await
            }
            "shutdown" => q.run("system_powerdown", json!({})).await,
            "restart" if w.ask("Restart the Machine?", "The system in it is not asked: what is not saved is lost.", "Restart", true).await => q.run("system_reset", json!({})).await,
            "off" if w.ask("Force the Machine Off?", "This is like pulling the plug: what is not saved is lost.", "Force Off", true).await => {
                let _ = q.run("quit", json!({})).await;
                return;
            }
            _ => return,
        };
        if let Err(e) = r {
            w.toast(&e);
        }
    }

    pub fn fullscreen(&self, on: bool) {
        let Some(w) = self.w.upgrade() else { return };
        w.window.set_fullscreened(on);
        self.view.set_extend_content_to_top_edge(on);
        self.view.set_reveal_top_bars(!on);
        self.screen.grab_focus();
    }

    pub fn leave(&self) {
        if self.view.is_extend_content_to_top_edge() {
            self.fullscreen(false);
        }
        self.screen.disconnect();
        self.link.take();
    }
}

/// One that was found running here. It is on the start page as long as it runs.
pub fn found(f: &remote::Found) -> gtk::FlowBoxChild {
    let dot = gtk::Box::builder().css_classes(["dot"]).valign(gtk::Align::Center).build();
    let c = tile("computer-symbolic", &f.place.name, &format!("Running · {}", f.by), Some(&dot), None);
    c.set_widget_name(&format!("pid-{}", f.pid));
    c
}

/// On the start page, next to our own.
pub fn card(w: &Rc<Window>, p: &Place) -> gtk::FlowBoxChild {
    let bin = gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text("Remove from This List").valign(gtk::Align::Center).css_classes(["flat", "circular"]).build();
    let (w, id) = (Rc::downgrade(w), p.id.clone());
    bin.connect_clicked(move |_| {
        let mut all = remote::kept();
        all.retain(|p| p.id != id);
        let r = remote::keep(&all);
        if let Some(w) = w.upgrade() {
            if let Err(e) = r {
                w.toast(&e);
            }
            // (not while the button itself is pressed)
            glib::idle_add_local_once(move || w.fill());
        }
    });
    let c = tile("network-server-symbolic", &p.name, if p.ssh.is_empty() { &p.address } else { &p.ssh }, None, Some(&bin));
    c.set_widget_name(&p.id);
    c
}

fn tile(icon: &str, name: &str, words: &str, dot: Option<&gtk::Box>, end: Option<&gtk::Button>) -> gtk::FlowBoxChild {
    let shot = gtk::Box::builder().css_classes(["shot"]).height_request(150).width_request(240).build();
    shot.append(&gtk::Image::builder().icon_name(icon).pixel_size(64).hexpand(true).vexpand(true).css_classes(["dim-label"]).build());
    let title = gtk::Label::builder().label(name).ellipsize(gtk::pango::EllipsizeMode::End).halign(gtk::Align::Start).css_classes(["name"]).build();
    let line = gtk::Box::builder().spacing(6).build();
    if let Some(d) = dot {
        line.append(d);
    }
    line.append(&gtk::Label::builder().label(words).ellipsize(gtk::pango::EllipsizeMode::Middle).css_classes(["dim-label", "caption"]).build());
    let texts = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    texts.append(&title);
    texts.append(&line);
    let foot = gtk::Box::builder().spacing(6).build();
    foot.append(&texts);
    if let Some(e) = end {
        foot.append(e);
    }
    let all = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    all.append(&shot);
    all.append(&foot);
    let c = gtk::FlowBoxChild::builder().child(&all).css_classes(["card", "activatable", "machine"]).build();
    c.update_property(&[gtk::accessible::Property::Label(&format!("{name}, {words}"))]);
    c
}
