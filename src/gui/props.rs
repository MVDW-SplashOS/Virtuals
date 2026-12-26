//! The properties of a machine. Every change is kept at once; a running
//! machine gets them at its next start.

use super::mainwin::Window;
use super::page::choose;
use crate::disk;
use crate::host;
use crate::model::*;
use crate::qemu;
use crate::run::{State, Vm};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

struct Props {
    w: Rc<Window>,
    v: Rc<Vm>,
    dialog: adw::PreferencesDialog,
    /// parts that are made anew when something is added or removed
    parts: RefCell<Vec<(adw::PreferencesPage, adw::PreferencesGroup)>>,
    storage: adw::PreferencesPage,
    network: adw::PreferencesPage,
    command: gtk::Label,
}

pub fn open(w: &Rc<Window>, v: &Rc<Vm>) {
    let page = |title: &str, icon: &str| adw::PreferencesPage::builder().title(title).icon_name(icon).build();
    let dialog = adw::PreferencesDialog::builder().title("Properties").content_width(700).content_height(720).search_enabled(true).build();
    let p = Rc::new(Props {
        w: w.clone(), v: v.clone(), dialog, parts: RefCell::default(), storage: page("Storage", "drive-harddisk-symbolic"), network: page("Network", "network-wired-symbolic"),
        command: gtk::Label::builder().selectable(true).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.).css_classes(["command"]).margin_top(12).margin_bottom(12).margin_start(12).margin_end(12).build(),
    });
    let general = page("System", "computer-symbolic");
    p.system(&general);
    let devices = page("Devices", "video-display-symbolic");
    p.devices(&devices);
    let more = page("Advanced", "applications-engineering-symbolic");
    p.advanced(&more);
    p.fill();
    for g in [&general, &p.storage, &p.network, &devices, &more] {
        p.dialog.add(g);
    }
    // the rows hold all of this and this holds the rows
    let keep = RefCell::new(Some((p.clone(), [general, devices, more])));
    p.dialog.connect_closed(move |d| if let Some((p, pages)) = keep.take() {
        for (page, g) in p.parts.take() {
            page.remove(&g);
        }
        pages.iter().for_each(|g| d.remove(g));
        p.w.fill();
    });
    p.dialog.present(Some(&w.window));
}

fn group(title: &str, about: &str) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::builder().title(title).build();
    if !about.is_empty() {
        g.set_description(Some(about));
    }
    g
}

fn icon(name: &str, tip: &str) -> gtk::Button {
    gtk::Button::builder().icon_name(name).tooltip_text(tip).valign(gtk::Align::Center).css_classes(["flat"]).build()
}

impl Props {
    fn change(self: &Rc<Self>, f: impl FnOnce(&mut Machine)) {
        if let Err(e) = self.v.change(f) {
            self.say(&e);
        }
        self.show_command();
        let p = self.v.machine.borrow().problems();
        if let Some(p) = p.first() {
            self.say(p);
        }
    }

    fn say(&self, text: &str) {
        self.dialog.add_toast(adw::Toast::new(&glib::markup_escape_text(text)));
    }

    fn off(&self) -> bool {
        self.v.state() == State::Off
    }

    fn switch(self: &Rc<Self>, title: &str, about: &str, on: bool, set: impl Fn(&mut Machine, bool) + 'static) -> adw::SwitchRow {
        let r = adw::SwitchRow::builder().title(title).subtitle(about).active(on).build();
        let p = self.clone();
        r.connect_active_notify(move |r| p.change(|m| set(m, r.is_active())));
        r
    }

