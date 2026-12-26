//! Small pieces of more than one page.

use super::mainwin::Window;
use crate::catalog::{self, Entry};
use crate::display::{combinations, Screen};
use crate::model::{Machine, System};
use crate::run::{State, Vm};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::rc::Rc;

/// The first letter of a system on its colour: the logos are their makers'.
pub fn tile(name: &str, color: &str, size: i32) -> gtk::Widget {
    let l = gtk::Label::builder().label(name.chars().next().unwrap_or('?').to_uppercase().to_string()).width_request(size).height_request(size)
        .halign(gtk::Align::Center).valign(gtk::Align::Center).css_classes(["tile", if size > 60 { "large" } else { "small" }]).accessible_role(gtk::AccessibleRole::Presentation).build();
    let class = format!("c{}", color.trim_start_matches('#'));
    COLORS.with_borrow_mut(|known| if !known.contains(&class) {
        let p = gtk::CssProvider::new();
        p.load_from_string(&format!(".tile.{class} {{ background: linear-gradient(to bottom, shade({color}, 1.15), {color}); }}"));
        if let Some(d) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&d, &p, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        known.push(class.clone());
    });
    l.add_css_class(&class);
    l.upcast()
}

thread_local! {
    static COLORS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(vec![]) };
}

pub fn machine_tile(m: &Machine, size: i32) -> gtk::Widget {
    match catalog::all().into_iter().find(|e| e.id == m.from) {
        Some(Entry { name, color, .. }) => tile(&name, &color, size),
        None => tile(&m.name, match m.system { System::Windows => "#0078d4", System::Linux => "#5e6b7d", System::Other => "#8a6d9e" }, size),
    }
}

pub fn state_words(v: &Vm) -> String {
    match v.state() {
        State::Off if v.machine.borrow().fetch.is_some() => "Download paused".into(),
        State::Off if v.machine.borrow().saved => "Saved".into(),
        State::Off => "Off".into(),
        State::Fetching(None) => "Downloading…".into(),
        State::Fetching(Some(f)) => format!("Downloading, {:.0} %", f * 100.),
        State::Busy(w) => w.into(),
        State::Starting => "Starting…".into(),
        State::Running => "Running".into(),
        State::Paused => "Paused".into(),
        State::Stopping => "Stopping…".into(),
    }
}

/// What can be done with a machine now.
pub fn menu(v: &Vm, on_page: bool) -> gio::Menu {
    let menu = gio::Menu::new();
    let id = v.id();
    let section = |items: &[(&str, &str)]| {
        let s = gio::Menu::new();
        for (label, what) in items {
            let i = gio::MenuItem::new(Some(label), None);
            i.set_action_and_target_value(Some("win.vm"), Some(&(*what, id.as_str()).to_variant()));
            s.append_item(&i);
        }
        menu.append_section(None, &s);
    };
    if !on_page {
        section(&[("_Open", "open")]);
    }
    match v.state() {
        State::Off => {
            section(&[(if v.machine.borrow().fetch.is_some() { "_Continue the Download" } else if v.machine.borrow().saved { "_Continue" } else { "_Start" }, "start")]);
            section(&[("Sna_pshots", "snapshots"), ("Make a _Copy", "clone"), ("Show the _Folder", "folder")]);
        }
        s @ (State::Running | State::Paused) => {
            section(&[(if s == State::Paused { "_Go On" } else { "_Pause" }, "pause"), ("Save and _Close", "save")]);
            section(&[("Shut _Down", "shutdown"), ("_Restart", "restart"), ("_Force Off", "off")]);
            section(&[("Sna_pshots", "snapshots"), ("_Take a Screenshot", "screenshot"), ("QEMU _Monitor", "monitor"), ("Show the _Folder", "folder")]);
        }
        State::Fetching(_) => section(&[("_Pause the Download", "stop-download")]),
        _ => section(&[("Show the _Folder", "folder")]),
    }
    section(&[("P_roperties", "properties"), ("_Delete…", "delete")]);
    menu
}

/// A row that opens something.
pub fn row(title: &str, subtitle: &str, icon: Option<&str>, f: impl Fn() + 'static) -> adw::ActionRow {
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(title)).subtitle(glib::markup_escape_text(subtitle)).activatable(true).build();
    if let Some(i) = icon {
        r.add_prefix(&gtk::Image::from_icon_name(i));
    }
    r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    r.connect_activated(move |_| f());
    r
}

/// The monitor of QEMU, for those who know it.
pub fn monitor(w: &Rc<Window>, v: &Rc<Vm>) {
    let text = gtk::TextView::builder().editable(false).cursor_visible(false).monospace(true).left_margin(12).right_margin(12).top_margin(12).bottom_margin(12).wrap_mode(gtk::WrapMode::WordChar).build();
    text.buffer().set_text("Type help for all commands, or info status.\n");
    let entry = gtk::Entry::builder().placeholder_text("Command").hexpand(true).css_classes(["command"]).margin_start(12).margin_end(12).margin_top(6).margin_bottom(12).build();
    let scroll = gtk::ScrolledWindow::builder().child(&text).vexpand(true).build();
    let view = adw::ToolbarView::builder().content(&scroll).build();
    view.add_top_bar(&adw::HeaderBar::new());
    view.add_bottom_bar(&entry);
    let d = adw::Dialog::builder().title("QEMU Monitor").content_width(720).content_height(520).child(&view).focus_widget(&entry).build();
    let v = v.clone();
    entry.connect_activate(move |e| {
        let line = e.text().to_string();
        e.set_text("");
        let (v, text, scroll) = (v.clone(), text.clone(), scroll.clone());
        glib::spawn_future_local(async move {
            let q = v.qmp.borrow().clone();
            let r = match q {
                Some(q) => q.monitor(&line).await.unwrap_or_else(|e| e),
                None => "The machine is off".into(),
            };
            let b = text.buffer();
            b.insert(&mut b.end_iter(), &format!("\n> {line}\n{r}"));
            glib::timeout_future(std::time::Duration::from_millis(50)).await;
            scroll.vadjustment().set_value(scroll.vadjustment().upper());
        });
    });
    d.present(Some(&w.window));
}

/// Keys that this computer would keep for itself.
pub fn key_list(screen: &Screen) -> gtk::Popover {
    let b = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
    let pop = gtk::Popover::builder().child(&b).css_classes(["menu"]).build();
    for (name, keys) in combinations() {
        let i = gtk::Button::builder().label(name).css_classes(["flat"]).build();
        if let Some(l) = i.child().and_downcast::<gtk::Label>() {
            l.set_halign(gtk::Align::Start);
        }
        let (s, pop) = (screen.downgrade(), pop.downgrade());
        i.connect_clicked(move |_| {
            if let Some(pop) = pop.upgrade() {
                pop.popdown();
            }
            if let Some(s) = s.upgrade() {
                s.press(&keys);
                s.grab_focus();
            }
        });
        b.append(&i);
    }
    pop
}
