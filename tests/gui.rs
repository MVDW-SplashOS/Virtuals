//! The real windows with a real QEMU. `SPLASH_SHOTS=<dir>` saves pictures;
//! `gui looks` or `gui machine` runs one part, so both can run side by side.
//! Without QEMU only the looks are tested.

use adw::prelude::*;
use gtk::{gio, glib};
use splash_virtuals::gui::{self, mainwin::Window, new, props, snapshots, App};
use splash_virtuals::model::*;
use splash_virtuals::run::{State, Vm};
use splash_virtuals::{host, ui, APP_ID};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

fn spin(ms: u64) {
    until(ms, || false);
}

fn until(ms: u64, f: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_millis(ms);
    let c = glib::MainContext::default();
    while Instant::now() < end {
        if f() {
            return true;
        }
        if !c.iteration(false) {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    f()
}

fn wait<T: 'static>(seconds: u64, f: impl std::future::Future<Output = T> + 'static) -> T {
    let r = Rc::new(Cell::new(None));
    let r2 = r.clone();
    glib::spawn_future_local(async move { r2.set(Some(f.await)) });
    let done = Rc::new(Cell::new(None));
    assert!(until(seconds * 1000, || { done.set(r.take().or(done.take())); let d = done.take(); let y = d.is_some(); done.set(d); y }), "took longer than {seconds} s");
    done.take().unwrap()
}

fn shot(w: &impl IsA<gtk::Widget>, name: &str) {
    spin(500);
    if let Some(d) = std::env::var_os("SPLASH_SHOTS") {
        assert!(ui::screenshot(w, &PathBuf::from(d).join(format!("{name}.png"))), "{name}");
    }
}

/// The first widget below `w` that is shown and fits.
fn find(w: &gtk::Widget, f: &dyn Fn(&gtk::Widget) -> bool) -> Option<gtk::Widget> {
    if w.is_mapped() && f(w) {
        return Some(w.clone());
    }
    let mut c = w.first_child();
    while let Some(x) = c {
        if let Some(r) = find(&x, f) {
            return Some(r);
        }
        c = x.next_sibling();
    }
    None
}

fn row(w: &impl IsA<gtk::Widget>, title: &str) -> adw::PreferencesRow {
    find(w.upcast_ref(), &|w| w.downcast_ref::<adw::PreferencesRow>().is_some_and(|r| r.title() == title)).unwrap_or_else(|| panic!("no row {title}")).downcast().unwrap()
}

fn has_text(w: &impl IsA<gtk::Widget>, text: &str) -> bool {
    find(w.upcast_ref(), &|w| w.downcast_ref::<gtk::Label>().is_some_and(|l| l.text().contains(text))).is_some()
}

fn press(w: &impl IsA<gtk::Widget>, label: &str) {
    let b = find(w.upcast_ref(), &|w| w.downcast_ref::<gtk::Button>().is_some_and(|b| b.tooltip_text().as_deref() == Some(label) || b.label().is_some_and(|l| l.replace('_', "") == label))).unwrap_or_else(|| panic!("no button {label}"));
    assert!(b.is_sensitive(), "{label} cannot be pressed");
    b.downcast::<gtk::Button>().unwrap().emit_clicked();
    spin(400);
}

fn main() {
    let part = std::env::args().nth(1).unwrap_or_default();
    let dir = std::env::temp_dir().join(format!("virtuals-gui-{}", std::process::id()));
    for (k, d) in [("XDG_DATA_HOME", "data"), ("XDG_CONFIG_HOME", "config"), ("HOME", "home")] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
        std::env::set_var(k, dir.join(d));
    }
    std::fs::create_dir_all(dir.join("home/Downloads")).unwrap();
    std::fs::write(dir.join("home/Downloads/linuxmint-22.3-cinnamon-64bit.iso"), "x").unwrap();
    let app = ui::application(APP_ID, gio::ApplicationFlags::NON_UNIQUE);
    app.connect_startup(gui::startup);
    app.register(gio::Cancellable::NONE).unwrap();
    let a = App::new(&app);
    let w = Window::new(&a);
    a.window.replace(Some(w.clone()));
    w.window.present();
    if !part.starts_with('m') {
        looks(&a, &w);
        println!("looks ok");
    }
    let qemu = host::program("qemu-system-x86_64").is_some();
    if part == "3d" && qemu {
        // needs a graphics card, so not part of the others
        let v = make(&a, "Drawn", "alpine", System::Linux);
        v.change(|m| {
            m.gl = true;
            m.memory = 512;
            m.drives[1].file = std::env::var_os("TEST_ISO").unwrap_or_default().into();
        }).unwrap();
        w.open(&v);
        let r = wait(60, { let v = v.clone(); async move { v.start().await } });
        spin(35_000);
        shot(&w.window, "e-3d");
        println!("3d: {r:?}, {:?}, {}", w.page.borrow().as_ref().unwrap().screen.size(), std::fs::read_to_string(v.dir().join("qemu.log")).unwrap_or_default());
        wait(10, { let v = v.clone(); async move { v.force_off().await } }).unwrap();
        spin(1000);
        return;
    }
    if !part.starts_with('l') && qemu {
        machine(&a, &w);
        println!("machine ok");
    }
    std::fs::remove_dir_all(dir).unwrap();
    println!("ok{}", if qemu { "" } else { " (no QEMU: only the looks)" });
}