    fn combo<T: Copy + PartialEq + 'static>(self: &Rc<Self>, title: &str, about: &str, all: &[(T, &str)], now: T, set: impl Fn(&mut Machine, T) + 'static) -> adw::ComboRow {
        let names: Vec<&str> = all.iter().map(|a| a.1).collect();
        let r = adw::ComboRow::builder().title(title).subtitle(about).model(&gtk::StringList::new(&names)).selected(all.iter().position(|a| a.0 == now).unwrap_or(0) as u32).build();
        let (p, values) = (self.clone(), all.iter().map(|a| a.0).collect::<Vec<T>>());
        r.connect_selected_notify(move |r| if let Some(v) = values.get(r.selected() as usize) { p.change(|m| set(m, *v)) });
        r
    }

    #[allow(clippy::too_many_arguments)]
    fn spin(self: &Rc<Self>, title: &str, about: &str, now: f64, min: f64, max: f64, step: f64, digits: u32, set: impl Fn(&mut Machine, f64) + 'static) -> adw::SpinRow {
        let r = adw::SpinRow::new(Some(&gtk::Adjustment::new(now, min, max.max(min), step, step * 4., 0.)), 1., digits);
        r.set_title(title);
        r.set_subtitle(about);
        let p = self.clone();
        r.connect_value_notify(move |r| p.change(|m| set(m, r.value())));
        r
    }

    fn entry(self: &Rc<Self>, title: &str, now: &str, set: impl Fn(&mut Machine, String) + 'static) -> adw::EntryRow {
        let r = adw::EntryRow::builder().title(title).text(now).show_apply_button(true).build();
        let p = self.clone();
        r.connect_apply(move |r| p.change(|m| set(m, r.text().trim().to_string())));
        r
    }

    // ---- system

    fn system(self: &Rc<Self>, page: &adw::PreferencesPage) {
        let m = self.v.machine.borrow().clone();
        let g = group("", "");
        let name = self.entry("Name", &m.name, |m, t| if !t.is_empty() { m.name = t });
        g.add(&name);
        g.add(&self.entry("Notes", &m.notes, |m, t| m.notes = t));
        g.add(&self.combo("System", "Windows gets the Hyper-V features it is fast with", &[(System::Linux, "Linux"), (System::Windows, "Windows"), (System::Other, "Other")], m.system, |m, s| m.system = s));
        let a = self.switch("Start at Login", "Without a window", m.autostart, |m, on| m.autostart = on);
        let app = self.w.app.clone();
        a.connect_active_notify(move |_| app.keep_autostart());
        g.add(&a);
        page.add(&g);

        let (memory, cpus) = (host::memory(), host::cpus());
        let g = group("Processors and Memory", "");
        g.add(&self.spin("Memory", &format!("GB, of {}", size_mb(memory / 1024 * 1024)), m.memory as f64 / 1024., 0.125, (memory / 1024) as f64, 0.5, 2, |m, v| m.memory = (v * 1024.) as u32));
        g.add(&self.spin("Processors", &format!("Of {cpus}"), m.cpus as f64, 1., cpus as f64, 1., 0, |m, v| m.cpus = v as u32));
        let x = adw::ExpanderRow::builder().title("Topology").subtitle("How the processors are divided; some licenses count sockets").build();
        x.add_row(&self.spin("Sockets", "", m.sockets as f64, 1., 8., 1., 0, |m, v| m.sockets = v as u32));
        x.add_row(&self.spin("Threads of a Core", "", m.threads as f64, 1., 2., 1., 0, |m, v| m.threads = v as u32));
        g.add(&x);
        let models = ["", "x86-64-v2", "x86-64-v3", "x86-64-v4", "qemu64", "Skylake-Client", "Cooperlake", "EPYC", "EPYC-Milan", "Opteron_G5", "Nehalem", "core2duo", "pentium3"];
        // the names of newer QEMUs: x86-64-v2 is Nehalem without vendor
        let names: Vec<(usize, &str)> = models.iter().enumerate().filter(|(_, n)| !n.starts_with("x86-64")).map(|(i, n)| (i, if n.is_empty() { "The one of this computer" } else { n })).collect();
        let now = models.iter().position(|n| *n == m.cpu).unwrap_or(0);
        g.add(&self.combo("Processor Model", "An old system may not know a new processor", &names, now, move |m, i| m.cpu = models[i].into()));
        g.add(&self.switch("Machines in This Machine", "Hands hardware virtualization on (WSL, Hyper-V, Docker)", m.nested, |m, on| m.nested = on));
        page.add(&g);

        // the firmware file is made for one of these
        let frozen = !self.off() || !self.v.snapshots().is_empty() || m.saved;
        let g = group("Start", if frozen { "Firmware and chipset can be changed while the machine is off and has no snapshots" } else { "" });
        let uefi = self.combo("Firmware", "", &[(Firmware::Uefi, "UEFI"), (Firmware::Bios, "BIOS")], m.firmware, |m, f| m.firmware = f);
        let p = self.clone();
        let secure = self.switch("Secure Boot", "Only starts systems with a known signature. Changing it forgets the start entries of UEFI", m.secure_boot, move |m, on| {
            m.secure_boot = on;
            if let Err(e) = disk::firmware(&p.v.dir().join("firmware.qcow2"), on) {
                p.say(&e);
            }
        });
        let chip = self.combo("Chipset", "", &[(Chipset::Q35, "Modern (Q35)"), (Chipset::I440fx, "Old (i440FX)")], m.chipset, |m, c| m.chipset = c);
        for r in [uefi.upcast_ref::<gtk::Widget>(), secure.upcast_ref(), chip.upcast_ref()] {
            r.set_sensitive(!frozen);
        }
        g.add(&uefi);
        g.add(&secure);
        g.add(&chip);
        g.add(&self.switch("Security Chip (TPM)", "Windows 11 asks for it", m.tpm, |m, on| m.tpm = on));
        g.add(&self.switch("Start with the Disc", "Before the disks. Goes off by itself once something is installed", m.boot_disc, |m, on| m.boot_disc = on));
        g.add(&self.switch("Clock in Local Time", "As Windows wants it", m.local_time, |m, on| m.local_time = on));
        page.add(&g);
    }

    // ---- storage and network: lists that change

    fn fill(self: &Rc<Self>) {
        for (page, g) in self.parts.take() {
            page.remove(&g);
        }
        let m = self.v.machine.borrow().clone();
        let mut parts = vec![(self.storage.clone(), self.drives(&m))];
        for (i, n) in m.nics.iter().enumerate() {
            parts.push((self.network.clone(), self.nic(i, n)));
        }
        let g = group("", "");
        let add = adw::ActionRow::builder().title("Add a Network Card").activatable(true).build();
        add.add_prefix(&gtk::Image::from_icon_name("list-add-symbolic"));
        let p = self.clone();
        add.connect_activated(move |_| {
            p.change(|m| {
                let card = m.nics.first().map(|n| n.card).unwrap_or(if m.system == System::Linux { Card::Virtio } else { Card::E1000e });
                m.nics.push(Nic { card, mac: mac(), ..Nic::default() })
            });
            p.fill();
        });
        g.add(&add);
        parts.push((self.network.clone(), g));
        for (page, g) in &parts {
            page.add(g);
        }
        self.parts.replace(parts);
        self.show_command();
    }

    fn drives(self: &Rc<Self>, m: &Machine) -> adw::PreferencesGroup {
        let g = group("Disks and Discs", "The first one with a system on it is started");
        let menu = gio::Menu::new();
        for (l, a) in [("New _Disk…", "drive.new"), ("_Existing Disk…", "drive.old"), ("Disc D_rive", "drive.disc")] {
            menu.append(Some(l), Some(a));
        }
        let add = gtk::MenuButton::builder().icon_name("list-add-symbolic").tooltip_text("Add").menu_model(&menu).valign(gtk::Align::Center).css_classes(["flat"]).build();
        let acts = gio::SimpleActionGroup::new();
        for (name, what) in [("new", 0), ("old", 1), ("disc", 2)] {
            let a = gio::SimpleAction::new(name, None);
            let p = self.clone();
            a.connect_activate(move |_, _| p.add_drive(what));
            acts.add_action(&a);
        }
        g.insert_action_group("drive", Some(&acts));
        g.set_header_suffix(Some(&add));
        let last = m.drives.len().saturating_sub(1);
        for (i, d) in m.drives.iter().enumerate() {
            let path = qemu::drive_path(&self.v.dir(), d);
            let info = (!d.cdrom).then(|| disk::info(&path).ok()).flatten();
            let name = if d.file.as_os_str().is_empty() { "Empty disc drive".into() } else { path.file_name().unwrap_or_default().to_string_lossy().into_owned() };
            let about = match (&info, d.cdrom) {
                (Some(i), _) => format!("{}, {} used, {}", disk::room(i.size), disk::size(i.used), i.format),
                (None, true) => "Disc".into(),
                (None, false) => "This file is not there".into(),
            };
            let x = adw::ExpanderRow::builder().title(glib::markup_escape_text(&name)).subtitle(about).build();
            x.add_prefix(&gtk::Image::from_icon_name(if d.cdrom { "media-optical-symbolic" } else { "drive-harddisk-symbolic" }));
            if i > 0 {
                let up = icon("go-up-symbolic", "Earlier");
                let p = self.clone();
                up.connect_clicked(move |_| {
                    p.change(|m| m.drives.swap(i, i - 1));
                    p.fill();
                });
                x.add_suffix(&up);
            }
            if i < last {
                let down = icon("go-down-symbolic", "Later");
                let p = self.clone();
                down.connect_clicked(move |_| {
                    p.change(|m| m.drives.swap(i, i + 1));
                    p.fill();
                });
                x.add_suffix(&down);
            }
            let bin = icon("user-trash-symbolic", "Remove");
            let p = self.clone();
            bin.connect_clicked(move |_| {
                let p = p.clone();
                glib::spawn_future_local(async move { p.remove_drive(i).await });
            });
            x.add_suffix(&bin);
            if d.cdrom {
                let r = adw::ActionRow::builder().title("Disc").subtitle(glib::markup_escape_text(&d.file.to_string_lossy())).build();
                let pick = icon("document-open-symbolic", "Choose");
                let p = self.clone();
                pick.connect_clicked(move |_| {
                    let p = p.clone();
                    glib::spawn_future_local(async move {
                        if let Some(f) = choose(&p.w.window, "Images", &["iso", "img"]).await {
                            if let Err(e) = p.v.disc(i, f).await {
                                p.say(&e);
                            }
                            p.fill();
                        }
                    });
                });
                r.add_suffix(&pick);
                x.add_row(&r);
                g.add(&x);
                continue;
            }
            x.add_row(&self.combo("Connection", "VirtIO is the fastest; Windows needs a driver for it", &[(Bus::Virtio, "VirtIO"), (Bus::Sata, "SATA"), (Bus::Nvme, "NVMe"), (Bus::Scsi, "SCSI (VirtIO)"), (Bus::Usb, "USB")], d.bus, move |m, b| m.drives[i].bus = b));
            x.add_row(&self.combo("Cache", "Unsafe is fast, and loses data when the power goes", &[(Cache::Writeback, "Write back"), (Cache::None, "None"), (Cache::Writethrough, "Write through"), (Cache::Unsafe, "Unsafe")], d.cache, move |m, c| m.drives[i].cache = c));
            x.add_row(&self.switch("Read Only", "", d.read_only, move |m, on| m.drives[i].read_only = on));
            if let Some(info) = info {
                let r = adw::ActionRow::builder().title("Size").subtitle("Make the partition larger in the system afterwards").build();
                let now = info.size.div_ceil(disk::GB) as f64;
                let s = gtk::SpinButton::with_range(now, 8192., 5.);
                s.set_valign(gtk::Align::Center);
                let b = gtk::Button::builder().label("Enlarge").valign(gtk::Align::Center).sensitive(false).build();
                let b2 = b.clone();
                s.connect_value_changed(move |s| b2.set_sensitive(s.value() > now));
                let (p, path2, s2) = (self.clone(), path.clone(), s.clone());
                b.connect_clicked(move |_| {
                    match disk::grow(&path2, s2.value() as u32) {
                        Ok(()) => p.say("The disk is larger now"),
                        Err(e) => p.say(&e),
                    }
                    p.fill();
                });
                r.add_suffix(&s);
                r.add_suffix(&gtk::Label::new(Some("GB")));
                r.add_suffix(&b);
                r.set_sensitive(self.off());
                x.add_row(&r);
                let e = adw::ActionRow::builder().title("Export…").subtitle("As a disk for another program").activatable(true).sensitive(self.off()).build();
                e.add_suffix(&gtk::Image::from_icon_name("document-save-as-symbolic"));
                let p = self.clone();
                e.connect_activated(move |_| {
                    let (p, path) = (p.clone(), path.clone());
                    glib::spawn_future_local(async move { p.export(path).await });
                });
                x.add_row(&e);
            }
            g.add(&x);
        }
        g
    }

    /// The end of the name says the format.
    async fn export(self: &Rc<Self>, from: PathBuf) {
        let d = gtk::FileDialog::builder().title("Export").modal(true).initial_name(format!("{}.vmdk", self.v.name().replace('/', "-"))).build();
        let Some(to) = d.save_future(Some(&self.w.window)).await.ok().and_then(|f| f.path()) else { return };
        let format = match to.extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref() {
            Some("vmdk") => "vmdk",
            Some("vdi") => "vdi",
            Some("vhdx") => "vhdx",
            Some("qcow2") => "qcow2",
            Some("img" | "raw") => "raw",
            _ => return self.say("End the name with .vmdk, .vdi, .vhdx, .qcow2 or .img"),
        };
        self.say("Exporting…");
        self.v.set(State::Busy("Exporting…"));
        let r = gio::spawn_blocking(move || disk::export(&from, &to, format)).await.unwrap_or(Err("It went wrong".into()));
        self.v.set(State::Off);
        self.say(&r.map_or_else(|e| e, |_| "The disk is exported".into()));
    }

    fn add_drive(self: &Rc<Self>, what: i32) {
        let p = self.clone();
        glib::spawn_future_local(async move {
            match what {
                0 => {
                    let s = gtk::SpinButton::with_range(1., 8192., 5.);
                    s.set_value(40.);
                    s.set_activates_default(true);
                    let d = adw::AlertDialog::new(Some("New Disk"), Some("GB at most. It grows with what is on it"));
                    d.set_extra_child(Some(&s));
                    d.add_responses(&[("no", "_Cancel"), ("yes", "_Add")]);
                    d.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
                    d.set_default_response(Some("yes"));
                    d.set_close_response("no");
                    if d.choose_future(&p.dialog).await != "yes" {
                        return;
                    }
                    let dir = p.v.dir();
                    let name = (1..).map(|i| if i == 1 { "disk.qcow2".into() } else { format!("disk{i}.qcow2") }).find(|n| !dir.join(n).exists()).unwrap();
                    match disk::create(&dir.join(&name), s.value() as u32) {
                        Ok(()) => p.change(|m| m.drives.push(Drive::disk(&name, m.disk_bus()))),
                        Err(e) => p.say(&e),
                    }
                }
                1 => {
                    let Some(f) = choose(&p.w.window, "Disks", &["qcow2", "img", "raw", "vmdk", "vdi", "vhd", "vhdx"]).await else { return };
                    // two machines writing to one disk destroy it
                    let used = p.w.app.vms.borrow().iter().any(|v| v.machine.borrow().drives.iter().any(|d| !d.cdrom && qemu::drive_path(&v.dir(), d) == f));
                    if used {
                        return p.say("Another machine has this disk");
                    }
                    p.change(|m| m.drives.push(Drive { file: f, bus: m.disk_bus(), ..Drive::default() }));
                }
                _ => p.change(|m| m.drives.push(Drive::cd(PathBuf::new()))),
            }
            p.fill();
        });
    }

    async fn remove_drive(self: &Rc<Self>, i: usize) {
        let Some(d) = self.v.machine.borrow().drives.get(i).cloned() else { return };
        let own = !d.cdrom && d.file.is_relative();
        if own {
            if !self.off() {
                return self.say("Shut the machine down first");
            }
            if !self.w.ask("Delete This Disk?", "Everything on it is gone, also in the snapshots.", "Delete", true).await {
                return;
            }
            let _ = std::fs::remove_file(qemu::drive_path(&self.v.dir(), &d));
        }
        self.change(|m| {
            m.drives.remove(i);
            // (the saved state is of a machine that had it)
            m.saved = false;
        });
        self.fill();
    }

    fn nic(self: &Rc<Self>, i: usize, n: &Nic) -> adw::PreferencesGroup {
        let g = group(&if i == 0 { "Network Card".to_string() } else { format!("Network Card {}", i + 1) }, "");
        let bin = icon("user-trash-symbolic", "Remove");
        let p = self.clone();
        bin.connect_clicked(move |_| {
            p.change(|m| drop(m.nics.remove(i)));
            p.fill();
        });
        g.set_header_suffix(Some(&bin));
        let kinds = [(Net::Nat, "NAT"), (Net::Bridged, "Bridged"), (Net::Private, "Private"), (Net::Host, "Host only")];
        let about = match n.net {
            Net::Nat => "The machine reaches the internet. Others reach it through forwarded ports",
            Net::Bridged => "The router sees the machine as a computer of its own. This computer and the machine do not see each other",
            Net::Private => "Machines with the same network name see each other, nothing else. They need fixed addresses, or one of them hands them out",
            Net::Host => "No internet. This computer reaches the machine through forwarded ports",
        };
        let k = self.combo("Connected", about, &kinds, n.net, move |m, k| {
            m.nics[i].net = k;
            m.nics[i].link = match k {
                Net::Bridged => host::cards().first().map(|c| c.0.clone()).unwrap_or_default(),
                Net::Private => "private".into(),
                _ => String::new(),
            };
        });
        k.set_subtitle_lines(0);
        let p = self.clone();
        // (not inside the signal: the row itself goes away)
        k.connect_selected_notify(move |_| {
            let p = p.clone();
            glib::idle_add_local_once(move || p.fill());
        });
        g.add(&k);
        match n.net {
            Net::Bridged => {
                let cards = host::cards();
                if cards.is_empty() {
                    g.add(&adw::ActionRow::builder().title("No network card").subtitle("This computer has none to share").build());
                } else {
                    let names: Vec<(usize, String)> = cards.iter().enumerate().map(|(i, c)| (i, if c.1 { format!("{} (Wi-Fi: most networks refuse this)", c.0) } else { c.0.clone() })).collect();
                    let names: Vec<(usize, &str)> = names.iter().map(|n| (n.0, n.1.as_str())).collect();
                    let now = cards.iter().position(|c| c.0 == n.link).unwrap_or(0);
                    let links: Vec<String> = cards.iter().map(|c| c.0.clone()).collect();
                    g.add(&self.combo("Card of This Computer", "", &names, now, move |m, c| m.nics[i].link = links[c].clone()));
                }
            }
            Net::Private => g.add(&self.entry("Network Name", &n.link, move |m, t| m.nics[i].link = t)),
            Net::Nat | Net::Host => {
                let x = adw::ExpanderRow::builder().title("Forwarded Ports").subtitle(match n.forwards.len() { 0 => "None".into(), 1 => "1 port".into(), n => format!("{n} ports") }).expanded(!n.forwards.is_empty()).build();
                let add = icon("list-add-symbolic", "Add a Port");
                let p = self.clone();
                add.connect_clicked(move |_| {
                    // the next free one after 2222, for SSH
                    p.change(|m| {
                        let used: Vec<u16> = m.nics.iter().flat_map(|n| n.forwards.iter().map(|f| f.host)).collect();
                        let host = (2222..).find(|p| !used.contains(p)).unwrap();
                        m.nics[i].forwards.push(Forward { udp: false, host, guest: 22, open: false });
                    });
                    p.fill();
                });
                x.add_suffix(&add);
                for (j, f) in n.forwards.iter().enumerate() {
                    x.add_row(&self.forward(i, j, f));
                }
                g.add(&x);
            }
        }
        g.add(&self.combo("Model", "VirtIO is the fastest; Windows needs a driver for it", &[(Card::Virtio, "VirtIO"), (Card::E1000e, "Intel (e1000e)"), (Card::E1000, "Intel, old (e1000)"), (Card::Rtl8139, "Realtek, very old (RTL8139)")], n.card, move |m, c| m.nics[i].card = c));
        let a = self.entry("Hardware Address", &n.mac, move |m, t| m.nics[i].mac = t.to_lowercase());
        let new = icon("view-refresh-symbolic", "New Address");
        let (p, a2) = (self.clone(), a.clone());
        new.connect_clicked(move |_| {
            let n = mac();
            a2.set_show_apply_button(false);
            a2.set_text(&n);
            a2.set_show_apply_button(true);
            p.change(|m| m.nics[i].mac = n);
        });
        a.add_suffix(&new);
        g.add(&a);
        g
    }

    fn forward(self: &Rc<Self>, i: usize, j: usize, f: &Forward) -> adw::ActionRow {
        let r = adw::ActionRow::builder().title("Port").subtitle("Here → in the machine").build();
        let port = |now: u16, tip: &str, set: fn(&mut Forward, u16)| {
            let s = gtk::SpinButton::with_range(1., 65535., 1.);
            s.set_value(now as f64);
            s.set_valign(gtk::Align::Center);
            s.set_tooltip_text(Some(tip));
            let p = self.clone();
            s.connect_value_changed(move |s| p.change(|m| if let Some(f) = m.nics.get_mut(i).and_then(|n| n.forwards.get_mut(j)) { set(f, s.value() as u16) }));
            s
        };
        r.add_suffix(&port(f.host, "Port of this computer", |f, v| f.host = v));
        r.add_suffix(&port(f.guest, "Port of the machine", |f, v| f.guest = v));
        let kind = |icon: Option<&str>, label: &str, on: bool, tip: &str, set: fn(&mut Forward, bool)| {
            let b = gtk::ToggleButton::builder().active(on).tooltip_text(tip).valign(gtk::Align::Center).css_classes(["flat"]).build();
            match icon {
                Some(i) => b.set_icon_name(i),
                None => b.set_label(label),
            }
            let p = self.clone();
            b.connect_toggled(move |b| p.change(|m| if let Some(f) = m.nics.get_mut(i).and_then(|n| n.forwards.get_mut(j)) { set(f, b.is_active()) }));
            b
        };
        r.add_suffix(&kind(None, "UDP", f.udp, "UDP instead of TCP", |f, on| f.udp = on));
        r.add_suffix(&kind(Some("network-workgroup-symbolic"), "", f.open, "Also for Other Computers", |f, on| f.open = on));
        let bin = icon("user-trash-symbolic", "Remove");
        let p = self.clone();
        bin.connect_clicked(move |_| {
            p.change(|m| drop(m.nics[i].forwards.remove(j)));
            p.fill();
        });
        r.add_suffix(&bin);
        r
    }

    // ---- devices

    fn devices(self: &Rc<Self>, page: &adw::PreferencesPage) {
        let m = self.v.machine.borrow().clone();
        let g = group("Screen", "");
        g.add(&self.combo("Video Card", "", &[(Video::Virtio, "VirtIO"), (Video::Vga, "Standard VGA"), (Video::Vmware, "VMware"), (Video::None, "None")], m.video, |m, v| m.video = v));
        let gl = self.switch("3D Acceleration", "OpenGL and Vulkan on the graphics card of this computer, for Linux with VirtIO video. Such a machine cannot be saved while it runs", m.gl, |m, on| m.gl = on);
        let native = self.switch("Native Graphics Driver", "Experimental and the fastest, for AMD and Intel. Linux in the machine uses the driver of the real card, when its Mesa has that", m.native, |m, on| m.native = on);
        gl.set_subtitle_lines(0);
        native.set_subtitle_lines(0);
        native.set_visible(host::native_gpu());
        gl.bind_property("active", &native, "sensitive").sync_create().build();
        g.add(&gl);
        g.add(&native);
        g.add(&self.switch("Follow the Window", "The screen of the system gets the size of the window", m.fit, |m, on| m.fit = on));
        page.add(&g);
        let g = group("Sound", "");
        g.add(&self.switch("Speakers", "", m.sound, |m, on| m.sound = on));
        g.add(&self.switch("Microphone", "The system in the machine can listen", m.microphone, |m, on| m.microphone = on));
        page.add(&g);

        let g = group("Sharing", "");
        g.add(&self.switch("Copy and Paste", "Text, both ways. Needs spice-vdagent in the system", m.clipboard, |m, on| m.clipboard = on));
        let words = |m: &Machine| match (&m.share, m.system) {
            (None, _) => "None".to_string(),
            (Some(s), System::Windows) => format!("{} · in Windows: \\\\10.0.2.4\\qemu", s.display()),
            (Some(s), _) => format!("{} · in the machine: mount -t 9p shared /mnt", s.display()),
        };
        let r = adw::ActionRow::builder().title("Shared Folder").subtitle(glib::markup_escape_text(&words(&m))).subtitle_selectable(true).build();
        let (pick, none) = (icon("folder-open-symbolic", "Choose"), icon("edit-clear-symbolic", "Stop Sharing"));
        none.set_visible(m.share.is_some());
        let (p, r2, none2) = (self.clone(), r.clone(), none.clone());
        pick.connect_clicked(move |_| {
            let (p, r, none) = (p.clone(), r2.clone(), none2.clone());
            glib::spawn_future_local(async move {
                let f = gtk::FileDialog::builder().title("Shared Folder").modal(true).build().select_folder_future(Some(&p.w.window)).await;
                if let Some(f) = f.ok().and_then(|f| f.path()) {
                    p.change(|m| m.share = Some(f));
                    r.set_subtitle(&glib::markup_escape_text(&words(&p.v.machine.borrow())));
                    none.set_visible(true);
                }
            });
        });
        let (p, r2) = (self.clone(), r.clone());
        none.connect_clicked(move |b| {
            p.change(|m| m.share = None);
            r2.set_subtitle("None");
            b.set_visible(false);
        });
        r.add_suffix(&none);
        r.add_suffix(&pick);
        g.add(&r);
        g.add(&self.switch("Only Reading", "The machine cannot change the shared folder (not for Windows)", m.share_read_only, |m, on| m.share_read_only = on));
        page.add(&g);

        let g = group("USB Devices", "Lent to the machine at every start. While it runs, the button in its header lends others");
        let there: Vec<Usb> = host::usb_devices().into_iter().map(|d| d.id).collect();
        let mut all = m.usb.clone();
        all.extend(there.iter().filter(|t| !m.usb.iter().any(|u| (u.vendor, u.product) == (t.vendor, t.product))).cloned());
        for u in &all {
            let here = there.iter().any(|t| (t.vendor, t.product) == (u.vendor, u.product));
            let u2 = u.clone();
            let r = self.switch("", if here { "" } else { "Not plugged in now" }, m.usb.contains(u), move |m, on| {
                m.usb.retain(|o| (o.vendor, o.product) != (u2.vendor, u2.product));
                if on {
                    m.usb.push(u2.clone());
                }
            });
            r.set_title(&glib::markup_escape_text(&u.name));
            g.add(&r);
        }
        if all.is_empty() {
            g.add(&adw::ActionRow::builder().title("Nothing is plugged in").css_classes(["dim-label"]).build());
        }
        page.add(&g);
    }

    // ---- advanced

    fn advanced(self: &Rc<Self>, page: &adw::PreferencesPage) {
        let g = group("Own Options", "Added to the command as they are. A wrong one keeps the machine from starting");
        let e = adw::EntryRow::builder().title("Options of QEMU").text(&self.v.machine.borrow().extra).show_apply_button(true).css_classes(["command"]).build();
        let p = self.clone();
        e.connect_apply(move |e| {
            let t = e.text().to_string();
            if qemu::words(&t).is_none() {
                return p.say("A quote is not closed");
            }
            p.change(|m| m.extra = t);
        });
        g.add(&e);
        page.add(&g);
        let g = group("Reach It from Elsewhere", "");
        let used: Vec<u16> = self.w.app.vms.borrow().iter().filter(|v| !Rc::ptr_eq(v, &self.v)).filter_map(|v| v.machine.borrow().vnc).collect();
        let now = self.v.machine.borrow().vnc;
        let port = now.or_else(|| (5901..5999).find(|p| !used.contains(p))).unwrap_or(5901);
        let me = glib::user_name().to_string_lossy().into_owned();
        let r = self.switch("Screen for Another Computer", &format!("In Virtuals there: New Machine, Connect to a Running Machine, address localhost:{port}, through SSH as {me}@{}. Not with 3D acceleration", glib::host_name()), now.is_some(), move |m, on| m.vnc = on.then_some(port));
        r.set_subtitle_lines(0);
        r.set_subtitle_selectable(true);
        g.add(&r);
        page.add(&g);
        let g = group("Command", "What starts this machine");
        let copy = icon("edit-copy-symbolic", "Copy");
        let p = self.clone();
        copy.connect_clicked(move |b| {
            b.clipboard().set_text(&p.command.label());
            p.say("Copied");
        });
        g.set_header_suffix(Some(&copy));
        let r = adw::PreferencesRow::builder().child(&self.command).activatable(false).title("Command").build();
        g.add(&r);
        page.add(&g);
        let g = group("Files", "");
        for (title, file) in [("What QEMU Said", "qemu.log"), ("Serial Port", "serial.log")] {
            let r = adw::ActionRow::builder().title(title).subtitle(file).activatable(true).sensitive(self.v.dir().join(file).exists()).build();
            r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            let p = self.clone();
            r.connect_activated(move |_| gtk::FileLauncher::new(Some(&gio::File::for_path(p.v.dir().join(file)))).launch(Some(&p.w.window), gio::Cancellable::NONE, |_| ()));
            g.add(&r);
        }
        page.add(&g);
    }

    fn show_command(&self) {
        let m = self.v.machine.borrow();
        let place = qemu::Place {
            dir: self.v.dir(), run: self.v.store.runtime(&m.id), firmware: host::firmware_dir().unwrap_or_else(|| "/usr/share/qemu".into()), kvm: host::kvm() == host::Kvm::Ready,
            smbd: std::path::Path::new("/usr/sbin/smbd").exists(), taps: vec![], usb: vec![], hold: false, native: host::native_gpu(),
        };
        self.command.set_label(&qemu::shown(&host::program("qemu-system-x86_64").unwrap_or_else(|| "qemu-system-x86_64".into()), &qemu::command(&m, &place)));
    }
}
