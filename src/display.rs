//! The screen of a machine as a widget, through the D-Bus display of QEMU
//! (ui/dbus-display1.xml there): it draws what the system shows, and passes
//! on keys, the pointer, the size of the window and copied text.

use crate::keys::{self, qnum};
use crate::qmp::{self, Qmp};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene};
use std::cell::{Cell, RefCell};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::rc::Rc;
use std::time::Duration;

const ROOT: &str = "/org/qemu/Display1";

const LISTENER: &str = r#"<node><interface name="org.qemu.Display1.Listener">
<method name="Scanout"><arg type="u" direction="in"/><arg type="u" direction="in"/><arg type="u" direction="in"/><arg type="u" direction="in"/><arg type="ay" direction="in"/></method>
<method name="Update"><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="in"/><arg type="u" direction="in"/><arg type="ay" direction="in"/></method>
<method name="ScanoutDMABUF"><arg type="h" direction="in"/><arg type="u" direction="in"/><arg type="u" direction="in"/><arg type="u" direction="in"/><arg type="u" direction="in"/><arg type="t" direction="in"/><arg type="b" direction="in"/></method>
<method name="UpdateDMABUF"><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
<method name="Disable"/>
<method name="MouseSet"><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
<method name="CursorDefine"><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="ay" direction="in"/></method>
<property name="Interfaces" type="as" access="read"/>
</interface></node>"#;

const CLIPBOARD: &str = r#"<node><interface name="org.qemu.Display1.Clipboard">
<method name="Register"/><method name="Unregister"/>
<method name="Grab"><arg type="u" direction="in"/><arg type="u" direction="in"/><arg type="as" direction="in"/></method>
<method name="Release"><arg type="u" direction="in"/></method>
<method name="Request"><arg type="u" direction="in"/><arg type="as" direction="in"/><arg type="s" direction="out"/><arg type="ay" direction="out"/></method>
<property name="Interfaces" type="as" access="read"/>
</interface></node>"#;

const TEXT: &str = "text/plain;charset=utf-8";

/// What the system shows, as it came: 4 bytes a pixel, blue first.
#[derive(Default)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    data: Vec<u8>,
}

impl Frame {
    pub fn new(width: usize, height: usize) -> Frame {
        Frame { width, height, data: vec![0; width * height * 4] }
    }

    /// Takes over a rectangle; false when it does not fit or is unknown.
    pub fn put(&mut self, x: i32, y: i32, w: i32, h: i32, stride: u32, format: u32, data: &[u8]) -> bool {
        let (Ok(x), Ok(y), Ok(w), Ok(h)) = (usize::try_from(x), usize::try_from(y), usize::try_from(w), usize::try_from(h)) else { return false };
        // the formats of pixman: bits of a pixel, kind, bits of a, r, g, b
        let (bytes, kind) = ((format >> 24) as usize / 8, format >> 16 & 0xff);
        let stride = stride as usize;
        if w == 0 || h == 0 {
            return true;
        }
        if x + w > self.width || y + h > self.height || !(2..=4).contains(&bytes) || stride < w * bytes || data.len() < stride * (h - 1) + w * bytes {
            return false;
        }
        for row in 0..h {
            let from = &data[row * stride..][..w * bytes];
            let to = &mut self.data[((y + row) * self.width + x) * 4..][..w * 4];
            match (bytes, kind) {
                (4, 2) => to.copy_from_slice(from),
                (4, _) => to.chunks_exact_mut(4).zip(from.chunks_exact(4)).for_each(|(t, f)| match kind {
                    // red first; blue and red behind the empty byte
                    3 => t.copy_from_slice(&[f[2], f[1], f[0], 255]),
                    8 => t.copy_from_slice(&[f[3], f[2], f[1], 255]),
                    _ => t.copy_from_slice(&[f[1], f[2], f[3], 255]),
                }),
                (3, _) => to.chunks_exact_mut(4).zip(from.chunks_exact(3)).for_each(|(t, f)| t.copy_from_slice(&[f[0], f[1], f[2], 255])),
                _ => to.chunks_exact_mut(4).zip(from.chunks_exact(2)).for_each(|(t, f)| {
                    let v = u16::from_le_bytes([f[0], f[1]]);
                    let up = |v: u16, bits: u32| (v as u32 * 255 / ((1 << bits) - 1)) as u8;
                    let green = if format & 0xf0 == 0x60 { 6 } else { 5 };
                    t.copy_from_slice(&[up(v & 31, 5), up(v >> 5 & ((1 << green) - 1), green), up(v >> (5 + green) & 31, 5), 255]);
                }),
            }
        }
        true
    }

