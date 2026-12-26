//! The window: the start page with all machines, and the page of one.

use super::{new, page::Page, remote, widgets, App};
use crate::host::{self, Kvm};
use crate::run::{State, Vm};
use crate::ui::{self, Settings};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub struct Window {
    pub app: Rc<App>,
    pub window: adw::ApplicationWindow,
    pub nav: adw::NavigationView,
    toasts: adw::ToastOverlay,
    grid: gtk::FlowBox,
    stack: gtk::Stack,
    search: gtk::SearchEntry,
    cards: RefCell<HashMap<String, Card>>,
    pub page: RefCell<Option<Rc<Page>>>,
    /// a machine elsewhere, instead of a page
    pub remote: RefCell<Option<Rc<remote::Remote>>>,
    /// QEMUs that something else started; looked for all the time
    pub running: RefCell<Vec<crate::remote::Found>>,
}

struct Card {
    child: gtk::FlowBoxChild,
    shot: gtk::Stack,
    picture: gtk::Picture,
    name: gtk::Label,
    state: gtk::Label,
    dot: gtk::Box,
}

const KEYS: [(&str, &[&str]); 6] = [
    ("win.new", &["<Control>n"]), ("win.search", &["<Control>f"]), ("window.close", &["<Control>w"]), ("app.quit", &["<Control>q"]), ("win.show-help-overlay", &["<Control>question"]), ("win.menu", &["F10"]),
];

