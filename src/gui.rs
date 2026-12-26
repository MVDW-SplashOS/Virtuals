//! The application: the machines on the start page, and what is done to them.

pub mod mainwin;
pub mod new;
pub mod page;
pub mod props;
pub mod remote;
pub mod snapshots;
pub mod widgets;

use crate::disk::Res;
use crate::download::{self, Progress};
use crate::model::Machine;
use crate::run::{State, Vm};
use crate::store::Store;
use crate::ui;
use crate::APP_ID;
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

pub struct App {
    pub app: adw::Application,
    pub store: Store,
    pub vms: RefCell<Vec<Rc<Vm>>>,
    pub window: RefCell<Option<Rc<mainwin::Window>>>,
    downloads: RefCell<HashMap<String, Arc<Progress>>>,
    looked: Cell<bool>,
}

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

pub fn startup(app: &adw::Application) {
    glib::set_application_name("Virtuals");
    crate::host::use_own_qemu();
    gtk::Window::set_default_icon_name(APP_ID);
    ui::style(include_str!("style.css"));
    ui::about!(app, APP_ID, "Virtuals");
}

/// `splash-virtuals [--autostart] [--start NAME] [FILE…]`
pub fn command(app: &adw::Application, args: &[String], cwd: Option<PathBuf>) {
    let a = APP.with_borrow_mut(|a| a.get_or_insert_with(|| App::new(app)).clone());
    let mut args = args.iter();
    while let Some(w) = args.next() {
        match w.as_str() {
            // at login, without a window
            "--autostart" => {
                let hold = app.hold();
                glib::spawn_future_local(async move {
                    a.look().await;
                    let all: Vec<_> = a.vms.borrow().iter().filter(|v| v.machine.borrow().autostart).cloned().collect();
                    for v in all {
                        if let Err(e) = v.start().await {
                            a.notify(&v, &format!("{} did not start", v.name()), &e);
                        }
                    }
                    drop(hold);
                });
                return;
            }
            "--start" => {
                let Some(name) = args.next() else { break };
                let v = a.vms.borrow().iter().find(|v| v.name() == *name || v.id() == *name).cloned();
                let w = a.show();
                match v {
                    Some(v) => {
                        w.open(&v);
                        a.act("start", &v);
                    }
                    None => w.toast(&format!("There is no machine called {name}")),
                }
                return;
            }
            f if !f.starts_with("--") => {
                if f.starts_with("vnc://") {
                    let w = a.show();
                    remote::open(&w, crate::remote::Place { name: f[6..].into(), address: f.into(), ..Default::default() }, false);
                    return;
                }
                let p = match f.strip_prefix("file://") {
                    Some(_) => gio::File::for_uri(f).path().unwrap_or_default(),
                    None => cwd.clone().unwrap_or_default().join(f),
                };
                let w = a.show();
                new::open(&w, Some(p));
                return;
            }
            _ => {}
        }
    }
    a.show();
}

impl App {
    pub fn new(app: &adw::Application) -> Rc<App> {
        let store = Store::open();
        let vms = store.all().into_iter().map(|m| Vm::new(&store, m)).collect();
        let a = Rc::new(App { app: app.clone(), store, vms: RefCell::new(vms), window: RefCell::default(), downloads: RefCell::default(), looked: Cell::new(false) });
        let all: Vec<_> = a.vms.borrow().clone();
        all.iter().for_each(|v| a.follow(v));
        a
    }

    fn show(self: &Rc<Self>) -> Rc<mainwin::Window> {
        let w = self.window.borrow().clone();
        let w = w.unwrap_or_else(|| {
            let w = mainwin::Window::new(self);
            self.window.replace(Some(w.clone()));
            let me = Rc::downgrade(self);
            w.window.connect_destroy(move |_| if let Some(a) = me.upgrade() { a.window.take(); });
            w
        });
        w.window.present();
        let a = self.clone();
        glib::spawn_future_local(async move { a.look().await });
        w
    }

    /// Machines from before the app was closed, and downloads that were not done.
    async fn look(self: &Rc<Self>) {
        if self.looked.replace(true) {
            return;
        }
        let all: Vec<_> = self.vms.borrow().clone();
        for v in all {
            if !v.attach().await && v.machine.borrow().fetch.is_some() {
                self.fetch(&v);
            }
        }
    }