    fn texture(&self) -> gdk::Texture {
        gdk::MemoryTexture::new(self.width as i32, self.height as i32, gdk::MemoryFormat::B8g8r8x8, &glib::Bytes::from(&self.data), self.width * 4).upcast()
    }
}

/// A picture that stays on the graphics card (3D acceleration).
struct Shared {
    fd: OwnedFd,
    width: u32,
    height: u32,
    stride: u32,
    fourcc: u32,
    modifier: u64,
    /// false: OpenGL drew it upside down
    top_first: bool,
}

#[derive(Default)]
pub struct Inner {
    frame: RefCell<Frame>,
    shared: RefCell<Option<Shared>>,
    texture: RefCell<Option<gdk::Texture>>,
    changed: Cell<bool>,
    flipped: Cell<bool>,
    console: RefCell<Option<gio::DBusConnection>>,
    picture: RefCell<Option<gio::DBusConnection>>,
    down: RefCell<Vec<u32>>,
    absolute: Cell<bool>,
    pointer: Cell<(f64, f64)>,
    fit: Cell<bool>,
    asked: Cell<(u32, u32)>,
    waiting: RefCell<Option<glib::SourceId>>,
    /// copied text: whose it is, and how often it changed
    text: RefCell<Option<String>>,
    serial: Cell<u32>,
    clipboard: RefCell<Option<(gdk::Clipboard, glib::SignalHandlerId)>>,
    on_size: RefCell<Option<Rc<dyn Fn()>>>,
    /// 3D that cannot be shown; said once
    on_failure: RefCell<Option<Rc<dyn Fn()>>>,
    failed: Cell<bool>,
}

#[glib::object_subclass]
impl ObjectSubclass for Inner {
    const NAME: &'static str = "VirtualsScreen";
    type Type = Screen;
    type ParentType = gtk::Widget;

    fn class_init(c: &mut Self::Class) {
        c.set_css_name("screen");
        c.set_accessible_role(gtk::AccessibleRole::Application);
    }
}

impl ObjectImpl for Inner {
    fn constructed(&self) {
        self.parent_constructed();
        self.obj().set_up();
    }
}

impl WidgetImpl for Inner {
    fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
        (160, 160, -1, -1)
    }

    fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
        self.parent_size_allocate(width, height, baseline);
        self.obj().ask_size();
    }

    fn snapshot(&self, s: &gtk::Snapshot) {
        let w = self.obj();
        if self.changed.replace(false) {
            let t = match &*self.shared.borrow() {
                Some(d) => {
                    let t = dmabuf(d);
                    if t.is_none() && !self.failed.replace(true) {
                        let f = self.on_failure.borrow().clone();
                        if let Some(f) = f {
                            // (not while drawing)
                            glib::idle_add_local_once(move || f());
                        }
                    }
                    t
                }
                None => {
                    let f = self.frame.borrow();
                    (f.width > 0).then(|| f.texture())
                }
            };
            self.texture.replace(t);
        }
        let Some(t) = self.texture.borrow().clone() else { return };
        let r = w.area();
        // exact pixels stay sharp
        let k = r.width() as f64 * w.scale_factor() as f64 / t.width() as f64;
        let filter = if (k - k.round()).abs() < 0.001 && k >= 1. { gtk::gsk::ScalingFilter::Nearest } else if k < 1. { gtk::gsk::ScalingFilter::Trilinear } else { gtk::gsk::ScalingFilter::Linear };
        if self.flipped.get() {
            s.save();
            s.translate(&graphene::Point::new(0., 2. * r.y() + r.height()));
            s.scale(1., -1.);
            s.append_scaled_texture(&t, filter, &r);
            s.restore();
        } else {
            s.append_scaled_texture(&t, filter, &r);
        }
    }
}