impl Window {
    pub fn new(app: &Rc<App>) -> Rc<Window> {
        let s = Settings::open("splash-virtuals");
        let window = adw::ApplicationWindow::builder().application(&app.app).title("Virtuals").default_width(s.int("width", 1080)).default_height(s.int("height", 740)).width_request(360).height_request(300).build();
        if s.bool("maximized", false) {
            window.maximize();
        }

        // ---- the start page
        let header = adw::HeaderBar::new();
        let add = gtk::Button::builder().icon_name("list-add-symbolic").tooltip_text("New Machine").action_name("win.new").build();
        header.pack_start(&add);
        let m = gio::Menu::new();
        m.append(Some("_Keyboard Shortcuts"), Some("win.show-help-overlay"));
        m.append(Some("_About Virtuals"), Some("app.about"));
        let main_menu = gtk::MenuButton::builder().icon_name("open-menu-symbolic").tooltip_text("Main Menu").menu_model(&m).primary(true).build();
        header.pack_end(&main_menu);
        let find = gtk::ToggleButton::builder().icon_name("system-search-symbolic").tooltip_text("Search").build();
        header.pack_end(&find);
        let search = gtk::SearchEntry::builder().placeholder_text("Search machines").hexpand(true).build();
        let bar = gtk::SearchBar::builder().child(&adw::Clamp::builder().maximum_size(420).child(&search).build()).build();
        bar.connect_entry(&search);
        find.bind_property("active", &bar, "search-mode-enabled").bidirectional().sync_create().build();
        let banner = adw::Banner::new("");
        if let Some(t) = host::kvm().words() {
            banner.set_title(t);
            banner.set_revealed(true);
            if host::kvm() == Kvm::Off && !std::path::Path::new("/sys/module/kvm").exists() {
                banner.set_title("Machines are very slow: hardware virtualization (KVM) is not in this kernel, or off in the firmware settings of this computer");
            }
        }
        let grid = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).homogeneous(true).valign(gtk::Align::Start).halign(gtk::Align::Fill).min_children_per_line(1).max_children_per_line(6).row_spacing(12).column_spacing(12)
            .margin_top(18).margin_bottom(18).margin_start(18).margin_end(18).activate_on_single_click(true).build();
        let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).vexpand(true).build();
        stack.add_named(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&adw::Clamp::builder().maximum_size(1500).child(&grid).build()).build(), Some("all"));
        let button = gtk::Button::builder().label("_New Machine…").use_underline(true).halign(gtk::Align::Center).css_classes(["pill", "suggested-action"]).action_name("win.new").build();
        stack.add_named(&adw::StatusPage::builder().icon_name("computer-symbolic").title("No Machines").description("Try another system without changing this computer").child(&button).build(), Some("empty"));
        stack.add_named(&adw::StatusPage::builder().icon_name("edit-find-symbolic").title("No Results").description("Try another name").build(), Some("none"));
        let view = adw::ToolbarView::builder().content(&stack).build();
        view.add_top_bar(&header);
        view.add_top_bar(&bar);
        view.add_top_bar(&banner);
        let nav = adw::NavigationView::new();
        nav.add(&adw::NavigationPage::builder().title("Virtuals").tag("all").child(&view).build());
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&nav));
        window.set_content(Some(&toasts));
        bar.set_key_capture_widget(Some(&view));

        let w = Rc::new(Window { app: app.clone(), window, nav, toasts, grid, stack, search, cards: RefCell::default(), page: RefCell::default(), remote: RefCell::default(), running: RefCell::default() });
        let me = Rc::downgrade(&w);
        w.grid.connect_child_activated(move |_, c| if let Some(w) = me.upgrade() {
            let v = w.app.vms.borrow().iter().find(|v| v.id() == c.widget_name().as_str()).cloned();
            if let Some(v) = v {
                w.open(&v);
            } else if let Some(p) = crate::remote::kept().into_iter().find(|p| p.id == c.widget_name().as_str()) {
                remote::open(&w, p, true);
            } else if let Some(f) = w.running.borrow().iter().find(|f| format!("pid-{}", f.pid) == c.widget_name().as_str()).cloned() {
                if f.place.address.is_empty() {
                    w.alert("This Screen Cannot Be Opened", &format!("{} runs in a window of its own, or without a screen, and Virtuals cannot take that over. Start it with -vnc 127.0.0.1:1, or -display dbus,p2p=on and -qmp.", f.place.name));
                } else {
                    remote::open(&w, f.place, true);
                }
            }
        });
        let me = Rc::downgrade(&w);
        w.search.connect_search_changed(move |_| if let Some(w) = me.upgrade() { w.filter() });
        let me = Rc::downgrade(&w);
        w.nav.connect_popped(move |_, _| if let Some(w) = me.upgrade() {
            let p = w.page.take();
            if let Some(p) = p {
                p.leave();
            }
            let r = w.remote.take();
            if let Some(r) = r {
                r.leave();
            }
            w.shortcuts(true);
            w.fill();
        });

        let act = |name: &str, f: fn(&Rc<Window>)| {
            let me = Rc::downgrade(&w);
            ui::action(&app.app, &w.window, "win", name, &[], move || if let Some(w) = me.upgrade() { f(&w) });
        };
        act("new", |w| new::open(w, None));
        act("menu", |w| if let Some(p) = &*w.page.borrow() { p.open_menu() });
        act("fullscreen", |w| {
            let on = !w.window.is_fullscreen();
            if let Some(p) = &*w.page.borrow() {
                p.fullscreen(on);
            } else if let Some(r) = &*w.remote.borrow() {
                r.fullscreen(on);
            }
        });
        let f = find.clone();
        ui::action(&app.app, &w.window, "win", "search", &[], move || f.set_active(true));
        let a = app.app.clone();
        ui::action(&app.app, &app.app, "app", "quit", &[], move || a.windows().iter().for_each(|w| w.close()));
        let vm = gio::SimpleAction::new("vm", Some(glib::VariantTy::new("(ss)").unwrap()));
        let me = Rc::downgrade(&w);
        vm.connect_activate(move |_, t| {
            let (Some(w), Some((what, id))) = (me.upgrade(), t.and_then(|t| t.get::<(String, String)>())) else { return };
            let v = w.app.vms.borrow().iter().find(|v| v.id() == id).cloned();
            if let Some(v) = v {
                w.app.act(&what, &v);
            }
        });
        w.window.add_action(&vm);
        w.shortcuts(true);
        w.window.set_help_overlay(Some(&help()));

        // an image or a disk dropped on the window
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let me = Rc::downgrade(&w);
        drop.connect_drop(move |_, v, _, _| {
            let f = v.get::<gdk::FileList>().ok().and_then(|l| l.files().first().and_then(|f| f.path()));
            match (me.upgrade(), f) {
                (Some(w), Some(f)) if w.page.borrow().is_none() && w.remote.borrow().is_none() => {
                    new::open(&w, Some(f));
                    true
                }
                _ => false,
            }
        });
        w.window.add_controller(drop);

        let me = Rc::downgrade(&w);
        w.window.connect_close_request(move |win| {
            let s = s_open();
            if !win.is_fullscreen() && !win.is_maximized() {
                s.set_int("width", win.default_width());
                s.set_int("height", win.default_height());
            }
            s.set_bool("maximized", win.is_maximized());
            if let Some(w) = me.upgrade() {
                let p = w.page.take();
                if let Some(p) = p {
                    p.leave();
                }
                // they are processes of their own
                let on: Vec<String> = w.app.vms.borrow().iter().filter(|v| v.state().on()).map(|v| v.name()).collect();
                if !on.is_empty() {
                    let n = gio::Notification::new(&if on.len() == 1 { format!("{} keeps running", on[0]) } else { format!("{} machines keep running", on.len()) });
                    n.set_body(Some("Open Virtuals to come back to it or shut it down"));
                    w.app.app.send_notification(Some("running"), &n);
                }
            }
            glib::Propagation::Proceed
        });

        // pictures of what runs
        let me = Rc::downgrade(&w);
        glib::timeout_add_seconds_local(5, move || {
            let Some(w) = me.upgrade() else { return glib::ControlFlow::Break };
            if w.page.borrow().is_none() && w.window.is_active() {
                let on: Vec<_> = w.app.vms.borrow().iter().filter(|v| v.state() == State::Running).cloned().collect();
                for v in on {
                    let w = w.clone();
                    glib::spawn_future_local(async move {
                        shoot(&v).await;
                        w.changed(&v);
                    });
                }
            }
            glib::ControlFlow::Continue
        });
        w.fill();
        w.look();
        let me = Rc::downgrade(&w);
        glib::timeout_add_seconds_local(3, move || {
            let Some(w) = me.upgrade() else { return glib::ControlFlow::Break };
            // (nobody sees it otherwise)
            if w.page.borrow().is_none() && w.remote.borrow().is_none() && w.window.is_visible() {
                w.look();
            }
            glib::ControlFlow::Continue
        });
        w
    }

    /// Which QEMUs run here that are not ours.
    fn look(self: &Rc<Self>) {
        let (me, own) = (Rc::downgrade(self), self.app.store.run.clone());
        glib::spawn_future_local(async move {
            let Ok(mut now) = gio::spawn_blocking(move || crate::remote::running(&own)).await else { return };
            // kept ones are there already
            let kept = crate::remote::kept();
            now.retain(|f| f.place.address.is_empty() || !kept.iter().any(|p| p.ssh.is_empty() && p.address == f.place.address));
            if let Some(w) = me.upgrade() {
                if *w.running.borrow() != now {
                    w.running.replace(now);
                    w.fill();
                }
            }
        });
    }

    /// With a machine on the page all keys are for the system in it.
    pub fn shortcuts(&self, on: bool) {
        for (a, k) in KEYS {
            self.app.app.set_accels_for_action(a, if on { k } else { &[] });
        }
    }

    pub fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::builder().title(glib::markup_escape_text(text)).timeout(4).build());
    }

    pub fn alert(&self, title: &str, why: &str) {
        let d = adw::AlertDialog::new(Some(title), Some(why));
        d.add_response("ok", "_OK");
        d.present(Some(&self.window));
    }

    pub async fn ask(&self, title: &str, body: &str, yes: &str, bad: bool) -> bool {
        let d = adw::AlertDialog::new(Some(title), Some(body));
        d.add_responses(&[("no", "_Cancel"), ("yes", yes)]);
        d.set_response_appearance("yes", if bad { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
        d.set_default_response(Some("no"));
        d.set_close_response("no");
        d.choose_future(&self.window).await == "yes"
    }

    pub fn open(self: &Rc<Self>, v: &Rc<Vm>) {
        if self.page.borrow().as_ref().is_some_and(|p| Rc::ptr_eq(&p.vm, v)) {
            return;
        }
        self.nav.pop_to_tag("all");
        let p = Page::new(self, v);
        self.nav.push(&p.page);
        self.shortcuts(false);
        self.page.replace(Some(p));
    }

    pub fn close_page(&self, v: &Rc<Vm>) {
        if self.page.borrow().as_ref().is_some_and(|p| Rc::ptr_eq(&p.vm, v)) {
            self.nav.pop();
        }
    }

    /// All cards anew.
    pub fn fill(self: &Rc<Self>) {
        self.grid.remove_all();
        self.cards.take();
        let all: Vec<_> = self.app.vms.borrow().clone();
        for v in &all {
            let c = card(v);
            self.grid.append(&c.child);
            self.cards.borrow_mut().insert(v.id(), c);
            self.changed(v);
        }
        for p in crate::remote::kept() {
            self.grid.append(&remote::card(self, &p));
        }
        for f in self.running.borrow().iter() {
            self.grid.append(&remote::found(f));
        }
        self.filter();
    }

    fn filter(&self) {
        let want = self.search.text().to_lowercase();
        let mut any = false;
        for v in self.app.vms.borrow().iter() {
            let m = v.machine.borrow();
            let yes = m.name.to_lowercase().contains(&want) || m.notes.to_lowercase().contains(&want);
            any |= yes;
            if let Some(c) = self.cards.borrow().get(&m.id) {
                c.child.set_visible(yes);
            }
        }
        let mut others = false;
        let mut c = self.grid.first_child();
        for p in crate::remote::kept() {
            while c.as_ref().is_some_and(|x| x.widget_name() != p.id) {
                c = c.and_then(|x| x.next_sibling());
            }
            let yes = p.name.to_lowercase().contains(&want);
            others = true;
            any |= yes;
            if let Some(c) = &c {
                c.set_visible(yes);
            }
        }
        for f in self.running.borrow().iter() {
            let (id, yes) = (format!("pid-{}", f.pid), f.place.name.to_lowercase().contains(&want));
            let mut c = self.grid.first_child();
            while let Some(x) = c {
                if x.widget_name() == id {
                    x.set_visible(yes);
                }
                c = x.next_sibling();
            }
            others = true;
            any |= yes;
        }
        self.stack.set_visible_child_name(if self.cards.borrow().is_empty() && !others { "empty" } else if any { "all" } else { "none" });
    }

    pub fn changed(&self, v: &Rc<Vm>) {
        if let Some(c) = self.cards.borrow().get(&v.id()) {
            let (s, words) = (v.state(), widgets::state_words(v));
            c.name.set_label(&v.name());
            c.state.set_label(&words);
            c.dot.set_visible(s.on());
            c.dot.set_css_classes(if s == State::Paused { &["dot", "paused"] } else { &["dot"] });
            c.child.update_property(&[gtk::accessible::Property::Label(&format!("{}, {words}", v.name()))]);
            let f = v.dir().join("screen.png");
            let t = gdk::Texture::from_filename(f).ok().filter(|_| s.on() || v.machine.borrow().saved || s == State::Off);
            c.shot.set_visible_child_name(if t.is_some() { "shot" } else { "tile" });
            c.picture.set_paintable(t.as_ref());
            if s.on() { c.picture.remove_css_class("off") } else { c.picture.add_css_class("off") }
        }
        let p = self.page.borrow().clone();
        if let Some(p) = p.filter(|p| Rc::ptr_eq(&p.vm, v)) {
            p.update();
        }
    }
}

fn s_open() -> Settings {
    Settings::open("splash-virtuals")
}

/// The picture for the start page.
pub async fn shoot(v: &Rc<Vm>) {
    let (new, to) = (v.dir().join("screen.new"), v.dir().join("screen.png"));
    if v.screenshot(&new).await.is_ok() {
        let _ = std::fs::rename(new, to);
    }
}

fn card(v: &Rc<Vm>) -> Card {
    let picture = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).can_shrink(true).build();
    let shot = gtk::Stack::builder().css_classes(["shot"]).overflow(gtk::Overflow::Hidden).height_request(150).width_request(240).build();
    shot.add_named(&picture, Some("shot"));
    shot.add_named(&widgets::machine_tile(&v.machine.borrow(), 84), Some("tile"));
    let name = gtk::Label::builder().ellipsize(gtk::pango::EllipsizeMode::End).halign(gtk::Align::Start).css_classes(["name"]).build();
    let dot = gtk::Box::builder().css_classes(["dot"]).valign(gtk::Align::Center).build();
    let state = gtk::Label::builder().ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["dim-label", "caption"]).build();
    let line = gtk::Box::builder().spacing(6).build();
    line.append(&dot);
    line.append(&state);
    let texts = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    texts.append(&name);
    texts.append(&line);
    let more = gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text("Menu").valign(gtk::Align::Center).css_classes(["flat", "circular"]).build();
    let vm = v.clone();
    more.set_create_popup_func(move |b| b.set_menu_model(Some(&widgets::menu(&vm, false))));
    let foot = gtk::Box::builder().spacing(6).build();
    foot.append(&texts);
    foot.append(&more);
    let all = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    // (a picture as wide as it is high would make the card as high as the picture)
    all.append(&shot);
    all.append(&foot);
    let child = gtk::FlowBoxChild::builder().child(&all).css_classes(["card", "activatable", "machine"]).name(v.id()).build();
    let click = gtk::GestureClick::builder().button(3).build();
    let b = more.clone();
    click.connect_pressed(move |_, _, _, _| b.popup());
    child.add_controller(click);
    Card { child, shot, picture, name, state, dot }
}

#[allow(deprecated)] // the dialog that replaces it is not in libadwaita 1.5
fn help() -> gtk::ShortcutsWindow {
    let w = gtk::ShortcutsWindow::builder().modal(true).build();
    let s = gtk::ShortcutsSection::builder().visible(true).build();
    for (title, keys) in [
        ("All Machines", &[("New machine", "<Control>n"), ("Search", "<Control>f"), ("Close the window", "<Control>w")][..]),
        ("In a Machine", &[("Get the keyboard back", "Control_L+Alt_L"), ("Full screen", "F11")]),
    ] {
        let g = gtk::ShortcutsGroup::builder().title(title).build();
        for (t, k) in keys {
            g.add_shortcut(&gtk::ShortcutsShortcut::builder().title(*t).accelerator(*k).build());
        }
        s.add_group(&g);
    }
    w.add_section(&s);
    w
}