fn make(a: &Rc<App>, name: &str, from: &str, system: System) -> Rc<Vm> {
    let mut m = Machine::suggest(name, system, 16384, 8);
    m.from = from.into();
    m.drives.push(Drive::cd(PathBuf::new()));
    if host::program("qemu-img").is_some() {
        a.store.create(&mut m, Some(40), None).unwrap();
    } else {
        a.store.save(&m).unwrap();
    }
    a.add(m)
}

fn looks(a: &Rc<App>, w: &Rc<Window>) {
    shot(&w.window, "1-empty");
    assert!(has_text(&w.window, "No Machines"));
    new::open(w, None);
    shot(&w.window, "2-new");
    row(&w.window, "Linux Mint");
    // what was found in Downloads goes straight to the last step
    let mint = find(w.window.upcast_ref(), &|w| w.downcast_ref::<adw::ActionRow>().is_some_and(|r| r.subtitle().is_some_and(|s| s.ends_with(".iso")))).unwrap();
    mint.downcast::<adw::ActionRow>().unwrap().emit_by_name::<()>("activated", &[]);
    shot(&w.window, "3-review");
    assert_eq!(row(&w.window, "Name").downcast::<adw::EntryRow>().unwrap().text(), "Linux Mint");
    w.window.visible_dialog().unwrap().force_close();
    spin(400);
    new::open(w, None);
    spin(400);
    row(&w.window, "Windows 11").emit_by_name::<()>("activated", &[]);
    shot(&w.window, "4-windows");
    w.window.visible_dialog().unwrap().force_close();
    spin(300);

    let v = make(a, "Fedora", "fedora", System::Linux);
    make(a, "Windows 11", "windows-11", System::Windows);
    make(a, "Test & try", "", System::Other);
    shot(&w.window, "5-all");
    w.open(&v);
    shot(&w.window, "6-off");
    assert!(has_text(&w.window, "Through this computer"));

    props::open(w, &v);
    spin(500);
    let d = w.window.visible_dialog().unwrap().downcast::<adw::PreferencesDialog>().unwrap();
    shot(&w.window, "7-system");
    row(&d, "Processors").downcast::<adw::SpinRow>().unwrap().set_value(6.);
    assert_eq!(v.machine.borrow().cpus, 6);
    let pages: Vec<adw::PreferencesPage> = {
        let mut p = vec![];
        fn all(w: &gtk::Widget, p: &mut Vec<adw::PreferencesPage>) {
            if let Some(x) = w.downcast_ref::<adw::PreferencesPage>() { p.push(x.clone()) }
            let mut c = w.first_child();
            while let Some(x) = c { all(&x, p); c = x.next_sibling(); }
        }
        all(d.upcast_ref(), &mut p);
        p.into_iter().filter(|p| ["System", "Storage", "Network", "Devices", "Advanced"].contains(&p.title().as_str())).collect()
    };
    assert_eq!(pages.len(), 5);
    for p in &pages[1..] {
        d.set_visible_page(p);
        spin(300);
        if p.title() == "Network" {
            press(&d, "Add a Port");
            assert_eq!(v.machine.borrow().nics[0].forwards[0].host, 2222);
            // another kind of network makes the rows anew
            row(&d, "Connected").downcast::<adw::ComboRow>().unwrap().set_selected(2);
            spin(300);
            assert_eq!((v.machine.borrow().nics[0].net, v.machine.borrow().nics[0].link.as_str()), (Net::Private, "private"));
            row(&d, "Connected").downcast::<adw::ComboRow>().unwrap().set_selected(0);
            spin(300);
        }
        if p.title() == "Storage" {
            row(&d, if host::program("qemu-img").is_some() { "disk.qcow2" } else { "Empty disc drive" }).set_property("expanded", true);
        }
        shot(&w.window, &format!("8-{}", p.title().to_lowercase()));
    }
    // everything is in the file, not only here
    assert_eq!(a.store.all().iter().find(|m| m.name == "Fedora").unwrap().cpus, 6);
    d.force_close();
    spin(400);
    w.nav.pop();
    spin(400);
    // narrow, as beside another window
    w.window.set_default_size(420, 700);
    shot(&w.window, "9-narrow");
    let all: Vec<_> = a.vms.borrow().iter().map(|v| v.id()).collect();
    all.iter().for_each(|i| a.store.delete(i).unwrap());
    a.vms.borrow_mut().clear();
    w.fill();
    w.window.set_default_size(1080, 740);
    spin(300);
}

