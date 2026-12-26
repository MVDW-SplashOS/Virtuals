//! The page of one machine: its screen while it runs, what it is while it is off.

use super::mainwin::{self, Window};
use super::widgets;
use crate::disk;
use crate::display::{combinations, Screen};
use crate::host;
use crate::model::*;
use crate::run::{State, Vm};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

pub struct Page {
    w: std::rc::Weak<Window>,
    pub vm: Rc<Vm>,
    pub page: adw::NavigationPage,
    view: adw::ToolbarView,
    title: adw::WindowTitle,
    stack: gtk::Stack,
    pub screen: Screen,
    off: adw::Bin,
    wait: adw::StatusPage,
    bar: gtk::ProgressBar,
    banner: adw::Banner,
    more: gtk::MenuButton,
    /// only while it runs
    tools: Vec<gtk::Widget>,
    connecting: Cell<bool>,
    seen: RefCell<Option<(State, Machine)>>,
}

impl Page {
    pub fn new(w: &Rc<Window>, v: &Rc<Vm>) -> Rc<Page> {
        let title = adw::WindowTitle::new(&v.name(), "");
        let header = adw::HeaderBar::builder().title_widget(&title).build();
        let more = gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text("Menu").build();
        let vm = v.clone();
        more.set_create_popup_func(move |b| b.set_menu_model(Some(&widgets::menu(&vm, true))));
        header.pack_end(&more);
        let full = gtk::Button::builder().icon_name("view-fullscreen-symbolic").tooltip_text("Full Screen").action_name("win.fullscreen").build();
        header.pack_end(&full);
        let keys = gtk::MenuButton::builder().icon_name("input-keyboard-symbolic").tooltip_text("Send Keys").build();
        header.pack_end(&keys);
        let devices = gtk::MenuButton::builder().icon_name("media-removable-symbolic").tooltip_text("Discs and USB Devices").build();
        header.pack_end(&devices);
        let load = gtk::MenuButton::builder().icon_name("power-profile-performance-symbolic").tooltip_text("Activity").build();
        header.pack_end(&load);

        let screen = Screen::default();
        let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).build();
        let off = adw::Bin::new();
        stack.add_named(&off, Some("off"));
        let bar = gtk::ProgressBar::builder().halign(gtk::Align::Center).width_request(280).build();
        let wait = adw::StatusPage::builder().child(&bar).build();
        stack.add_named(&wait, Some("wait"));
        stack.add_named(&screen, Some("screen"));
        stack.add_named(&adw::StatusPage::builder().icon_name("network-server-symbolic").title("No Screen").description("This machine has no video card. Reach it over the network").build(), Some("blind"));
        let banner = adw::Banner::builder().title("Changes to this machine count after it was shut down").build();
        let view = adw::ToolbarView::builder().content(&stack).build();
        view.add_top_bar(&header);
        view.add_top_bar(&banner);
        let page = adw::NavigationPage::builder().title(v.name()).child(&view).build();
        let tools = vec![full.clone().upcast(), keys.clone().upcast(), devices.clone().upcast(), load.clone().upcast()];
        let p = Rc::new(Page { w: Rc::downgrade(w), vm: v.clone(), page, view, title, stack, screen, off, wait, bar, banner, more, tools, connecting: Cell::new(false), seen: RefCell::default() });

        let weak = Rc::downgrade(&p);
        keys.set_create_popup_func(move |b| if let Some(p) = weak.upgrade() { b.set_popover(Some(&p.key_list())) });
        let weak = Rc::downgrade(&p);
        devices.set_create_popup_func(move |b| if let Some(p) = weak.upgrade() { b.set_popover(Some(&p.device_list())) });
        let vm = v.clone();
        load.set_create_popup_func(move |b| b.set_popover(Some(&activity(&vm))));