    fn follow(self: &Rc<Self>, v: &Rc<Vm>) {
        let me = Rc::downgrade(self);
        v.watch(move |v| if let Some(w) = me.upgrade().and_then(|a| a.window.borrow().clone()) { w.changed(v) });
        let me = Rc::downgrade(self);
        v.trouble.replace(Some(Rc::new(move |v, what| if let Some(a) = me.upgrade() {
            let w = a.window.borrow().clone();
            match w {
                Some(w) => w.toast(&format!("{}: {what}", v.name())),
                None => a.notify(v, &v.name(), what),
            }
        })));
    }

    pub fn add(self: &Rc<Self>, m: Machine) -> Rc<Vm> {
        let v = Vm::new(&self.store, m);
        self.follow(&v);
        self.vms.borrow_mut().push(v.clone());
        self.vms.borrow_mut().sort_by_key(|v| v.name().to_lowercase());
        if let Some(w) = &*self.window.borrow() {
            w.fill();
        }
        v
    }

    pub fn notify(&self, v: &Vm, title: &str, body: &str) {
        let n = gio::Notification::new(title);
        n.set_body(Some(body));
        self.app.send_notification(Some(&v.id()), &n);
    }

    pub fn progress(&self, v: &Vm) -> Option<Arc<Progress>> {
        self.downloads.borrow().get(&v.id()).cloned()
    }