fn machine(a: &Rc<App>, w: &Rc<Window>) {
    let v = make(a, "Live", "alpine", System::Linux);
    v.change(|m| {
        m.memory = 512;
        m.cpus = 2;
        m.tpm = host::program("swtpm").is_some();
        if let Some(iso) = std::env::var_os("TEST_ISO") {
            m.drives[1].file = iso.into();
        }
    }).unwrap();
    w.open(&v);
    spin(300);
    let r = wait(60, { let v = v.clone(); async move { v.start().await } });
    r.unwrap_or_else(|e| panic!("{e}: {}", std::fs::read_to_string(v.dir().join("qemu.log")).unwrap_or_default()));
    assert_eq!(v.state(), State::Running);
    let p = w.page.borrow().clone().unwrap();
    assert!(until(20_000, || p.screen.size().is_some()), "no picture");
    spin(8000);
    let first = p.screen.size().unwrap();
    println!("screen {first:?}, widget {}x{}", p.screen.width(), p.screen.height());
    shot(&w.window, "a-running");
    // keys and the pointer go in without an error
    p.screen.press(&[1]);
    if std::env::var_os("TEST_ISO").is_some() {
        spin(45_000);
        shot(&w.window, "b-system");
        println!("later {:?}", p.screen.size());
        // root, Enter, id, Enter
        for k in [19, 24, 24, 20, 28] {
            p.screen.press(&[k]);
        }
        spin(6000);
        for k in [23, 32, 28] {
            p.screen.press(&[k]);
        }
        spin(3000);
        shot(&w.window, "d-typed");
    }

    // a disc, while it runs
    let iso = v.dir().join("x.iso");
    std::fs::write(&iso, vec![0; 1 << 20]).unwrap();
    let was = v.machine.borrow().drives[1].file.clone();
    wait(10, { let (v, iso) = (v.clone(), iso.clone()); async move { v.disc(1, iso).await } }).unwrap();
    wait(10, { let v = v.clone(); async move { v.disc(1, PathBuf::new()).await } }).unwrap();
    wait(10, { let v = v.clone(); async move { v.disc(1, was).await } }).unwrap();
    assert!(!v.stale.get());

    // pausing, a picture, the monitor
    wait(5, { let v = v.clone(); async move { v.pause().await } }).unwrap();
    assert!(until(3000, || v.state() == State::Paused));
    wait(5, { let v = v.clone(); async move { v.pause().await } }).unwrap();
    assert!(until(3000, || v.state() == State::Running));
    let png = v.dir().join("t.png");
    wait(10, { let (v, png) = (v.clone(), png.clone()); async move { v.screenshot(&png).await } }).unwrap();
    assert!(gtk::gdk::Texture::from_filename(&png).is_ok());
    let q = v.qmp.borrow().clone().unwrap();
    assert!(wait(5, async move { q.monitor("info status").await }).unwrap().contains("running"));

    // snapshots of a running machine
    wait(60, { let v = v.clone(); async move { v.take_snapshot("while on").await } }).unwrap();
    assert_eq!(v.state(), State::Running);
    let s = v.snapshots();
    assert!(s.len() == 1 && s[0].vm_state_size > 0, "{s:?}");
    assert!(wait(5, { let v = v.clone(); async move { v.take_snapshot("while on").await } }).is_err());
    snapshots::open(w, &v);
    shot(&w.window, "c-snapshots");
    w.window.visible_dialog().unwrap().force_close();
    wait(90, { let (v, s) = (v.clone(), s[0].clone()); async move { v.restore(&s).await } }).unwrap();
    assert_eq!(v.state(), State::Running);
    assert!(until(10_000, || p.screen.size().is_some()), "no picture after going back");

    // saved to the disk, and on from there
    wait(60, { let v = v.clone(); async move { v.save().await } }).unwrap();
    assert!(until(10_000, || v.state() == State::Off));
    assert!(v.machine.borrow().saved && v.snapshots().len() == 1);
    wait(60, { let v = v.clone(); async move { v.start().await } }).unwrap();
    assert!(!v.machine.borrow().saved && until(3000, || v.state() == State::Running));

    // the app goes away, the machine stays, and the next app finds it
    let b = Vm::new(&a.store, v.machine.borrow().clone());
    v.qmp.take();
    assert!(wait(10, { let b = b.clone(); async move { b.attach().await } }));
    assert_eq!(b.state(), State::Running);
    wait(10, { let b = b.clone(); async move { b.force_off().await } }).unwrap();
    assert!(until(10_000, || b.state() == State::Off && v.state() == State::Off), "{:?} {:?}", b.state(), v.state());
    assert!(!a.store.runtime(&v.id()).exists());

    // off: a snapshot, going back, a copy
    wait(20, { let v = v.clone(); async move { v.take_snapshot("while off").await } }).unwrap();
    let s = v.snapshots().into_iter().find(|s| s.name == "while off").unwrap();
    assert_eq!(s.vm_state_size, 0);
    wait(20, { let v = v.clone(); async move { v.restore(&s).await } }).unwrap();
    assert_eq!(v.state(), State::Off);
    wait(20, { let v = v.clone(); async move { v.delete_snapshot("while on").await } }).unwrap();
    assert_eq!(v.snapshots().len(), 1);
    let c = a.store.copy(&v.machine.borrow()).unwrap();
    assert!(a.store.folder(&c.id).join("disk.qcow2").exists());

    // Secure Boot, the TPM and the devices of Windows start as well
    let x = make(a, "W", "windows-11", System::Windows);
    x.change(|m| {
        m.memory = 1024;
        m.tpm = host::program("swtpm").is_some();
        m.drives[0].bus = Bus::Nvme;
        m.nics.push(Nic { net: Net::Private, card: Card::Rtl8139, mac: mac(), link: "test".into(), ..Nic::default() });
        m.drives.push(Drive::cd(PathBuf::new()));
    }).unwrap();
    wait(60, { let x = x.clone(); async move { x.start().await } }).unwrap();
    spin(3000);
    assert_eq!(x.state(), State::Running, "{}", std::fs::read_to_string(x.dir().join("qemu.log")).unwrap());
    // a wrong option says what is wrong
    wait(10, { let x = x.clone(); async move { x.force_off().await } }).unwrap();
    assert!(until(10_000, || x.state() == State::Off));
    x.change(|m| m.extra = "-device nothing-like-this".into()).unwrap();
    let e = wait(20, { let x = x.clone(); async move { x.start().await } }).unwrap_err();
    assert!(e.contains("nothing-like-this"), "{e}");
    assert_eq!(x.state(), State::Off);
}
