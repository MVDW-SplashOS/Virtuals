//! Making a machine: choose a system, look over what it gets, done.

use super::mainwin::Window;
use super::page::choose;
use super::widgets::{row, tile};
use crate::catalog::{self, Entry, Medium};
use crate::disk;
use crate::download;
use crate::host;
use crate::model::*;
use adw::prelude::*;
use gtk::{gio, glib};
use std::path::PathBuf;
use std::rc::Rc;

/// What the machine is made from.
#[derive(Clone)]
enum Source {
    /// an image to install or to start from
    Disc(PathBuf),
    /// a disk with a system on it
    Disk(PathBuf),
    Fetch(Medium),
    Nothing,
}

struct New {
    w: Rc<Window>,
    dialog: adw::Dialog,
    nav: adw::NavigationView,
    toasts: adw::ToastOverlay,
}

const DISKS: [&str; 8] = ["qcow2", "img", "raw", "vmdk", "vdi", "vhd", "vhdx", "ova"];

pub fn open(w: &Rc<Window>, file: Option<PathBuf>) {
    let nav = adw::NavigationView::new();
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&nav));
    let dialog = adw::Dialog::builder().title("New Machine").content_width(560).content_height(660).child(&toasts).build();
    let n = Rc::new(New { w: w.clone(), dialog, nav, toasts });
    // the rows only know it weakly: it is there as long as the dialog
    let keep = std::cell::RefCell::new(Some(n.clone()));
    n.dialog.connect_closed(move |_| drop(keep.take()));
    n.nav.add(&n.first());
    n.dialog.present(Some(&w.window));
    if let Some(f) = file {
        n.file(f);
    }
}

fn page(title: &str, content: &impl IsA<gtk::Widget>, end: Option<&gtk::Button>) -> adw::NavigationPage {
    let v = adw::ToolbarView::builder().content(content).build();
    let h = adw::HeaderBar::new();
    if let Some(b) = end {
        h.pack_end(b);
    }
    v.add_top_bar(&h);
    adw::NavigationPage::builder().title(title).child(&v).build()
}

