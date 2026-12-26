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
    if part.is_empty() || part == "l" {
        looks(&a, &w);
        println!("looks ok");
    }
    let qemu = host::program("qemu-system-x86_64").is_some();
    if part.is_empty() && qemu || part == "else" {
        elsewhere(&w, &dir);
        println!("elsewhere ok");
    }
    if part == "spice" {
        spice(&w, &dir);
        println!("spice ok");
        return;
    }
    if part == "back" {
        back(&w, &dir);
        println!("back ok");
        return;
    }
    if part == "sound" {
        sound(&w, &dir);
        println!("sound ok");
        return;
    }
    if part == "speed" {
        speed(&a, &w);
        return;
    }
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
    if (part.is_empty() || part == "m") && qemu {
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
    row(&d, "Processors").downcast::<adw::SpinRow>().unwrap().set_value(3.);
    assert_eq!(v.machine.borrow().cpus, 3);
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
    assert_eq!(a.store.all().iter().find(|m| m.name == "Fedora").unwrap().cpus, 3);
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

/// QEMUs that somebody else started: over VNC, with and without a password,
/// and over the control socket, with a picture from VNC and from D-Bus.
fn elsewhere(w: &Rc<Window>, dir: &std::path::Path) {
    use splash_virtuals::remote::{self, Place};
    let (qmp, qmp2, vnc) = (dir.join("q1"), dir.join("q2"), dir.join("v1"));
    let q = host::program("qemu-system-x86_64").unwrap();
    let start = |name: &str, more: &[String]| std::process::Command::new(&q).args(["-name", name, "-M", "q35", "-accel", "tcg", "-m", "256", "-nodefaults", "-device", "virtio-vga", "-device", "qemu-xhci", "-device", "usb-tablet", "-device", "usb-kbd"]).args(more).spawn().unwrap();
    let mut one = start("Other", &["-display".into(), "none".into(), "-vnc".into(), "127.0.0.1:71,password=on".into(), "-qmp".into(), format!("unix:{},server=on,wait=off", qmp.display())]);
    let mut two = start("Third", &["-display".into(), "dbus,p2p=on".into(), "-qmp".into(), format!("unix:{},server=on,wait=off", qmp2.display())]);
    let mut three = start("Plain", &["-display".into(), "none".into(), "-vnc".into(), format!("unix:{}", vnc.display())]);
    assert!(until(15_000, || qmp.exists() && qmp2.exists() && vnc.exists()));
    spin(1000);
    let found = remote::running(std::path::Path::new("/nowhere"));
    for n in ["Other", "Third", "Plain"] {
        assert!(found.iter().any(|f| f.place.name == n), "{n}: {found:?}");
    }
    gui::remote::ask(w);
    shot(&w.window, "f-ask");
    w.window.visible_dialog().unwrap().force_close();
    spin(300);

    for (at, name, control) in [(&vnc, "Plain", false), (&qmp2, "Third", true)] {
        gui::remote::open(w, Place { name: name.into(), address: at.display().to_string(), ..Place::default() }, false);
        assert!(until(15_000, || w.remote.borrow().as_ref().is_some_and(|r| r.screen.size().is_some())), "{name}: no picture, {}", texts(&w.window));
        let r = w.remote.borrow().clone().unwrap();
        // the size of the window goes there and comes back
        let ok = until(8000, || r.screen.size().is_some_and(|(w, _)| w == r.screen.width() as u32 & !7));
        println!("{name}: {:?} in {}x{}, resized {ok}", r.screen.size(), r.screen.width(), r.screen.height());
        r.screen.press(&[28]);
        shot(&w.window, &format!("g-{}", name.to_lowercase()));
        assert_eq!(find(w.window.upcast_ref(), &|w| w.tooltip_text().as_deref() == Some("Menu")).is_some(), control);
        w.nav.pop();
        spin(500);
        assert!(w.remote.borrow().is_none());
    }

    // with a password, set through its own control socket
    let place = Place { address: qmp.display().to_string(), ..Place::default() };
    let run = dir.join("run");
    let c = wait(10, async move { splash_virtuals::qmp::Qmp::connect(&qmp).await }).unwrap();
    wait(5, { let c = c.clone(); async move { c.run("set_password", serde_json::json!({"protocol": "vnc", "password": "geheim12"})).await } }).unwrap();
    drop(c);
    spin(300);
    let go = |p: Option<&'static str>| wait(20, { let (l, r) = (place.clone(), run.clone()); async move { remote::connect(&l, p, &r).await } });
    use splash_virtuals::vnc::Wrong;
    assert_eq!(go(None).err(), Some(Wrong::Password));
    spin(300);
    assert_eq!(go(Some("not this")).err(), Some(Wrong::Password));
    spin(300);
    let l = go(Some("geheim12")).ok().expect("the right password");
    assert!(l.screen.is_some() && l.qmp.is_some() && l.name == "Other");
    drop(l);
    // nothing there, and something else there
    assert!(matches!(wait(20, { let r = run.clone(); async move { remote::connect(&Place { address: "localhost:59999".into(), ..Place::default() }, None, &r).await } }), Err(Wrong::Other(_))));
    // both are kept, once
    assert_eq!(remote::kept().iter().map(|p| p.name.clone()).collect::<Vec<_>>(), ["Plain", "Third"]);
    w.fill();
    shot(&w.window, "h-kept");
    for p in [&mut one, &mut two, &mut three] {
        p.kill().unwrap();
        p.wait().unwrap();
    }
    remote::keep(&[]).unwrap();
    w.fill();
}

fn texts(w: &impl IsA<gtk::Widget>) -> String {
    fn all(w: &gtk::Widget, t: &mut String) {
        if let Some(l) = w.downcast_ref::<gtk::Label>().filter(|l| l.is_mapped()) { *t += &format!("{} | ", l.text()) }
        let mut c = w.first_child();
        while let Some(x) = c { all(&x, t); c = x.next_sibling(); }
    }
    let mut t = String::new();
    all(w.upcast_ref(), &mut t);
    t
}

/// What showing costs this computer: a system that paints all the time.
/// `gui speed`, with TEST_ISO an Alpine; SPLASH_VIRTUALS_COPY=1 is the old way.
fn speed(a: &Rc<App>, w: &Rc<Window>) {
    let v = make(a, "Fast", "alpine", System::Linux);
    v.change(|m| {
        m.memory = 1024;
        m.cpus = 4;
        m.drives[1].file = std::env::var_os("TEST_ISO").expect("TEST_ISO").into();
    }).unwrap();
    w.open(&v);
    wait(60, { let v = v.clone(); async move { v.start().await } }).unwrap();
    let p = w.page.borrow().clone().unwrap();
    spin(90_000);
    // root; then: while :; do cat /dev/urandom>/dev/fb0; done
    let us = |c: char| -> (u32, bool) {
        let rows = [("1234567890-=", 2), ("qwertyuiop[]", 16), ("asdfghjkl;'`", 30), ("\\zxcvbnm,./", 43)];
        let up = [("!@#$%^&*()_+", 2), ("QWERTYUIOP{}", 16), ("ASDFGHJKL:\"~", 30), ("|ZXCVBNM<>?", 43)];
        if c == ' ' { return (57, false) }
        if c == '\n' { return (28, false) }
        for (set, shift) in [(rows, false), (up, true)] {
            for (r, n) in set { if let Some(i) = r.chars().position(|x| x == c) { return (n + i as u32, shift) } }
        }
        panic!("{c}")
    };
    let write = |t: &str| for c in t.chars() {
        let (k, shift) = us(c);
        if shift { p.screen.press(&[42, k]) } else { p.screen.press(&[k]) }
        spin(30);
    };
    write("root\n");
    spin(5000);
    write("head -c 9000000 /dev/urandom>/r; while :; do cat /r>/dev/fb0; done\n");
    spin(4000);
    let (t0, n0) = (host::usage(std::process::id()).unwrap().0, p.screen.pictures());
    spin(10_000);
    let (t1, n1) = (host::usage(std::process::id()).unwrap().0, p.screen.pictures());
    shot(&w.window, "s-speed");
    println!("{:?}: {} pictures in 10 s, {:.2} ms of processor time each", p.screen.size(), n1 - n0, (t1 - t0) as f64 * 10. / (n1 - n0).max(1) as f64);
    wait(10, { let v = v.clone(); async move { v.force_off().await } }).unwrap();
    spin(500);
}

/// Machines as Boxes and virt-manager have them: SPICE, through libvirt. Needs a
/// QEMU with SPICE, TEST_ISO, and a stand-in for libvirt.so.0 that finds the
/// control socket in FAKE_QMP.
fn spice(w: &Rc<Window>, dir: &std::path::Path) {
    use splash_virtuals::remote::{self, Place};
    let q = host::program("qemu-system-x86_64").unwrap();
    let (mon, sock) = (dir.join("mon"), dir.join("spice"));
    std::env::set_var("FAKE_QMP", &mon);
    let iso = std::env::var("TEST_ISO").unwrap();
    let start = |more: &[&str]| std::process::Command::new(&q).args(["-M", "q35", "-accel", "tcg,thread=multi", "-smp", "4", "-m", "512", "-nodefaults", "-device", "virtio-vga", "-device", "qemu-xhci", "-device", "usb-tablet", "-device", "usb-kbd", "-cdrom", &iso]).args(more).spawn().unwrap();
    let chardev = format!("socket,id=charmonitor,path={},server=on,wait=off", mon.display());
    let mut one = start(&["-name", "guest=Boxed,debug-threads=on", "-uuid", "11111111-2222-4333-8444-555555555555", "-chardev", &chardev, "-mon", "chardev=charmonitor,id=monitor,mode=control", "-spice", "port=0,disable-ticketing=on"]);
    let by = format!("unix=on,addr={},password-secret=s", sock.display());
    let mut two = start(&["-name", "Locked", "-object", "secret,id=s,data=geheim", "-spice", &by]);
    let mut three = start(&["-name", "Window", "-display", "none"]);
    // they come by themselves
    let names = || w.running.borrow().iter().map(|f| (f.place.name.clone(), f.by.clone(), !f.place.address.is_empty())).collect::<Vec<_>>();
    assert!(until(15_000, || names().len() >= 3), "{:?}", names());
    for (n, by, open) in [("Boxed", "libvirt", true), ("Locked", "QEMU", true), ("Window", "QEMU", false)] {
        assert!(names().iter().any(|f| (f.0.as_str(), f.1.as_str(), f.2) == (n, by, open)), "{n}: {:?}", names());
    }
    shot(&w.window, "i-found");
    assert!(has_text(&w.window, "Boxed"));
    let place = |n: &str| w.running.borrow().iter().find(|f| f.place.name == n).unwrap().place.clone();

    // through libvirt, clicked on the start page
    let card = find(w.window.upcast_ref(), &|x| x.widget_name().starts_with("pid-") && has_text(x, "Boxed")).unwrap();
    card.activate();
    assert!(until(20_000, || w.remote.borrow().as_ref().is_some_and(|r| r.screen.size().is_some())), "no picture: {}", texts(&w.window));
    let r = w.remote.borrow().clone().unwrap();
    spin(50_000);
    for k in [19, 24, 24, 20, 28] { r.screen.press(&[k]); spin(60); }
    spin(5000);
    for k in [23, 32, 28] { r.screen.press(&[k]); spin(60); }
    spin(3000);
    println!("SPICE: {:?}, {} pictures", r.screen.size(), r.screen.pictures());
    shot(&w.window, "j-spice");
    assert!(until(3000, || find(w.window.upcast_ref(), &|x| x.tooltip_text().as_deref() == Some("Menu")).is_some()));
    // nothing is kept: it is found again as long as it runs
    assert!(remote::kept().is_empty());
    let l = remote::Libvirt { uri: "qemu:///session".into(), uuid: "11111111-2222-4333-8444-555555555555".into() };
    wait(10, { let l = l.clone(); async move { l.act("toggle").await } }).unwrap();
    wait(10, { let l = l.clone(); async move { l.act("toggle").await } }).unwrap();
    let e = wait(10, async move { remote::Libvirt { uuid: "no".into(), ..l }.act("toggle").await }).unwrap_err();
    assert_eq!(e, "Domain not found");
    w.nav.pop();
    spin(500);

    // a password
    let (run, p) = (dir.join("run"), place("Locked"));
    let go = |pw: Option<&'static str>| wait(20, { let (p, r) = (p.clone(), run.clone()); async move { remote::connect(&p, pw, &r).await } });
    use splash_virtuals::vnc::Wrong;
    assert_eq!(go(None).err(), Some(Wrong::Password));
    assert_eq!(go(Some("wrong")).err(), Some(Wrong::Password));
    assert!(go(Some("geheim")).is_ok());
    // an address without saying that it is SPICE
    let r = wait(20, { let r = run.clone(); async move { remote::connect(&Place { address: p.address.replace("spice://", ""), ..Place::default() }, Some("geheim"), &r).await } });
    assert!(r.is_ok(), "{:?}", r.err());

    // gone from the page when they end
    for p in [&mut one, &mut two, &mut three] {
        p.kill().unwrap();
        p.wait().unwrap();
    }
    assert!(until(10_000, || !names().iter().any(|n| ["Boxed", "Locked", "Window"].contains(&n.0.as_str()))));
    let _ = std::fs::remove_file("/tmp/fake-paused");
}

/// A machine that only plays a tone of 440 Hz: does it arrive? SOUND_FILE is
/// where a stand-in for the helper writes what it would play.
fn sound(w: &Rc<Window>, dir: &std::path::Path) {
    use splash_virtuals::remote::Place;
    // the clock chip to 1193182 / 440, the speaker on, and stop
    let mut disk = vec![0xb0, 0xb6, 0xe6, 0x43, 0xb0, 0x97, 0xe6, 0x42, 0xb0, 0x0a, 0xe6, 0x42, 0xe4, 0x61, 0x0c, 0x03, 0xe6, 0x61, 0xf4, 0xeb, 0xfd];
    disk.resize(510, 0);
    disk.extend([0x55, 0xaa]);
    let (img, sock) = (dir.join("tone.img"), dir.join("s"));
    std::fs::write(&img, disk).unwrap();
    let mut q = std::process::Command::new(host::program("qemu-system-x86_64").unwrap()).args(["-M", "pc,pcspk-audiodev=a", "-accel", "tcg", "-m", "64", "-nodefaults", "-device", "VGA", "-audiodev", "spice,id=a"])
        .arg("-spice").arg(format!("unix=on,addr={},disable-ticketing=on", sock.display())).arg("-drive").arg(format!("file={},format=raw", img.display())).spawn().unwrap();
    assert!(until(10_000, || sock.exists()));
    gui::remote::open(w, Place { name: "Tone".into(), address: format!("spice://{}", sock.display()), ..Place::default() }, true);
    spin(8000);
    let file = PathBuf::from(std::env::var_os("SOUND_FILE").expect("SOUND_FILE"));
    let d = std::fs::read(&file).unwrap_or_default();
    let left: Vec<i16> = d.chunks_exact(4).map(|s| i16::from_le_bytes([s[0], s[1]])).collect();
    let from = left.iter().position(|s| s.unsigned_abs() > 1000).expect("silence");
    let tone = &left[from..];
    let seconds = tone.len() as f64 / 48000.;
    let hz = tone.windows(2).filter(|p| p[0] <= 0 && p[1] > 0).count() as f64 / seconds;
    println!("{seconds:.1} s of sound, {hz:.0} Hz");
    assert!(seconds > 3. && (430. ..450.).contains(&hz));
    // leaving ends it
    w.nav.pop();
    spin(1000);
    let n = std::fs::metadata(&file).unwrap().len();
    spin(1500);
    assert_eq!(std::fs::metadata(&file).unwrap().len(), n);
    q.kill().unwrap();
    q.wait().unwrap();
}

/// A real mouse (XTest) on the screen of a SPICE machine: the back button goes
/// to the machine and not to the start page, and nothing stays held when the
/// page is left. QEMU tells which buttons arrived.
fn back(w: &Rc<Window>, dir: &std::path::Path) {
    use splash_virtuals::remote::Place;
    type Display = *mut std::ffi::c_void;
    let (x11, xtst) = unsafe { (libloading::Library::new("libX11.so.6").unwrap(), libloading::Library::new("libXtst.so.6").unwrap()) };
    let open: libloading::Symbol<unsafe extern "C" fn(*const u8) -> Display> = unsafe { x11.get(b"XOpenDisplay").unwrap() };
    let sync: libloading::Symbol<unsafe extern "C" fn(Display, i32) -> i32> = unsafe { x11.get(b"XSync").unwrap() };
    let motion: libloading::Symbol<unsafe extern "C" fn(Display, i32, i32, i32, u64) -> i32> = unsafe { xtst.get(b"XTestFakeMotionEvent").unwrap() };
    let button: libloading::Symbol<unsafe extern "C" fn(Display, u32, i32, u64) -> i32> = unsafe { xtst.get(b"XTestFakeButtonEvent").unwrap() };
    let d = unsafe { open(std::ptr::null()) };
    let push = |b: u32, down: bool| {
        unsafe { button(d, b, down as i32, 0); sync(d, 0); }
        spin(300);
    };
    let (sock, log) = (dir.join("spice"), dir.join("trace"));
    let mut q = std::process::Command::new(host::program("qemu-system-x86_64").unwrap()).args(["-name", "Mouse", "-M", "q35", "-accel", "tcg", "-m", "256", "-nodefaults", "-device", "virtio-vga", "-device", "qemu-xhci", "-device", "usb-tablet", "-trace", "input_event_btn", "-D"]).arg(&log).args(["-spice", &format!("unix=on,addr={},disable-ticketing=on", sock.display())]).spawn().unwrap();
    assert!(until(10_000, || sock.exists()));
    let seen = || std::fs::read_to_string(&log).unwrap_or_default().lines().filter_map(|l| l.split_once("input_event_btn ").map(|l| l.1.to_string())).collect::<Vec<_>>();
    let enter = || {
        gui::remote::open(w, Place { name: "Mouse".into(), address: format!("spice://{}", sock.display()), ..Place::default() }, false);
        assert!(until(15_000, || w.remote.borrow().as_ref().is_some_and(|r| r.screen.size().is_some())), "no picture: {}", texts(&w.window));
        spin(1500);
        let s = w.remote.borrow().as_ref().unwrap().screen.clone();
        let p = s.compute_point(&w.window, &gtk::graphene::Point::new(s.width() as f32 / 2., s.height() as f32 / 2.)).unwrap();
        unsafe { motion(d, -1, p.x() as i32, p.y() as i32, 0); sync(d, 0); }
        spin(300);
    };
    enter();
    for b in [8, 9] {
        push(b, true);
        assert!(w.remote.borrow().is_some(), "button {b} left the page; in the machine: {:?}", seen());
        push(b, false);
    }
    println!("back and forward: {:?}", seen());
    assert_eq!(seen().len(), 4, "{:?}", seen());
    // the page goes away with a button held
    push(1, true);
    assert_eq!(seen().len(), 5, "{:?}", seen());
    w.nav.pop();
    let ok = until(3000, || seen().len() == 6);
    println!("left while held: {:?}", seen());
    push(1, false);
    assert!(ok, "the button stays held in the machine: {:?}", seen());
    // where there is no machine the back button still goes back
    q.kill().unwrap();
    q.wait().unwrap();
}