fn dmabuf(d: &Shared) -> Option<gdk::Texture> {
    let display = gdk::Display::default()?;
    let b = gdk::DmabufTextureBuilder::new();
    // the texture keeps its own descriptor: QEMU sends another picture later
    let fd = d.fd.try_clone().ok()?;
    b.set_display(&display);
    b.set_width(d.width);
    b.set_height(d.height);
    b.set_fourcc(d.fourcc);
    b.set_modifier(d.modifier);
    b.set_n_planes(1);
    b.set_stride(0, d.stride);
    b.set_offset(0, 0);
    // SAFETY: the descriptor stays open until the texture is gone
    let r = unsafe {
        b.set_fd(0, fd.as_raw_fd());
        b.build_with_release_func(move || drop(fd))
    };
    r.map_err(|e| glib::g_debug!("virtuals", "a picture of the graphics card cannot be shown: {e}")).ok()
}

glib::wrapper! {
    pub struct Screen(ObjectSubclass<Inner>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for Screen {
    fn default() -> Self {
        glib::Object::builder().property("focusable", true).property("hexpand", true).property("vexpand", true).build()
    }
}

impl Screen {
    /// Where the picture is in the widget: whole, in the middle.
    fn area(&self) -> graphene::Rect {
        let (w, h) = (self.width() as f32, self.height() as f32);
        let Some((pw, ph)) = self.size().filter(|_| w > 0. && h > 0.) else { return graphene::Rect::new(0., 0., w, h) };
        let one = 1. / self.scale_factor() as f32;
        let (pw, ph) = (pw as f32 * one, ph as f32 * one);
        // (a few pixels off because of rounding is as good as exact)
        let k = (w / pw).min(h / ph);
        let k = if (1. ..1.02).contains(&k) { 1. } else { k };
        let (tw, th) = (pw * k, ph * k);
        graphene::Rect::new(((w - tw) / 2. / one).round() * one, ((h - th) / 2. / one).round() * one, tw, th)
    }

    pub fn watch_failure(&self, f: impl Fn() + 'static) {
        self.imp().on_failure.replace(Some(Rc::new(f)));
    }

    pub fn watch_size(&self, f: impl Fn() + 'static) {
        self.imp().on_size.replace(Some(Rc::new(f)));
    }

    /// Pixels of the system.
    pub fn size(&self) -> Option<(u32, u32)> {
        let i = self.imp();
        if let Some(s) = &*i.shared.borrow() {
            return Some((s.width, s.height));
        }
        let f = i.frame.borrow();
        (f.width > 0).then_some((f.width as u32, f.height as u32))
    }

    pub fn set_fit(&self, fit: bool) {
        self.imp().fit.set(fit);
        self.imp().asked.set((0, 0));
        self.ask_size();
    }

    fn set_up(&self) {
        let i = self.imp();
        i.fit.set(true);
        i.absolute.set(true);
        self.set_overflow(gtk::Overflow::Hidden);

        let k = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let me = self.downgrade();
        k.connect_key_pressed(move |_, key, code, state| {
            let Some(s) = me.upgrade() else { return glib::Propagation::Proceed };
            // Ctrl and Alt together let go, as in other programs
            let both = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK;
            if matches!(key, gdk::Key::Control_L | gdk::Key::Alt_L) && (state | if key == gdk::Key::Control_L { gdk::ModifierType::CONTROL_MASK } else { gdk::ModifierType::ALT_MASK }).contains(both) {
                s.grab_keys(false);
            }
            if let Some(q) = qnum(code) {
                let mut d = s.imp().down.borrow_mut();
                if !d.contains(&q) {
                    d.push(q);
                }
                drop(d);
                s.send("Keyboard", "Press", &(q,));
            }
            glib::Propagation::Stop
        });
        let me = self.downgrade();
        k.connect_key_released(move |_, _, code, _| if let (Some(s), Some(q)) = (me.upgrade(), qnum(code)) {
            s.imp().down.borrow_mut().retain(|d| *d != q);
            s.send("Keyboard", "Release", &(q,));
        });
        self.add_controller(k);

        let f = gtk::EventControllerFocus::new();
        let me = self.downgrade();
        f.connect_leave(move |_| if let Some(s) = me.upgrade() {
            // a key that is let go elsewhere would stay down here
            for q in s.imp().down.take() {
                s.send("Keyboard", "Release", &(q,));
            }
            s.grab_keys(false);
        });
        let me = self.downgrade();
        f.connect_enter(move |_| if let Some(s) = me.upgrade() { s.grab_keys(true) });
        self.add_controller(f);

        let m = gtk::EventControllerMotion::new();
        let me = self.downgrade();
        m.connect_motion(move |_, x, y| if let Some(s) = me.upgrade() { s.moved(x, y) });
        self.add_controller(m);

        let c = gtk::GestureClick::builder().button(0).build();
        let me = self.downgrade();
        c.connect_pressed(move |c, _, x, y| if let Some(s) = me.upgrade() {
            s.grab_focus();
            s.grab_keys(true);
            s.moved(x, y);
            if let Some(b) = button(c.current_button()) {
                s.send("Mouse", "Press", &(b,));
            }
        });
        let me = self.downgrade();
        c.connect_unpaired_release(move |_, _, _, b, _| if let (Some(s), Some(b)) = (me.upgrade(), button(b)) { s.send("Mouse", "Release", &(b,)) });
        let me = self.downgrade();
        c.connect_released(move |c, _, _, _| if let (Some(s), Some(b)) = (me.upgrade(), button(c.current_button())) { s.send("Mouse", "Release", &(b,)) });
        self.add_controller(c);

        let w = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let me = self.downgrade();
        let rest = Cell::new((0., 0.));
        w.connect_scroll(move |c, dx, dy| {
            let Some(s) = me.upgrade() else { return glib::Propagation::Proceed };
            // a touchpad scrolls in pixels, a wheel in steps
            let k = if c.unit() == gdk::ScrollUnit::Surface { 1. / 30. } else { 1. };
            let (mut x, mut y) = rest.get();
            x += dx * k;
            y += dy * k;
            for (v, less, more) in [(&mut y, 3u32, 4u32), (&mut x, 7, 8)] {
                while v.abs() >= 1. {
                    let b = if *v < 0. { less } else { more };
                    s.send("Mouse", "Press", &(b,));
                    s.send("Mouse", "Release", &(b,));
                    *v -= v.signum();
                }
            }
            rest.set((x, y));
            glib::Propagation::Stop
        });
        self.add_controller(w);
        self.connect_scale_factor_notify(|s| s.ask_size());
    }

    /// Super, Alt+Tab and so on go to the system in the machine.
    pub fn grab_keys(&self, on: bool) {
        let Some(t) = self.root().and_then(|r| r.surface()).and_downcast::<gdk::Toplevel>() else { return };
        if on && self.imp().console.borrow().is_some() { t.inhibit_system_shortcuts(None::<&gdk::Event>) } else { t.restore_system_shortcuts() }
    }

    fn moved(&self, x: f64, y: f64) {
        let Some((w, h)) = self.size() else { return };
        let i = self.imp();
        let (ox, oy) = i.pointer.replace((x, y));
        let r = self.area();
        let k = w as f64 / r.width() as f64;
        if i.absolute.get() {
            let at = |v: f64, start: f32, max: u32| ((v - start as f64) * k).clamp(0., max as f64 - 1.) as u32;
            self.send("Mouse", "SetAbsPosition", &(at(x, r.x(), w), at(y, r.y(), h)));
        } else {
            self.send("Mouse", "RelMotion", &(((x - ox) * k).round() as i32, ((y - oy) * k).round() as i32));
        }
    }

    fn send(&self, interface: &str, method: &str, args: &impl ToVariant) {
        if let Some(c) = &*self.imp().console.borrow() {
            // no waiting for the answer: a pointer moves often
            let m = gio::DBusMessage::new_method_call(None, &format!("{ROOT}/Console_0"), Some(&format!("org.qemu.Display1.{interface}")), method);
            m.set_flags(gio::DBusMessageFlags::NO_REPLY_EXPECTED);
            m.set_body(&args.to_variant());
            let _ = c.send_message(&m, gio::DBusSendMessageFlags::NONE);
        }
    }

    pub fn press(&self, keys: &[u32]) {
        for k in keys {
            self.send("Keyboard", "Press", &(*k,));
        }
        for k in keys.iter().rev() {
            self.send("Keyboard", "Release", &(*k,));
        }
    }

    /// The system gets a monitor as large as this widget, once it stops changing.
    fn ask_size(&self) {
        let i = self.imp();
        if !i.fit.get() || i.console.borrow().is_none() || !self.is_mapped() {
            return;
        }
        if let Some(t) = i.waiting.take() {
            t.remove();
        }
        let me = self.downgrade();
        i.waiting.replace(Some(glib::timeout_add_local_once(Duration::from_millis(250), move || if let Some(s) = me.upgrade() {
            s.imp().waiting.take();
            let k = s.scale_factor() as u32;
            // (some drivers want even numbers, many a width in eights)
            let size = ((s.width() as u32 * k) & !7, (s.height() as u32 * k) & !1);
            if size.0 < 320 || size.1 < 200 || s.imp().asked.replace(size) == size {
                return;
            }
            // 96 dots an inch at scale 1, so that the system picks the same scale
            let mm = |v: u32| (v as f64 * 25.4 / (96. * k as f64)) as u16;
            s.send("Console", "SetUIInfo", &(mm(size.0), mm(size.1), 0i32, 0i32, size.0, size.1));
        })));
    }

    // ---- the connection

    pub fn connected(&self) -> bool {
        self.imp().console.borrow().is_some()
    }

    pub async fn connect_to(&self, q: &Qmp, clipboard: bool) -> Result<(), String> {
        self.disconnect();
        let c = q.display().await?;
        let i = self.imp();
        if clipboard {
            self.offer_clipboard(&c)?;
        }
        c.start_message_processing();
        // a machine without a screen has no console
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().map_err(|e| e.to_string())?;
        let fds = gio::UnixFDList::new();
        let n = fds.append(theirs.as_fd()).map_err(|e| e.to_string())?;
        drop(theirs);
        let answer = c.call_with_unix_fd_list_future(None, &format!("{ROOT}/Console_0"), "org.qemu.Display1.Console", "RegisterListener", Some(&glib::Variant::tuple_from_iter([glib::variant::Handle(n).to_variant()])), None, gio::DBusCallFlags::NONE, 10_000, Some(&fds));
        // QEMU waits for both at once
        let (answer, p) = futures_join(answer, async {
            let p = qmp::bus(ours.into()).await?;
            self.listen(&p)?;
            p.start_message_processing();
            Ok::<_, String>(p)
        }).await;
        answer.map_err(|e| e.message().to_string())?;
        i.picture.replace(Some(p?));
        i.console.replace(Some(c.clone()));
        if clipboard {
            self.watch_clipboard(&c);
        }
        self.read_absolute();
        i.asked.set((0, 0));
        self.ask_size();
        if self.has_focus() {
            self.grab_keys(true);
        }
        Ok(())
    }

    pub fn disconnect(&self) {
        let i = self.imp();
        if let Some(t) = i.waiting.take() {
            t.remove();
        }
        self.grab_keys(false);
        i.down.take();
        for c in [i.console.take(), i.picture.take()].into_iter().flatten() {
            c.close(gio::Cancellable::NONE, |_| ());
        }
        if let Some((c, id)) = i.clipboard.take() {
            c.disconnect(id);
        }
        i.shared.take();
        i.frame.replace(Frame::default());
        i.texture.take();
        i.changed.set(false);
        self.set_cursor(None);
        self.queue_draw();
    }

    fn redraw(&self) {
        self.imp().changed.set(true);
        self.queue_draw();
    }

    /// A tablet says where, a mouse how far; the system decides which it reads.
    fn read_absolute(&self) {
        let Some(c) = self.imp().console.borrow().clone() else { return };
        let me = self.downgrade();
        glib::spawn_future_local(async move {
            let a = ("org.qemu.Display1.Mouse", "IsAbsolute").to_variant();
            let r = c.call_future(None, &format!("{ROOT}/Console_0"), "org.freedesktop.DBus.Properties", "Get", Some(&a), None, gio::DBusCallFlags::NONE, 5000).await;
            if let (Some(s), Ok(r)) = (me.upgrade(), r) {
                s.imp().absolute.set(r.child_value(0).as_variant().and_then(|v| v.get::<bool>()).unwrap_or(true));
            }
        });
    }

    fn resized(&self) {
        // the driver of the system starts: it may read another pointer now
        self.read_absolute();
        let f = self.imp().on_size.borrow().clone();
        if let Some(f) = f {
            f();
        }
    }

    fn listen(&self, c: &gio::DBusConnection) -> Result<(), String> {
        let node = gio::DBusNodeInfo::for_xml(LISTENER).map_err(|e| e.to_string())?;
        let i = node.lookup_interface("org.qemu.Display1.Listener").ok_or("no interface")?;
        let me = self.downgrade();
        c.register_object(&format!("{ROOT}/Listener"), &i)
            .method_call(move |_, _, _, _, method, args, call| {
                if let Some(s) = me.upgrade() {
                    s.shown(method, &args, &call);
                }
                call.return_value(None);
            })
            .property(|_, _, _, _, _| Vec::<String>::new().to_variant())
            .build().map(drop).map_err(|e| e.to_string())
    }

    /// QEMU shows something.
    fn shown(&self, method: &str, a: &glib::Variant, call: &gio::DBusMethodInvocation) {
        let i = self.imp();
        let u = |n: usize| a.child_value(n).get::<u32>().unwrap_or(0);
        let s = |n: usize| a.child_value(n).get::<i32>().unwrap_or(0);
        match method {
            "Scanout" => {
                let (w, h, data) = (u(0), u(1), a.child_value(4));
                if w > 16384 || h > 16384 {
                    return;
                }
                let before = self.size();
                i.shared.take();
                i.flipped.set(false);
                {
                    let mut f = i.frame.borrow_mut();
                    if (f.width, f.height) != (w as usize, h as usize) {
                        *f = Frame::new(w as usize, h as usize);
                    }
                    f.put(0, 0, w as i32, h as i32, u(2), u(3), data.fixed_array().unwrap_or(&[]));
                }
                self.redraw();
                if before != Some((w, h)) {
                    self.resized();
                }
            }
            "Update" => {
                let data = a.child_value(6);
                if i.frame.borrow_mut().put(s(0), s(1), s(2), s(3), u(4), u(5), data.fixed_array().unwrap_or(&[])) {
                    self.redraw();
                }
            }
            "ScanoutDMABUF" => {
                let n = a.child_value(0).get::<glib::variant::Handle>().map_or(0, |h| h.0);
                let Some(fd) = call.message().unix_fd_list().and_then(|l| l.get(n).ok()) else { return };
                if std::env::var_os("SPLASH_VIRTUALS_DEBUG").is_some() {
                    eprintln!("dmabuf {}x{} stride {} fourcc {:08x} modifier {:?} top {:?} {:?}", u(1), u(2), u(3), u(4), a.child_value(5), a.child_value(6), std::fs::read_link(format!("/proc/self/fd/{}", fd.as_raw_fd())));
                }
                let before = self.size();
                // SAFETY: the list gives a copy that is ours
                let fd = unsafe { OwnedFd::from_raw_fd(std::os::fd::IntoRawFd::into_raw_fd(fd)) };
                let top_first = a.child_value(6).get().unwrap_or(true);
                i.shared.replace(Some(Shared { fd, width: u(1), height: u(2), stride: u(3), fourcc: u(4), modifier: a.child_value(5).get().unwrap_or(0), top_first }));
                i.flipped.set(!top_first);
                self.redraw();
                if before != self.size() {
                    self.resized();
                }
            }
            "UpdateDMABUF" => {
                if let Some(d) = &*i.shared.borrow() {
                    i.flipped.set(!d.top_first);
                }
                self.redraw();
            }
            "Disable" => {
                i.shared.take();
                i.frame.replace(Frame::default());
                i.texture.take();
                self.queue_draw();
            }
            // (where it is we know: it follows our pointer)
            "MouseSet" if s(2) == 0 => self.set_cursor_from_name(Some("none")),
            "CursorDefine" => {
                let (w, h, data) = (s(0), s(1), a.child_value(4));
                let d: &[u8] = data.fixed_array().unwrap_or(&[]);
                if !(1..=512).contains(&w) || !(1..=512).contains(&h) || d.len() < (w * h * 4) as usize {
                    return;
                }
                if d.chunks_exact(4).all(|p| p[3] == 0) {
                    return self.set_cursor_from_name(Some("none"));
                }
                let t = gdk::MemoryTexture::new(w, h, gdk::MemoryFormat::B8g8r8a8, &glib::Bytes::from(d), w as usize * 4);
                self.set_cursor(Some(&gdk::Cursor::from_texture(&t, s(2).clamp(0, w - 1), s(3).clamp(0, h - 1), None)));
            }
            _ => {}
        }
    }

    // ---- copied text

    /// What the system copied is ours to ask for, and the other way around.
    fn offer_clipboard(&self, c: &gio::DBusConnection) -> Result<(), String> {
        let node = gio::DBusNodeInfo::for_xml(CLIPBOARD).map_err(|e| e.to_string())?;
        let i = node.lookup_interface("org.qemu.Display1.Clipboard").ok_or("no interface")?;
        let me = self.downgrade();
        c.register_object(&format!("{ROOT}/Clipboard"), &i)
            .method_call(move |c, _, _, _, method, args, call| {
                let Some(s) = me.upgrade() else { return call.return_value(None) };
                match method {
                    "Grab" => {
                        let (which, serial, mimes): (u32, u32, Vec<String>) = args.get().unwrap_or_default();
                        // (1 is the selection of the middle button)
                        if which == 0 && mimes.iter().any(|m| m.starts_with("text/plain")) {
                            s.imp().serial.set(s.imp().serial.get().max(serial));
                            glib::spawn_future_local(async move { s.fetch_text(&c).await });
                        }
                        call.return_value(None);
                    }
                    "Request" => match s.imp().text.borrow().clone() {
                        Some(t) => call.return_value(Some(&(TEXT, t.into_bytes()).to_variant())),
                        None => call.return_dbus_error("org.qemu.Display1.Error.Failed", "nothing is copied"),
                    },
                    _ => call.return_value(None),
                }
            })
            .property(|_, _, _, _, _| Vec::<String>::new().to_variant())
            .build().map(drop).map_err(|e| e.to_string())
    }

    async fn fetch_text(&self, c: &gio::DBusConnection) {
        let a = (0u32, vec![TEXT]).to_variant();
        let r = c.call_future(None, &format!("{ROOT}/Clipboard"), "org.qemu.Display1.Clipboard", "Request", Some(&a), None, gio::DBusCallFlags::NONE, 6000).await;
        if let Some((_, data)) = r.ok().and_then(|r| r.get::<(String, Vec<u8>)>()) {
            let t = String::from_utf8_lossy(&data).trim_end_matches('\0').replace("\r\n", "\n");
            // set before: our own change must not go back
            self.imp().text.replace(Some(t.clone()));
            self.clipboard().set_text(&t);
        }
    }

    fn watch_clipboard(&self, c: &gio::DBusConnection) {
        let connection = c.clone();
        glib::spawn_future_local(async move {
            let _ = connection.call_future(None, &format!("{ROOT}/Clipboard"), "org.qemu.Display1.Clipboard", "Register", None, None, gio::DBusCallFlags::NONE, 5000).await;
        });
        let (board, me) = (self.clipboard(), self.downgrade());
        let id = board.connect_changed(move |_| if let Some(s) = me.upgrade().filter(|s| s.has_focus()) { s.give_text() });
        self.imp().clipboard.replace(Some((board, id)));
        // text copied elsewhere before coming here
        let f = gtk::EventControllerFocus::new();
        let me = self.downgrade();
        f.connect_enter(move |_| if let Some(s) = me.upgrade() { s.give_text() });
        self.add_controller(f);
    }

    fn give_text(&self) {
        let me = self.downgrade();
        glib::spawn_future_local(async move {
            let Some(s) = me.upgrade() else { return };
            let Ok(Some(t)) = s.clipboard().read_text_future().await else { return };
            let i = s.imp();
            if i.text.borrow().as_deref() == Some(t.as_str()) || t.len() > 4 << 20 {
                return;
            }
            i.text.replace(Some(t.into()));
            let n = i.serial.get() + 1;
            i.serial.set(n);
            let c = i.console.borrow().clone();
            if let Some(c) = c {
                let _ = c.call_future(None, &format!("{ROOT}/Clipboard"), "org.qemu.Display1.Clipboard", "Grab", Some(&(0u32, n, vec![TEXT]).to_variant()), None, gio::DBusCallFlags::NONE, 5000).await;
            }
        });
    }
}

/// Two futures at the same time, without a crate for it.
async fn futures_join<A, B>(a: impl std::future::Future<Output = A>, b: impl std::future::Future<Output = B>) -> (A, B) {
    let (mut a, mut b) = (Box::pin(a), Box::pin(b));
    let (mut x, mut y) = (None, None);
    std::future::poll_fn(|cx| {
        use std::task::Poll;
        if x.is_none() {
            if let Poll::Ready(v) = a.as_mut().poll(cx) { x = Some(v) }
        }
        if y.is_none() {
            if let Poll::Ready(v) = b.as_mut().poll(cx) { y = Some(v) }
        }
        if x.is_some() && y.is_some() { Poll::Ready(()) } else { Poll::Pending }
    }).await;
    (x.unwrap(), y.unwrap())
}

/// left 0, middle 1, right 2, back 5, forward 6
fn button(b: u32) -> Option<u32> {
    match b {
        1..=3 => Some(b - 1),
        8 | 9 => Some(b - 3),
        _ => None,
    }
}

/// Combinations this computer keeps for itself.
pub fn combinations() -> Vec<(&'static str, Vec<u32>)> {
    use keys::*;
    let mut v = vec![("Ctrl+Alt+Delete", vec![CTRL, ALT, DELETE]), ("Ctrl+Alt+Backspace", vec![CTRL, ALT, 14]), ("Super", vec![SUPER]), ("Print Screen", vec![PRINT])];
    for (n, i) in [("Ctrl+Alt+F1", 0), ("Ctrl+Alt+F2", 1), ("Ctrl+Alt+F3", 2), ("Ctrl+Alt+F7", 6)] {
        v.push((n, vec![CTRL, ALT, F[i]]));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixels() {
        let mut f = Frame::new(4, 2);
        // x8r8g8b8, r5g6b5, b8g8r8x8
        assert!(f.put(1, 0, 1, 2, 8, 0x2002_0888, &[1, 2, 3, 0, 9, 9, 9, 9, 4, 5, 6, 0]));
        assert_eq!(f.data[4..7], [1, 2, 3]);
        assert_eq!(f.data[20..23], [4, 5, 6]);
        assert!(f.put(0, 0, 2, 1, 4, 0x1002_0565, &[0x00, 0xf8, 0xe0, 0x07]));
        assert_eq!(f.data[..8], [0, 0, 255, 255, 0, 255, 0, 255]);
        assert!(f.put(0, 1, 1, 1, 4, 0x2008_0888, &[7, 1, 2, 3]));
        assert_eq!(f.data[16..19], [3, 2, 1]);
        // outside, too short, unknown
        assert!(!f.put(3, 0, 2, 1, 8, 0x2002_0888, &[0; 8]));
        assert!(!f.put(-1, 0, 1, 1, 4, 0x2002_0888, &[0; 4]));
        assert!(!f.put(0, 0, 4, 2, 16, 0x2002_0888, &[0; 20]));
        assert!(!f.put(0, 0, 1, 1, 1, 0x0802_0000, &[0; 4]));
        assert!(f.put(0, 0, 0, 0, 0, 0, &[]));
    }

    #[test]
    fn buttons() {
        assert_eq!([1, 2, 3, 8, 9, 4].map(button), [Some(0), Some(1), Some(2), Some(5), Some(6), None]);
    }
}