impl New {
    fn first(self: &Rc<Self>) -> adw::NavigationPage {
        let p = adw::PreferencesPage::new();
        let own = adw::PreferencesGroup::new();
        let me = Rc::downgrade(self);
        own.add(&row("Choose a File…", "An image (.iso), or the disk of another machine", Some("document-open-symbolic"), move || if let Some(n) = me.upgrade() {
            glib::spawn_future_local(async move {
                let mut ends = vec!["iso"];
                ends.extend(DISKS);
                if let Some(f) = choose(&n.w.window, "Images and Disks", &ends).await {
                    n.file(f);
                }
            });
        }));
        let me = Rc::downgrade(self);
        own.add(&row("Empty Machine", "To set everything up yourself", Some("computer-symbolic"), move || if let Some(n) = me.upgrade() { n.review(None, Source::Nothing) }));
        let me = Rc::downgrade(self);
        own.add(&row("Connect to a Running Machine", "Another QEMU, on this or another computer", Some("network-server-symbolic"), move || if let Some(n) = me.upgrade() {
            n.dialog.force_close();
            super::remote::ask(&n.w);
        }));
        p.add(&own);

        let here = download::images(&self.w.app.store.images());
        if !here.is_empty() {
            let g = adw::PreferencesGroup::builder().title("On This Computer").build();
            for f in here {
                let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let e = catalog::guess(&name);
                let me = Rc::downgrade(self);
                let (f2, title) = (f.clone(), e.as_ref().map_or(name.clone(), |e| e.name.clone()));
                let r = row(&title, if e.is_some() { &name } else { "" }, None, move || if let Some(n) = me.upgrade() { n.file(f2.clone()) });
                r.add_prefix(&match &e {
                    Some(e) => tile(&e.name, &e.color, 36),
                    None => gtk::Image::from_icon_name("media-optical-symbolic").upcast(),
                });
                g.add(&r);
            }
            p.add(&g);
        }

        let search = gtk::SearchEntry::builder().placeholder_text("Search systems").build();
        let g = adw::PreferencesGroup::builder().title("Download a System").build();
        g.add(&search);
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).margin_top(12).build();
        for e in catalog::all() {
            let me = Rc::downgrade(self);
            let e2 = e.clone();
            let r = row(&e.name, &e.about, None, move || if let Some(n) = me.upgrade() { n.system(&e2) });
            r.add_prefix(&tile(&e.name, &e.color, 36));
            list.append(&r);
        }
        let s = search.clone();
        list.set_filter_func(move |r| {
            let want = s.text().to_lowercase();
            r.downcast_ref::<adw::ActionRow>().is_none_or(|r| r.title().to_lowercase().contains(&want) || r.subtitle().is_some_and(|s| s.to_lowercase().contains(&want)))
        });
        list.set_placeholder(Some(&gtk::Label::builder().label("No system with this name. Any image (.iso) works: choose its file").wrap(true).margin_top(18).margin_bottom(18).css_classes(["dim-label"]).build()));
        let l = list.clone();
        search.connect_search_changed(move |_| l.invalidate_filter());
        g.add(&list);
        p.add(&g);
        page("New Machine", &p, None)
    }

    fn file(self: &Rc<Self>, f: PathBuf) {
        if !f.is_file() {
            self.toasts.add_toast(adw::Toast::new("That is not a file"));
            return;
        }
        let name = f.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        let iso = name.ends_with(".iso") || !DISKS.iter().any(|d| name.ends_with(&format!(".{d}")));
        self.review(catalog::guess(&name), if iso { Source::Disc(f) } else { Source::Disk(f) });
    }

    /// Which edition, or how to get it when no program may.
    fn system(self: &Rc<Self>, e: &Entry) {
        if let [one] = e.media.as_slice() {
            return self.review(Some(e.clone()), Source::Fetch(one.clone()));
        }
        let p = adw::PreferencesPage::new();
        if !e.media.is_empty() {
            let g = adw::PreferencesGroup::builder().description(glib::markup_escape_text(&e.about)).build();
            for m in &e.media {
                let (me, e2, m2) = (Rc::downgrade(self), e.clone(), m.clone());
                g.add(&row(&m.name, "", None, move || if let Some(n) = me.upgrade() { n.review(Some(e2.clone()), Source::Fetch(m2.clone())) }));
            }
            p.add(&g);
        } else {
            let splash = e.id == "splashos";
            let g = adw::PreferencesGroup::builder().description(if splash {
                "There is no image of SplashOS to download yet. Make one with mkiso.sh of SplashBuilder and choose it here"
            } else {
                "Microsoft only gives the image on its own website. Download the 64-bit ISO there: as soon as it is in your Downloads this goes on by itself"
            }).build();
            let site = e.page.clone().unwrap_or_default();
            let me = Rc::downgrade(self);
            g.add(&row("Open the Website", &site.clone(), Some("web-browser-symbolic"), move || if let Some(n) = me.upgrade() { gtk::UriLauncher::new(&site).launch(Some(&n.w.window), gio::Cancellable::NONE, |_| ()) }));
            let (me, e2) = (Rc::downgrade(self), e.clone());
            g.add(&row("Choose the File…", "When you have it already", Some("document-open-symbolic"), move || if let Some(n) = me.upgrade() {
                let e = e2.clone();
                glib::spawn_future_local(async move {
                    if let Some(f) = choose(&n.w.window, "Images", &["iso"]).await {
                        n.review(Some(e), Source::Disc(f));
                    }
                });
            }));
            p.add(&g);
            if !splash {
                p.add(&adw::PreferencesGroup::builder().description("Windows needs a license of its own in a machine, too").build());
                self.wait_for(e);
            }
        }
        self.nav.push(&page(&e.name, &p, None));
    }

    /// A new image in Downloads, once the browser is done with it.
    fn wait_for(self: &Rc<Self>, e: &Entry) {
        let dir = self.w.app.store.images();
        let before = download::images(&dir);
        let (me, e) = (Rc::downgrade(self), e.clone());
        let mut last = (PathBuf::new(), 0);
        glib::timeout_add_seconds_local(3, move || {
            let Some(n) = me.upgrade().filter(|n| n.dialog.is_mapped() && n.nav.visible_page().is_some_and(|p| p.title() == e.name)) else { return glib::ControlFlow::Break };
            // (browsers write into another name first, but not all do)
            if let Some(f) = download::images(&dir).into_iter().find(|f| !before.contains(f)) {
                let size = std::fs::metadata(&f).map_or(0, |m| m.len());
                if size > 100 << 20 && last == (f.clone(), size) {
                    n.review(Some(e.clone()), Source::Disc(f));
                    return glib::ControlFlow::Break;
                }
                last = (f, size);
            }
            glib::ControlFlow::Continue
        });
    }

    /// The last look: everything has a good value already.
    fn review(self: &Rc<Self>, e: Option<Entry>, from: Source) {
        let system = e.as_ref().map_or(System::Linux, |e| e.system);
        let name = match (&e, &from) {
            (Some(e), _) => e.name.clone(),
            (None, Source::Disc(f) | Source::Disk(f)) => f.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
            _ => "New machine".into(),
        };
        let (memory, cpus) = (host::memory(), host::cpus());
        let mut m = Machine::suggest(&self.w.app.store.free_name(&name), system, memory, cpus);
        if let Some(e) = &e {
            m.from = e.id.clone();
            if e.memory > 0 {
                m.memory = e.memory.min(memory / 2);
            }
            if e.bios {
                m.firmware = Firmware::Bios;
            }
        }

        m.gl = system == System::Linux && host::good_gpu() && host::kvm() == host::Kvm::Ready;

        let p = adw::PreferencesPage::new();
        let g = adw::PreferencesGroup::new();
        let name = adw::EntryRow::builder().title("Name").text(&m.name).build();
        g.add(&name);
        let kind = adw::ComboRow::builder().title("System").subtitle("Decides which devices the machine gets").model(&gtk::StringList::new(&["Linux", "Windows", "Other"])).selected(system as u32).build();
        if e.is_none() {
            g.add(&kind);
        }
        p.add(&g);
        let g = adw::PreferencesGroup::builder().title("Resources").description("The machine only takes what it uses. All of this can be changed later").build();
        let spin = |title: &str, sub: String, value: f64, min: f64, max: f64, step: f64, digits: u32| {
            let r = adw::SpinRow::new(Some(&gtk::Adjustment::new(value, min, max.max(min), step, step * 4., 0.)), 1., digits);
            r.set_title(title);
            r.set_subtitle(&sub);
            g.add(&r);
            r
        };
        let mem = spin("Memory", format!("GB, of {}", size_mb(memory / 1024 * 1024)), m.memory as f64 / 1024., 0.25, (memory / 1024) as f64, 0.5, 2);
        let cpu = spin("Processors", format!("Of {cpus}"), m.cpus as f64, 1., cpus as f64, 1., 0);
        let free = host::free_space(&self.w.app.store.dir);
        let gb = e.as_ref().map(|e| e.disk).filter(|d| *d > 0).unwrap_or(m.disk_size());
        let size = spin("Disk", format!("GB at most, it grows with what is on it. {} are free", disk::size(free)), gb as f64, 1., 4096., 5., 0);
        size.set_visible(!matches!(from, Source::Disk(_)));
        p.add(&g);
        let g = adw::PreferencesGroup::builder().title("Security").build();
        let uefi = adw::SwitchRow::builder().title("UEFI").subtitle("Off: the old BIOS, for systems from before 2010").active(m.firmware == Firmware::Uefi).build();
        let secure = adw::SwitchRow::builder().title("Secure Boot").subtitle("Only starts systems with a known signature").active(m.secure_boot).build();
        let tpm = adw::SwitchRow::builder().title("Security Chip (TPM)").subtitle("Windows 11 asks for it").active(m.tpm).build();
        for r in [&uefi, &secure, &tpm] {
            g.add(r);
        }
        let gl = adw::SwitchRow::builder().title("3D Acceleration").subtitle(match host::gpu() {
            Some(_) if host::good_gpu() => "The machine draws with the graphics card of this computer. For Linux; it cannot be saved while it runs",
            _ => "There is no graphics card here that is known to work with it",
        }).active(m.gl).build();
        let graphics = adw::PreferencesGroup::builder().title("Graphics").build();
        graphics.add(&gl);
        p.add(&graphics);
        uefi.bind_property("active", &secure, "sensitive").sync_create().build();
        p.add(&g);
        let (s, t) = (secure.clone(), tpm.clone());
        kind.connect_selected_notify(move |k| {
            s.set_active(k.selected() == System::Windows as u32);
            t.set_active(k.selected() == System::Windows as u32);
        });
        if matches!(from, Source::Disk(_)) {
            uefi.set_subtitle("As in the machine the disk comes from. Switch it when the system is not found");
        }

        let start = matches!(from, Source::Disc(_) | Source::Disk(_));
        let make = gtk::Button::builder().label("_Create").use_underline(true).css_classes(["suggested-action"]).build();
        let b = make.clone();
        name.connect_changed(move |n| b.set_sensitive(!n.text().trim().is_empty()));
        let me = Rc::downgrade(self);
        make.connect_clicked(move |b| {
            let Some(n) = me.upgrade() else { return };
            let chosen = [System::Linux, System::Windows, System::Other][kind.selected() as usize % 3];
            let mut m = if chosen == m.system { m.clone() } else { Machine { from: m.from.clone(), ..Machine::suggest(&m.name, chosen, memory, cpus) } };
            m.name = name.text().trim().to_string();
            m.memory = (mem.value() * 1024.) as u32;
            m.cpus = cpu.value() as u32;
            m.firmware = if uefi.is_active() { Firmware::Uefi } else { Firmware::Bios };
            m.secure_boot = secure.is_active() && uefi.is_active();
            m.tpm = tpm.is_active();
            m.gl = gl.is_active();
            b.set_sensitive(false);
            b.set_label("Creating…");
            let (from, gb, b) = (from.clone(), size.value() as u32, b.clone());
            glib::spawn_future_local(async move {
                match n.make(m, from, gb).await {
                    Ok(m) => {
                        let v = n.w.app.add(m);
                        n.dialog.force_close();
                        n.w.open(&v);
                        if v.machine.borrow().fetch.is_some() {
                            n.w.app.fetch(&v);
                        } else if start {
                            n.w.app.act("start", &v);
                        }
                    }
                    Err(e) => {
                        b.set_label("Create");
                        b.set_sensitive(true);
                        n.w.alert("The Machine Was Not Made", &e);
                    }
                }
            });
        });
        self.nav.push(&page("New Machine", &p, Some(&make)));
    }

    async fn make(&self, mut m: Machine, from: Source, gb: u32) -> disk::Res<Machine> {
        let store = self.w.app.store.clone();
        gio::spawn_blocking(move || {
            let mut import = None;
            let mut size = Some(gb);
            match from {
                Source::Disc(f) => m.drives.push(Drive::cd(f)),
                Source::Disk(f) => {
                    import = Some(f);
                    size = None;
                }
                Source::Fetch(medium) => {
                    let f = catalog::find(&medium, &download::page)?;
                    m.drives.push(Drive::cd(PathBuf::new()));
                    m.fetch = Some(Fetch { url: f.url, file: f.file, sha256: f.sha256 });
                }
                Source::Nothing => m.drives.push(Drive::cd(PathBuf::new())),
            }
            store.create(&mut m, size, import.as_deref())?;
            Ok(m)
        }).await.unwrap_or(Err("It went wrong".into()))
    }
}