        // on the full screen the bar comes down at the top edge
        let weak = Rc::downgrade(&p);
        let m = gtk::EventControllerMotion::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        m.connect_motion(move |_, _, y| if let Some(p) = weak.upgrade() {
            if p.view.is_extend_content_to_top_edge() {
                let on = p.view.reveals_top_bars();
                if !on && y < 2. || on && y > 80. {
                    p.view.set_reveal_top_bars(!on);
                }
            }
        });
        p.view.add_controller(m);
        // F11 is ours, before the system gets it
        let k = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let weak = Rc::downgrade(w);
        k.connect_key_pressed(move |_, key, _, state| match weak.upgrade() {
            Some(w) if key == gdk::Key::F11 && !state.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SHIFT_MASK) => {
                let _ = gtk::prelude::WidgetExt::activate_action(&w.window, "win.fullscreen", None);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        p.view.add_controller(k);
        let weak = Rc::downgrade(&p);
        p.screen.watch_size(move || if let Some(p) = weak.upgrade() { p.words() });
        let weak = p.w.clone();
        p.screen.watch_failure(move || if let Some(w) = weak.upgrade() { w.alert("3D Does Not Work Here", "The pictures of the machine cannot be shown with this graphics card. Shut the machine down and switch off 3D Acceleration in its properties, under Devices.") });
        p.update();
        p
    }

    pub fn open_menu(&self) {
        self.more.popup();
    }

    pub fn fullscreen(&self, on: bool) {
        let Some(w) = self.w.upgrade() else { return };
        w.window.set_fullscreened(on);
        self.view.set_extend_content_to_top_edge(on);
        self.view.set_reveal_top_bars(!on);
        if on {
            w.toast("F11 leaves the full screen, the top edge shows the buttons");
            self.screen.grab_focus();
        }
    }

    pub fn leave(&self) {
        if self.view.is_extend_content_to_top_edge() {
            self.fullscreen(false);
        }
        self.screen.disconnect();
        let v = self.vm.clone();
        glib::spawn_future_local(async move {
            if v.state().on() {
                mainwin::shoot(&v).await;
                v.tell();
            }
        });
    }

    fn words(&self) {
        let v = &self.vm;
        let size = self.screen.size().filter(|_| v.state() == State::Running).map_or(String::new(), |(w, h)| format!(" · {w} × {h}"));
        self.title.set_title(&v.name());
        self.title.set_subtitle(&(widgets::state_words(v) + &size));
        self.page.set_title(&v.name());
    }

    pub fn update(self: &Rc<Self>) {
        let v = &self.vm;
        let s = v.state();
        self.words();
        self.banner.set_revealed(v.stale.get() && s.on());
        self.tools.iter().for_each(|t| t.set_visible(s.on()));
        let m = v.machine.borrow().clone();
        match &s {
            State::Off => {
                self.screen.disconnect();
                if self.view.is_extend_content_to_top_edge() {
                    self.fullscreen(false);
                }
                // (only when something changed: it would lose the focus)
                let now = Some((s.clone(), m.clone()));
                if *self.seen.borrow() != now {
                    self.off.set_child(Some(&self.about(&m)));
                }
                self.seen.replace(now);
                self.stack.set_visible_child_name("off");
                return;
            }
            State::Fetching(_) | State::Busy(_) | State::Starting | State::Stopping => {
                self.wait.set_title(&glib::markup_escape_text(&widgets::state_words(v)));
                self.wait.set_description(match &s {
                    State::Fetching(_) => Some("You can close the window. The machine starts when the download is done and checked"),
                    _ => None,
                });
                match s {
                    State::Fetching(Some(f)) => self.bar.set_fraction(f),
                    _ => {
                        self.bar.pulse();
                    }
                }
                self.bar.set_visible(matches!(s, State::Fetching(_)));
                self.stack.set_visible_child_name("wait");
            }
            State::Running | State::Paused => {
                self.stack.set_visible_child_name(if m.video == Video::None { "blind" } else { "screen" });
                self.screen.set_fit(m.fit);
                self.screen.set_opacity(if s == State::Paused { 0.5 } else { 1. });
                self.attach();
            }
        }
        self.seen.replace(Some((s, m)));
    }

    /// The screen of QEMU into ours.
    fn attach(self: &Rc<Self>) {
        let q = self.vm.qmp.borrow().clone();
        let Some(q) = q.filter(|_| !self.screen.connected() && self.vm.machine.borrow().video != Video::None && !self.connecting.replace(true)) else { return };
        let p = self.clone();
        glib::spawn_future_local(async move {
            let clipboard = p.vm.machine.borrow().clipboard;
            let r = p.screen.connect_to(&q, clipboard).await;
            p.connecting.set(false);
            match (r, p.w.upgrade()) {
                (Ok(()), Some(w)) if w.page.borrow().as_ref().is_some_and(|o| Rc::ptr_eq(o, &p)) => {
                    p.screen.grab_focus();
                }
                // gone away meanwhile
                (Ok(()), _) => p.screen.disconnect(),
                (Err(e), Some(w)) if p.vm.state().on() => w.toast(&format!("The screen cannot be shown: {e}")),
                _ => {}
            }
        });
    }

    /// What the machine is, and the button to start it.
    fn about(self: &Rc<Self>, m: &Machine) -> gtk::Widget {
        let b = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).margin_top(36).margin_bottom(36).margin_start(18).margin_end(18).valign(gtk::Align::Center).build();
        b.append(&widgets::machine_tile(m, 96));
        b.append(&gtk::Label::builder().label(&m.name).css_classes(["title-1"]).wrap(true).justify(gtk::Justification::Center).build());
        if !m.notes.is_empty() {
            b.append(&gtk::Label::builder().label(&m.notes).wrap(true).justify(gtk::Justification::Center).css_classes(["dim-label"]).build());
        }
        let id = self.vm.id();
        let start = gtk::Button::builder().label(if m.fetch.is_some() { "Continue the Download" } else if m.saved { "Continue" } else { "Start" }).halign(gtk::Align::Center).css_classes(["pill", "suggested-action"])
            .action_name("win.vm").action_target(&("start", id.as_str()).to_variant()).build();
        b.append(&start);
        let g = adw::PreferencesGroup::new();
        let fact = |title: &str, words: String| {
            let r = adw::ActionRow::builder().title(title).subtitle(glib::markup_escape_text(&words)).css_classes(["property"]).build();
            g.add(&r);
        };
        fact("Processors and Memory", m.summary());
        let dir = self.vm.dir();
        for d in &m.drives {
            let p = crate::qemu::drive_path(&dir, d);
            if d.cdrom {
                fact("Disc", if d.file.as_os_str().is_empty() { "Empty".into() } else { p.file_name().unwrap_or_default().to_string_lossy().into() });
            } else {
                fact("Disk", match disk::info(&p) {
                    Ok(i) => format!("{}, {} used", disk::room(i.size), disk::size(i.used)),
                    Err(_) => format!("{} is not there", p.display()),
                });
            }
        }
        fact("Network", if m.nics.is_empty() { "None".into() } else {
            m.nics.iter().map(|n| match n.net {
                Net::Nat => "Through this computer".into(),
                Net::Host => "Only this computer".into(),
                Net::Private => format!("Private network “{}”", n.link),
                Net::Bridged => format!("Bridged on {}", n.link),
            }).collect::<Vec<String>>().join(", ")
        });
        let r = widgets::row("Properties", "", None, || ());
        r.set_action_name(Some("win.vm"));
        r.set_action_target_value(Some(&("properties", id.as_str()).to_variant()));
        g.add(&r);
        b.append(&g);
        let c = adw::Clamp::builder().maximum_size(480).child(&b).build();
        gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&c).build().upcast()
    }

    fn key_list(self: &Rc<Self>) -> gtk::Popover {
        let b = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        let pop = gtk::Popover::builder().child(&b).css_classes(["menu"]).build();
        for (name, keys) in combinations() {
            let i = gtk::Button::builder().label(name).css_classes(["flat"]).build();
            if let Some(l) = i.child().and_downcast::<gtk::Label>() {
                l.set_halign(gtk::Align::Start);
            }
            let (p, pop) = (Rc::downgrade(self), pop.downgrade());
            i.connect_clicked(move |_| {
                if let Some(pop) = pop.upgrade() {
                    pop.popdown();
                }
                if let Some(p) = p.upgrade() {
                    p.screen.press(&keys);
                    p.screen.grab_focus();
                }
            });
            b.append(&i);
        }
        pop
    }

    /// Discs to change and USB devices to lend, while it runs.
    fn device_list(self: &Rc<Self>) -> gtk::Popover {
        let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).margin_top(12).margin_bottom(12).margin_start(12).margin_end(12).build();
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(480).width_request(380).child(&page).build();
        let pop = gtk::Popover::builder().child(&scroll).build();
        let discs = adw::PreferencesGroup::builder().title("Discs").build();
        let m = self.vm.machine.borrow().clone();
        for (i, d) in m.drives.iter().enumerate().filter(|(_, d)| d.cdrom) {
            let empty = d.file.as_os_str().is_empty();
            let r = adw::ActionRow::builder().title(if empty { "Empty".into() } else { glib::markup_escape_text(&d.file.file_name().unwrap_or_default().to_string_lossy()) }).build();
            let pick = gtk::Button::builder().icon_name("document-open-symbolic").tooltip_text("Another Disc").valign(gtk::Align::Center).css_classes(["flat"]).build();
            let (p, pop2) = (self.clone(), pop.clone());
            pick.connect_clicked(move |_| {
                pop2.popdown();
                let p = p.clone();
                glib::spawn_future_local(async move {
                    let Some(w) = p.w.upgrade() else { return };
                    if let Some(f) = choose(&w.window, "Choose a Disc", &["iso", "img"]).await {
                        p.report(p.vm.disc(i, f).await);
                    }
                });
            });
            r.add_suffix(&pick);
            if !empty {
                let out = gtk::Button::builder().icon_name("media-eject-symbolic").tooltip_text("Eject").valign(gtk::Align::Center).css_classes(["flat"]).build();
                let (p, pop2) = (self.clone(), pop.clone());
                out.connect_clicked(move |_| {
                    pop2.popdown();
                    let p = p.clone();
                    glib::spawn_future_local(async move { p.report(p.vm.disc(i, PathBuf::new()).await) });
                });
                r.add_suffix(&out);
            }
            discs.add(&r);
        }
        if m.drives.iter().any(|d| d.cdrom) {
            page.append(&discs);
        }
        let usb = adw::PreferencesGroup::builder().title("USB Devices").description("One that is lent is not for this computer until it is given back").build();
        let there = host::usb_devices();
        if there.is_empty() {
            usb.set_description(Some("Nothing is plugged in"));
        }
        for d in there {
            let r = adw::SwitchRow::builder().title(glib::markup_escape_text(&d.id.name)).active(self.vm.lent.borrow().iter().any(|l| (l.0, l.1) == (d.id.vendor, d.id.product))).build();
            let p = self.clone();
            r.connect_active_notify(move |r| {
                let (p, d, on, r) = (p.clone(), d.clone(), r.is_active(), r.clone());
                // (set back after an error: nothing to do then)
                if on == p.vm.lent.borrow().iter().any(|l| (l.0, l.1) == (d.id.vendor, d.id.product)) {
                    return;
                }
                glib::spawn_future_local(async move {
                    let done = if on { p.vm.plug(&d).await } else { p.vm.unplug(d.id.vendor, d.id.product).await };
                    if done.is_err() {
                        r.set_active(!on);
                    }
                    p.report(done);
                });
            });
            usb.add(&r);
        }
        page.append(&usb);
        pop
    }

    fn report(&self, r: disk::Res<()>) {
        if let (Err(e), Some(w)) = (r, self.w.upgrade()) {
            w.toast(&e);
        }
    }
}