    /// Gets the image of a new machine, puts it in and starts it.
    pub fn fetch(self: &Rc<Self>, v: &Rc<Vm>) {
        let Some(f) = v.machine.borrow().fetch.clone() else { return };
        if self.downloads.borrow().contains_key(&v.id()) {
            return;
        }
        let p = Arc::new(Progress::default());
        self.downloads.borrow_mut().insert(v.id(), p.clone());
        v.set(State::Fetching(None));
        let (weak, p2) = (Rc::downgrade(v), p.clone());
        glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
            let Some(v) = weak.upgrade().filter(|v| matches!(v.state(), State::Fetching(_))) else { return glib::ControlFlow::Break };
            if p2.checking.load(Relaxed) {
                v.set(State::Busy("Checking the download…"));
                return glib::ControlFlow::Break;
            }
            let (d, t) = (p2.done.load(Relaxed), p2.total.load(Relaxed));
            v.set(State::Fetching((t > 0 && d > 0).then(|| d as f64 / t as f64)));
            glib::ControlFlow::Continue
        });
        // closing the window does not stop it
        let (a, v, hold) = (self.clone(), v.clone(), self.app.hold());
        let dir = self.store.images();
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(move || download::fetch(&f, &dir, &p)).await.unwrap_or(Err("The download did not work".into()));
            a.downloads.borrow_mut().remove(&v.id());
            v.set(State::Off);
            match r {
                Ok(file) => {
                    let r = v.change(|m| {
                        m.fetch = None;
                        match m.drives.iter_mut().find(|d| d.cdrom) {
                            Some(d) => d.file = file,
                            None => m.drives.push(crate::model::Drive::cd(file)),
                        }
                    });
                    match r {
                        Ok(()) if a.window.borrow().is_some() => a.act("start", &v),
                        Ok(()) => a.notify(&v, &format!("{} is ready to install", v.name()), "The download is done"),
                        Err(e) => a.failed(&v, "The machine could not be saved", &e),
                    }
                }
                Err(e) if e == download::STOPPED => {}
                Err(e) => a.failed(&v, "The download did not work", &e),
            }
            drop(hold);
        });
    }

    pub fn stop_fetching(&self, v: &Vm) {
        if let Some(p) = self.progress(v) {
            p.stop.store(true, Relaxed);
        }
    }

    pub fn failed(&self, v: &Vm, title: &str, why: &str) {
        match &*self.window.borrow() {
            Some(w) => w.alert(title, why),
            None => self.notify(v, title, why),
        }
    }

    /// The words of the menus, `win.vm`: what::id.
    pub fn act(self: &Rc<Self>, what: &str, v: &Rc<Vm>) {
        let (a, v, what) = (self.clone(), v.clone(), what.to_string());
        let Some(w) = self.window.borrow().clone() else { return };
        glib::spawn_future_local(async move {
            let r: Res<()> = match what.as_str() {
                "open" => { w.open(&v); Ok(()) }
                "start" => {
                    if v.machine.borrow().fetch.is_some() {
                        a.fetch(&v);
                        return;
                    }
                    return if let Err(e) = v.start().await {
                        // a saved state only fits the machine it was saved from
                        let saved = v.machine.borrow().saved;
                        if saved && w.ask("The Machine Could Not Go On", &format!("{e}\n\nIt can start anew. What was open and not saved in it is lost."), "Start Anew", true).await {
                            let r = v.discard_saved().await;
                            if let Err(e) = async { r?; v.start().await }.await {
                                w.alert(&format!("{} Did Not Start", v.name()), &e);
                            }
                        } else if !saved {
                            w.alert(&format!("{} Did Not Start", v.name()), &e);
                        }
                    };
                }
                "pause" => v.pause().await,
                "shutdown" => {
                    let r = v.shut_down().await;
                    if r.is_ok() {
                        w.toast("Asked the system to shut down");
                    }
                    r
                }
                "restart" => if w.ask("Restart the Machine?", "The system in it is not asked: what is not saved is lost.", "Restart", true).await { v.restart().await } else { Ok(()) },
                "off" => if w.ask("Force the Machine Off?", "This is like pulling the plug: what is not saved is lost.", "Force Off", true).await { v.force_off().await } else { Ok(()) },
                "save" => v.save().await,
                "stop-download" => { a.stop_fetching(&v); Ok(()) }
                "snapshots" => { snapshots::open(&w, &v); Ok(()) }
                "properties" => { props::open(&w, &v); Ok(()) }
                "monitor" => { widgets::monitor(&w, &v); Ok(()) }
                "folder" => {
                    gtk::FileLauncher::new(Some(&gio::File::for_path(v.dir()))).launch(Some(&w.window), gio::Cancellable::NONE, |_| ());
                    Ok(())
                }
                "screenshot" => a.picture(&w, &v).await,
                "clone" => a.copy(&w, &v).await,
                "delete" => a.delete(&w, &v).await,
                _ => Ok(()),
            };
            if let Err(e) = r {
                w.alert("That Did Not Work", &e);
            }
        });
    }

    async fn picture(&self, w: &Rc<mainwin::Window>, v: &Rc<Vm>) -> Res<()> {
        let dir = glib::user_special_dir(glib::UserDirectory::Pictures).unwrap_or_else(glib::home_dir).join("Screenshots");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let time = glib::DateTime::now_local().and_then(|d| d.format("%Y-%m-%d %H-%M-%S")).map(|s| s.to_string()).unwrap_or_default();
        v.screenshot(&dir.join(format!("{} {time}.png", v.name().replace('/', "-")))).await?;
        w.toast("Saved in Pictures, Screenshots");
        Ok(())
    }

    async fn copy(self: &Rc<Self>, w: &Rc<mainwin::Window>, v: &Rc<Vm>) -> Res<()> {
        if v.state() != State::Off {
            return Err("Shut the machine down first".into());
        }
        v.set(State::Busy("Making a copy…"));
        let (s, m) = (self.store.clone(), v.machine.borrow().clone());
        let r = gio::spawn_blocking(move || s.copy(&m)).await.unwrap_or(Err("The copy did not work".into()));
        v.set(State::Off);
        let n = self.add(r?);
        w.toast(&format!("{} is a copy of {}", n.name(), v.name()));
        Ok(())
    }

    async fn delete(self: &Rc<Self>, w: &Rc<mainwin::Window>, v: &Rc<Vm>) -> Res<()> {
        let size = crate::disk::size(self.store.used(&v.id()));
        if !w.ask(&format!("Delete {}?", v.name()), &format!("The machine, its snapshots and everything on its disks are gone ({size}). Disks and images in other folders stay."), "Delete", true).await {
            return Ok(());
        }
        self.stop_fetching(v);
        if v.state().on() {
            v.force_off().await?;
        }
        for _ in 0..100 {
            if v.state() == State::Off {
                break;
            }
            glib::timeout_future(std::time::Duration::from_millis(100)).await;
        }
        if v.state() != State::Off {
            return Err("The machine does not stop".into());
        }
        self.store.delete(&v.id())?;
        self.vms.borrow_mut().retain(|o| !Rc::ptr_eq(o, v));
        self.keep_autostart();
        w.close_page(v);
        w.fill();
        Ok(())
    }

    /// One file for all machines that start at login.
    pub fn keep_autostart(&self) {
        let f = glib::user_config_dir().join("autostart").join(format!("{APP_ID}.desktop"));
        if self.vms.borrow().iter().any(|v| v.machine.borrow().autostart) {
            let _ = std::fs::create_dir_all(f.parent().unwrap());
            let _ = std::fs::write(f, format!("[Desktop Entry]\nType=Application\nName=Virtuals\nComment=Starts the virtual machines that are set to\nExec={} --autostart\nIcon=com.splashos.Virtuals\n", crate::host::own_command()));
        } else {
            let _ = std::fs::remove_file(f);
        }
    }
}