/// Asks for a file; None when nothing was chosen.
pub async fn choose(w: &impl IsA<gtk::Window>, title: &str, ends: &[&str]) -> Option<PathBuf> {
    let f = gtk::FileFilter::new();
    f.set_name(Some(title));
    ends.iter().for_each(|e| f.add_suffix(e));
    let all = gtk::FileFilter::new();
    all.set_name(Some("All Files"));
    all.add_pattern("*");
    let l = gio::ListStore::new::<gtk::FileFilter>();
    l.append(&f);
    l.append(&all);
    gtk::FileDialog::builder().title(title).filters(&l).modal(true).build().open_future(Some(w)).await.ok()?.path()
}

/// Two minutes of the processor and the disks.
fn activity(v: &Rc<Vm>) -> gtk::Popover {
    let b = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).margin_top(12).margin_bottom(12).margin_start(12).margin_end(12).build();
    let mut parts = vec![];
    for name in ["Processors", "Disks"] {
        let l = gtk::Label::builder().halign(gtk::Align::Start).css_classes(["heading"]).label(name).margin_top(if parts.is_empty() { 0 } else { 12 }).build();
        let g = gtk::DrawingArea::builder().content_width(320).content_height(80).build();
        b.append(&l);
        b.append(&g);
        parts.push((l, g));
    }
    let memory = gtk::Label::builder().halign(gtk::Align::Start).css_classes(["dim-label"]).margin_top(12).build();
    b.append(&memory);
    for (i, (_, g)) in parts.iter().enumerate() {
        let v = v.clone();
        g.set_draw_func(move |a, c, w, h| {
            let l = v.load.borrow();
            let values: Vec<f64> = if i == 0 { l.cpu.iter().copied().collect() } else {
                let top = l.disk.iter().map(|d| d.0 + d.1).fold(1e6, f64::max);
                l.disk.iter().map(|d| (d.0 + d.1) / top).collect()
            };
            let (w, h) = (w as f64, h as f64);
            let ink = a.color();
            c.set_source_rgba(ink.red() as f64, ink.green() as f64, ink.blue() as f64, 0.08);
            let _ = c.rectangle(0., 0., w, h);
            let _ = c.fill();
            if values.len() < 2 {
                return;
            }
            let x = |i: usize| w - (values.len() - 1 - i) as f64 * w / 119.;
            let y = |v: f64| h - 1. - v * (h - 3.);
            #[allow(deprecated)] // the colour of the user is not in libadwaita 1.5 otherwise
            let accent = a.style_context().lookup_color("accent_color").unwrap_or(ink);
            let set = |alpha: f64| c.set_source_rgba(accent.red() as f64, accent.green() as f64, accent.blue() as f64, alpha);
            c.move_to(x(0), h);
            values.iter().enumerate().for_each(|(i, v)| c.line_to(x(i), y(*v)));
            c.line_to(w, h);
            set(0.2);
            let _ = c.fill();
            values.iter().enumerate().for_each(|(i, v)| if i == 0 { c.move_to(x(0), y(*v)) } else { c.line_to(x(i), y(*v)) });
            set(1.);
            c.set_line_width(1.5);
            let _ = c.stroke();
        });
    }
    let pop = gtk::Popover::builder().child(&b).build();
    let (weak, v) = (pop.downgrade(), v.clone());
    let show = move || {
        let Some(p) = weak.upgrade().filter(|p| p.is_visible()) else { return glib::ControlFlow::Break };
        let l = v.load.borrow();
        parts[0].0.set_label(&format!("Processors: {:.0} %", l.cpu.back().unwrap_or(&0.) * 100.));
        let (r, w) = l.disk.back().copied().unwrap_or_default();
        parts[1].0.set_label(&format!("Disks: {}/s read, {}/s written", disk::size(r as u64), disk::size(w as u64)));
        memory.set_label(&format!("{} of memory in use here, {} set", disk::size(l.memory << 20), size_mb(v.machine.borrow().memory)));
        parts.iter().for_each(|p| p.1.queue_draw());
        drop(p);
        glib::ControlFlow::Continue
    };
    pop.connect_show(move |_| {
        show();
        glib::timeout_add_local(std::time::Duration::from_secs(1), show.clone());
    });
    pop
}
