//! The screen of a machine that shows it through SPICE, as those of GNOME Boxes
//! and virt-manager do. Pictures are asked for as they are (it is mostly the
//! same computer), and with 3D the picture on the graphics card is handed over.
//! Not in it: the microphone, USB, files, and encryption (TLS).

use crate::display::{Elsewhere, Screen, Shared};
use crate::remote::Door;
use crate::sound::Sound;
use crate::vnc::{read_from, write_to, Wrong};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd};
use std::rc::Rc;

const MAIN: u8 = 1;
const DISPLAY: u8 = 2;
const INPUTS: u8 = 3;
const CURSOR: u8 = 4;
const PLAYBACK: u8 = 5;

/// Numbers in a message, little-endian. Behind the end there are zeros: a
/// message that is too short shows nothing instead of ending the app.
struct Bytes<'a>(&'a [u8], usize);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> &'a [u8] {
        let at = self.1.min(self.0.len());
        self.1 = at.saturating_add(n);
        self.0.get(at..self.1).unwrap_or(&[])
    }

    fn number<const N: usize>(&mut self) -> [u8; N] {
        self.take(N).try_into().unwrap_or([0; N])
    }

    fn u8(&mut self) -> u8 {
        self.number::<1>()[0]
    }

    fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.number())
    }

    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.number())
    }

    fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.number())
    }

    /// top, left, bottom, right: as x, y, x2, y2
    fn rect(&mut self) -> Rect {
        let [t, l, b, r] = [0; 4].map(|_: i32| self.u32() as i32);
        Rect { x: l, y: t, x2: r, y2: b }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: i32,
    y: i32,
    x2: i32,
    y2: i32,
}

impl Rect {
    fn both(self, o: Rect) -> Option<Rect> {
        let r = Rect { x: self.x.max(o.x), y: self.y.max(o.y), x2: self.x2.min(o.x2), y2: self.y2.min(o.y2) };
        (r.x < r.x2 && r.y < r.y2).then_some(r)
    }
}

struct Channel {
    stream: gio::SocketConnection,
    ahead: RefCell<Vec<u8>>,
    out: RefCell<Vec<u8>>,
    writing: Cell<bool>,
    /// after how many messages the server wants to hear something
    window: Cell<u32>,
    count: Cell<u32>,
}

impl Channel {
    /// A connection of its own for each: `session` is 0 for the first.
    async fn open(door: &Door, session: u32, kind: u8, caps: u32, password: Option<&str>) -> Result<Rc<Channel>, Wrong> {
        let stream = door.open().await?;
        let ahead = RefCell::new(vec![]);
        let io = stream.clone().upcast::<gio::IOStream>();
        let mut m = b"REDQ".to_vec();
        for n in [2u32, 2, 26, session] {
            m.extend(n.to_le_bytes());
        }
        m.extend([kind, 0]);
        // sign-in chosen by us, that of SPICE, short heads of messages
        for n in [1u32, 1, 18, 0b1011, caps] {
            m.extend(n.to_le_bytes());
        }
        write_to(&io, m).await?;
        let head = read_from(&io, &ahead, 16).await?;
        if !head.starts_with(b"REDQ") {
            return Err(Wrong::Other("That is not a SPICE server".into()));
        }
        let n = Bytes(&head, 12).u32() as usize;
        if !(178..=4096).contains(&n) {
            return Err(Wrong::Other("That is not a SPICE server".into()));
        }
        let reply = read_from(&io, &ahead, n).await?;
        let mut b = Bytes(&reply, 0);
        match b.u32() {
            0 => {}
            5 => return Err(Wrong::Other("This machine wants an encrypted connection, which Virtuals does not have for SPICE".into())),
            e => return Err(Wrong::Other(format!("The machine refused the connection ({e})"))),
        }
        let key = b.take(162);
        let (common, _, at) = (b.u32(), b.u32(), b.u32() as usize);
        let theirs = if common > 0 { Bytes(&reply, at).u32() } else { 0 };
        if theirs & 1 != 0 {
            write_to(&io, 1u32.to_le_bytes().to_vec()).await?;
        }
        write_to(&io, ticket(key, password.unwrap_or(""))?).await?;
        match Bytes(&read_from(&io, &ahead, 4).await?, 0).u32() {
            0 => {}
            7 => return Err(Wrong::Password),
            e => return Err(Wrong::Other(format!("The machine refused the connection ({e})"))),
        }
        if theirs & 0b1000 == 0 {
            return Err(Wrong::Other("This SPICE server is too old".into()));
        }
        Ok(Rc::new(Channel { stream, ahead, out: RefCell::default(), writing: Cell::new(false), window: Cell::new(0), count: Cell::new(0) }))
    }

    fn send(self: &Rc<Self>, kind: u16, body: &[u8]) {
        {
            let mut o = self.out.borrow_mut();
            o.extend(kind.to_le_bytes());
            o.extend((body.len() as u32).to_le_bytes());
            o.extend(body);
        }
        if self.writing.replace(true) {
            return;
        }
        let c = self.clone();
        glib::spawn_future_local(async move {
            let io = c.stream.clone().upcast::<gio::IOStream>();
            loop {
                let b = c.out.take();
                if b.is_empty() || write_to(&io, b).await.is_err() {
                    break;
                }
            }
            c.writing.set(false);
        });
    }

    /// Until everything was sent, but not for long.
    async fn sent(&self) {
        for _ in 0..100 {
            if !self.writing.get() {
                break;
            }
            glib::timeout_future(std::time::Duration::from_millis(5)).await;
        }
    }

    /// The next message that is not only about the connection itself.
    async fn next(self: &Rc<Self>) -> Result<(u16, Vec<u8>), String> {
        let io = self.stream.clone().upcast::<gio::IOStream>();
        loop {
            let head = read_from(&io, &self.ahead, 6).await?;
            let mut h = Bytes(&head, 0);
            let (kind, n) = (h.u16(), h.u32() as usize);
            if n > 1 << 28 {
                return Err("The machine sent something damaged".into());
            }
            let body = read_from(&io, &self.ahead, n).await?;
            if self.window.get() > 0 && kind != 3 {
                self.count.set(self.count.get() + 1);
                if self.count.get() >= self.window.get() {
                    self.count.set(0);
                    self.send(2, &[]);
                }
            }
            match kind {
                3 => {
                    self.window.set(Bytes(&body, 4).u32());
                    self.count.set(0);
                    self.send(1, body.get(..4).unwrap_or(&[]));
                }
                4 => self.send(3, body.get(..12).unwrap_or(&[])),
                6 => return Err("The machine ended the connection. Another program may have opened it".into()),
                1..=100 => {}
                _ => return Ok((kind, body)),
            }
        }
    }

    /// What comes with one byte after a message: pictures on the graphics card.
    async fn descriptors(&self) -> Result<Vec<OwnedFd>, String> {
        // one byte, never more: what follows is the next message
        let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(4))];
        for _ in 0..2000 {
            let raw = self.stream.socket();
            // SAFETY: open as long as the connection
            let socket = unsafe { BorrowedFd::borrow_raw(raw.as_raw_fd()) };
            let mut extra = rustix::net::RecvAncillaryBuffer::new(&mut space);
            let mut b = [0u8; 1];
            match rustix::net::recvmsg(socket, &mut [std::io::IoSliceMut::new(&mut b)], &mut extra, rustix::net::RecvFlags::CMSG_CLOEXEC | rustix::net::RecvFlags::DONTWAIT) {
                Ok(r) if r.bytes == 0 => return Err("The connection ended".into()),
                Ok(_) => return Ok(extra.drain().flat_map(|m| match m {
                    rustix::net::RecvAncillaryMessage::ScmRights(f) => f.collect::<Vec<_>>(),
                    _ => vec![],
                }).collect()),
                Err(rustix::io::Errno::AGAIN) => glib::timeout_future(std::time::Duration::from_millis(1)).await,
                Err(e) => return Err(e.to_string()),
            }
        }
        Err("The picture of the graphics card did not come".into())
    }
}

/// The password, only readable for the server; also when there is none.
fn ticket(key: &[u8], password: &str) -> Result<Vec<u8>, String> {
    use rsa::pkcs8::DecodePublicKey;
    let key = rsa::RsaPublicKey::from_public_key_der(key).map_err(|_| "That is not a SPICE server")?;
    let mut p = password.as_bytes().to_vec();
    p.push(0);
    key.encrypt(&mut rsa::rand_core::OsRng, rsa::Oaep::new::<sha1::Sha1>(), &p).map_err(|_| "The password is too long".into())
}

pub struct Spice {
    door: Door,
    password: Option<String>,
    main: Rc<Channel>,
    session: u32,
    inputs: RefCell<Option<Rc<Channel>>>,
    display: RefCell<Option<Rc<Channel>>>,
    playback: RefCell<Option<Rc<Channel>>>,
    /// the pointer says where it is, not how far it went
    absolute: Cell<bool>,
    buttons: Cell<u16>,
    place: Cell<(u32, u32)>,
    /// the helper in the system: sizes and copied text go through it
    agent: Cell<bool>,
    tokens: Cell<u32>,
    parts: RefCell<Vec<u8>>,
    size: Cell<(u32, u32)>,
    text: RefCell<Option<String>>,
    closed: Cell<bool>,
    on_end: RefCell<Option<Box<dyn Fn(&str)>>>,
}

impl Spice {
    pub async fn connect(door: Door, password: Option<&str>) -> Result<Rc<Spice>, Wrong> {
        let main = Channel::open(&door, 0, MAIN, 0, password).await?;
        let (kind, b) = main.next().await?;
        if kind != 103 {
            return Err(Wrong::Other("The machine does not answer as expected".into()));
        }
        let mut b = Bytes(&b, 0);
        let session = b.u32();
        b.u32();
        let (can, now, agent, tokens) = (b.u32(), b.u32(), b.u32(), b.u32());
        let s = Rc::new(Spice {
            door, password: password.map(String::from), main, session, inputs: RefCell::default(), display: RefCell::default(), playback: RefCell::default(), absolute: Cell::new(now & 2 != 0), buttons: Cell::new(0), place: Cell::new((0, 0)),
            agent: Cell::new(false), tokens: Cell::new(tokens), parts: RefCell::default(), size: Cell::new((0, 0)), text: RefCell::default(), closed: Cell::new(false), on_end: RefCell::default(),
        });
        s.main.send(104, &[]);
        if can & 2 != 0 && now & 2 == 0 {
            s.main.send(105, &2u16.to_le_bytes());
        }
        if agent != 0 {
            s.agent_there(None);
        }
        Ok(s)
    }

    async fn channel(&self, kind: u8, caps: u32) -> Result<Rc<Channel>, String> {
        Channel::open(&self.door, self.session, kind, caps, self.password.as_deref()).await.map_err(|e| match e {
            Wrong::Password => "The password is not right any more".into(),
            Wrong::Other(e) => e,
        })
    }

    fn end(&self, why: &str) {
        if !self.closed.replace(true) {
            self.shut();
            if let Some(f) = &*self.on_end.borrow() {
                f(why);
            }
        }
    }

    fn shut_pictures(&self) {
        for c in [self.display.take(), self.playback.take()].into_iter().flatten() {
            let _ = c.stream.socket().shutdown(true, true);
        }
    }

    fn shut(&self) {
        for c in [Some(self.main.clone()), self.inputs.take(), self.display.take(), self.playback.take()].into_iter().flatten() {
            let _ = c.stream.socket().shutdown(true, true);
        }
    }

    async fn run_main(self: &Rc<Self>, screen: &glib::WeakRef<Screen>) -> Result<(), String> {
        loop {
            let (kind, b) = self.main.next().await?;
            let mut r = Bytes(&b, 0);
            match kind {
                105 => {
                    let (can, now) = (r.u16(), r.u16());
                    self.absolute.set(now & 2 != 0);
                    if can & 2 != 0 && now & 2 == 0 {
                        self.main.send(105, &2u16.to_le_bytes());
                    }
                }
                107 => self.agent_there(screen.upgrade()),
                115 => {
                    self.tokens.set(r.u32());
                    self.agent_there(screen.upgrade());
                }
                108 => self.agent.set(false),
                109 => {
                    self.main.send(108, &1u32.to_le_bytes());
                    self.parts.borrow_mut().extend(&b);
                    self.agent_said(screen);
                }
                110 => self.tokens.set(self.tokens.get().saturating_add(r.u32())),
                _ => {}
            }
        }
    }

    // ---- the helper in the system (spice-vdagent)

    fn agent_there(self: &Rc<Self>, screen: Option<Screen>) {
        self.agent.set(true);
        self.parts.take();
        self.main.send(106, &10u32.to_le_bytes());
        // sizes, copied text when it is asked for, both clipboards
        let mut m = 1u32.to_le_bytes().to_vec();
        m.extend((1u32 << 1 | 1 << 5 | 1 << 6).to_le_bytes());
        self.tell_agent(6, &m);
        if let Some(s) = screen {
            s.draw_size();
        }
    }

    fn tell_agent(self: &Rc<Self>, kind: u32, body: &[u8]) {
        if !self.agent.get() {
            return;
        }
        let mut m = vec![];
        m.extend(1u32.to_le_bytes());
        m.extend(kind.to_le_bytes());
        m.extend(0u64.to_le_bytes());
        m.extend((body.len() as u32).to_le_bytes());
        m.extend(body);
        // (the server drops us when it gets more than it allowed)
        if m.len().div_ceil(2048) as u32 > self.tokens.get() {
            return;
        }
        for part in m.chunks(2048) {
            self.tokens.set(self.tokens.get() - 1);
            self.main.send(107, part);
        }
    }

    fn agent_said(self: &Rc<Self>, screen: &glib::WeakRef<Screen>) {
        loop {
            let (kind, body) = {
                let mut p = self.parts.borrow_mut();
                if p.len() < 20 {
                    return;
                }
                let mut h = Bytes(&p, 4);
                let kind = h.u32();
                h.u64();
                let n = h.u32() as usize;
                if n > 16 << 20 {
                    p.clear();
                    return;
                }
                if p.len() < 20 + n {
                    return;
                }
                let m: Vec<u8> = p.drain(..20 + n).collect();
                (kind, m[20..].to_vec())
            };
            let mut b = Bytes(&body, 0);
            let which = b.u32() & 0xff;
            match kind {
                // text was copied there: ask for it (1 is text)
                7 if which == 0 && body[4.min(body.len())..].chunks_exact(4).any(|t| t == 1u32.to_le_bytes()) => self.tell_agent(8, &[0, 0, 0, 0, 1, 0, 0, 0]),
                // and the other way around
                8 if which == 0 => {
                    let t = self.text.borrow().clone().unwrap_or_default();
                    let mut m = vec![0, 0, 0, 0, 1, 0, 0, 0];
                    m.extend(t.as_bytes());
                    self.tell_agent(4, &m);
                }
                4 if which == 0 && b.u32() == 1 => if let Some(s) = screen.upgrade() {
                    let t = String::from_utf8_lossy(&body[8..]).trim_end_matches('\0').replace("\r\n", "\n");
                    self.text.replace(Some(t.clone()));
                    s.take_text(t);
                },
                _ => {}
            }
        }
    }

    // ---- the picture

    async fn run_display(self: &Rc<Self>, screen: &glib::WeakRef<Screen>) -> Result<(), String> {
        // pictures as they are; those of the graphics card only on this computer
        let near = self.door.passes_descriptors();
        let c = self.channel(DISPLAY, 1 << 6 | if near { 1 << 7 | 1 << 15 } else { 0 }).await?;
        self.display.replace(Some(c.clone()));
        c.send(101, &[1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
        c.send(103, &[1]);
        let mut palettes = false;
        loop {
            let (kind, b) = c.next().await?;
            let s = screen.upgrade().ok_or("gone")?;
            let mut r = Bytes(&b, 0);
            match kind {
                // the whole screen, anew; others are for drawing aside
                314 => {
                    let (id, w, h) = (r.u32(), r.u32(), r.u32());
                    if id == 0 && w <= 16384 && h <= 16384 {
                        self.size.set((w, h));
                        s.draw(Some((w as usize, h as usize)), |_| None);
                    }
                }
                302 | 304 | 306 | 307 | 104 => {
                    let surface = r.u32();
                    let all = r.rect();
                    let clips = if r.u8() == 1 {
                        let n = r.u32().min(4096);
                        (0..n).filter_map(|_| r.rect().both(all)).collect()
                    } else { vec![all] };
                    if surface != 0 {
                        continue;
                    }
                    let ok = match kind {
                        304 => {
                            let at = r.u32() as usize;
                            picture(&s, &b, at, r.rect(), all, &clips)
                        }
                        104 => {
                            let (x, y) = (r.u32() as i32, r.u32() as i32);
                            clips.iter().for_each(|c| s.draw(None, |f| {
                                let from = (usize::try_from(x + c.x - all.x).ok()?, usize::try_from(y + c.y - all.y).ok()?);
                                f.copy(from, (usize::try_from(c.x).ok()?, usize::try_from(c.y).ok()?), (c.x2 - c.x) as usize, (c.y2 - c.y) as usize).then_some((c.y as usize, (c.y2 - c.y) as usize))
                            }));
                            true
                        }
                        _ => {
                            let color = match kind {
                                306 => Some(0),
                                307 => Some(0xffffff),
                                // one colour, not a pattern
                                _ => (r.u8() == 1).then(|| r.u32()),
                            };
                            if let Some(c) = color {
                                clips.iter().for_each(|r| fill(&s, *r, c));
                            }
                            color.is_some()
                        }
                    };
                    if !ok && !palettes {
                        palettes = true;
                        glib::g_warning!("virtuals", "this machine draws in a way that is not shown completely; the video card VirtIO is");
                    }
                }
                // on the graphics card
                320 | 323 => {
                    let shared = if kind == 320 {
                        let mut r = Bytes(&b, b.len().saturating_sub(20));
                        let (w, h, stride, fourcc, flags) = (r.u32(), r.u32(), r.u32(), r.u32(), r.u32());
                        (w, h, vec![(0, stride)], fourcc, 0x00ff_ffff_ffff_ffff, flags)
                    } else {
                        let (w, h, fourcc, flags, n, modifier) = (r.u32(), r.u32(), r.u32(), r.u32(), r.u8() as usize, r.u64());
                        let one = b.len().saturating_sub(25) / n.clamp(1, 4);
                        (w, h, (0..n.min(4)).map(|i| {
                            let mut p = Bytes(&b, 25 + i * one + one.saturating_sub(8));
                            (p.u32(), p.u32())
                        }).collect(), fourcc, modifier, flags)
                    };
                    let (w, h, planes, fourcc, modifier, flags) = shared;
                    if w == 0 || h == 0 || planes.is_empty() {
                        continue;
                    }
                    let fds = c.descriptors().await?;
                    if fds.len() == planes.len() {
                        self.size.set((w, h));
                        s.on_card(Shared { planes: fds.into_iter().zip(planes).map(|(f, (o, st))| (f, o, st)).collect(), width: w, height: h, part: (0, 0, w, h), fourcc, modifier, top_first: flags & 1 != 0 });
                    }
                }
                321 => {
                    s.redraw();
                    c.send(104, &[]);
                }
                _ => {}
            }
        }
    }

    async fn run_inputs(self: &Rc<Self>) -> Result<(), String> {
        let c = self.channel(INPUTS, 0).await?;
        self.inputs.replace(Some(c.clone()));
        loop {
            c.next().await?;
        }
    }

    async fn run_cursor(self: &Rc<Self>, screen: &glib::WeakRef<Screen>) -> Result<(), String> {
        let c = self.channel(CURSOR, 0).await?;
        let mut known: HashMap<u64, (i32, i32, (i32, i32), Vec<u8>)> = HashMap::new();
        loop {
            let (kind, b) = c.next().await?;
            let s = screen.upgrade().ok_or("gone")?;
            let mut r = Bytes(&b, 4);
            match kind {
                101 | 103 => {
                    if kind == 101 {
                        r.u32();
                    }
                    let (visible, flags) = (r.u8(), r.u16());
                    if flags & 1 == 0 {
                        let (id, kind) = (r.u64(), r.u8());
                        let (w, h, x, y) = (r.u16() as i32, r.u16() as i32, r.u16() as i32, r.u16() as i32);
                        let p = if flags & 4 != 0 { known.get(&id).cloned() } else {
                            // (others are of systems from before 2000)
                            (kind == 0).then(|| (w, h, (x, y), b.get(r.1..).unwrap_or(&[]).to_vec()))
                        };
                        if let Some(p) = p {
                            s.pointer_picture(p.0, p.1, p.2, &p.3);
                            if flags & 2 != 0 && known.len() < 1000 {
                                known.insert(id, p);
                            }
                        }
                    }
                    if visible == 0 {
                        s.set_cursor_from_name(Some("none"));
                    }
                }
                105 => s.set_cursor_from_name(Some("none")),
                102 => s.set_cursor(None),
                107 => drop(known.remove(&Bytes(&b, 0).u64())),
                108 => known.clear(),
                _ => {}
            }
        }
    }

    /// What the machine plays. Without the packed formats it comes as it is.
    async fn run_playback(self: &Rc<Self>) -> Result<(), String> {
        let c = self.channel(PLAYBACK, 1 << 1).await?;
        if self.closed.get() {
            return Ok(());
        }
        self.playback.replace(Some(c.clone()));
        let mut sound: Option<Sound> = None;
        let (mut volume, mut muted, mut plain) = (vec![], false, true);
        loop {
            let (kind, b) = c.next().await?;
            let mut r = Bytes(&b, 0);
            match kind {
                101 if plain => if let Some(s) = &mut sound {
                    s.play(b.get(4..).unwrap_or(&[]));
                },
                102 => {
                    r.u32();
                    plain = r.u16() == 1;
                }
                103 => {
                    let (channels, format, rate) = (r.u32(), r.u16(), r.u32());
                    sound = if format == 1 { Sound::start(rate, channels, "Virtuals").map_err(|e| glib::g_warning!("virtuals", "no sound: {e}")).ok() } else { None };
                    if let Some(s) = &mut sound {
                        s.set_volume(volume.clone());
                        s.mute(muted);
                    }
                }
                104 => sound = None,
                105 => {
                    let n = r.u8().min(8);
                    volume = (0..n).map(|_| r.u16()).collect();
                    if let Some(s) = &mut sound {
                        s.set_volume(volume.clone());
                    }
                }
                106 => {
                    muted = r.u8() != 0;
                    if let Some(s) = &mut sound {
                        s.mute(muted);
                    }
                }
                _ => {}
            }
        }
    }

    fn input(&self, kind: u16, body: &[u8]) {
        if let Some(c) = &*self.inputs.borrow() {
            c.send(kind, body);
        }
    }
}

/// `from` of the image at `at` onto `to`, only where it may.
fn picture(s: &Screen, b: &[u8], at: usize, from: Rect, to: Rect, clips: &[Rect]) -> bool {
    if at == 0 || at >= b.len() {
        return false;
    }
    let mut r = Bytes(b, at + 8);
    let kind = r.u8();
    r.take(9);
    // (any other is packed, which we asked not to do)
    if kind != 0 {
        return false;
    }
    let (format, flags, w, h, stride) = (r.u8(), r.u8(), r.u32() as usize, r.u32() as usize, r.u32() as usize);
    r.take(if flags & 2 != 0 { 8 } else { 4 });
    let (bytes, format) = match format {
        8 | 9 => (4, 0x2002_0888),
        7 => (3, 0x1802_0888),
        6 => (2, 0x1002_0555),
        _ => return false,
    };
    let Some(data) = stride.checked_mul(h).and_then(|n| b.get(r.1..r.1.checked_add(n)?)) else { return false };
    // the same size on both sides: scaling is for very old drivers
    if from.x < 0 || from.y < 0 || from.x2 - from.x != to.x2 - to.x || from.y2 - from.y != to.y2 - to.y || from.x2 as usize > w || from.y2 as usize > h || stride < w * bytes {
        return false;
    }
    for c in clips {
        let (x, y) = ((from.x + c.x - to.x) as usize, (from.y + c.y - to.y) as usize);
        let (cw, ch) = (c.x2 - c.x, c.y2 - c.y);
        s.draw(None, |f| {
            let ok = if flags & 4 != 0 { f.put(c.x, c.y, cw, ch, stride as u32, format, &data[y * stride + x * bytes..]) } else {
                // the last row first
                (0..ch).all(|i| f.put(c.x, c.y + i, cw, 1, stride as u32, format, &data[(h - 1 - y - i as usize) * stride + x * bytes..]))
            };
            ok.then_some((c.y as usize, ch as usize))
        });
    }
    true
}

fn fill(s: &Screen, r: Rect, color: u32) {
    s.draw(None, |f| {
        let r = r.both(Rect { x: 0, y: 0, x2: f.width as i32, y2: f.height as i32 })?;
        let (w, h) = (r.x2 - r.x, r.y2 - r.y);
        let row: Vec<u8> = color.to_le_bytes().repeat(w as usize);
        (r.y..r.y2).all(|y| f.put(r.x, y, w, 1, w as u32 * 4, 0x2002_0888, &row)).then_some((r.y as usize, h as usize))
    });
}

/// As a PC keyboard sends it: some keys have a byte before.
fn scancode(q: u32, down: bool) -> u32 {
    let k = q & 0x7f | if down { 0 } else { 0x80 };
    if q & 0x80 != 0 { 0xe0 | k << 8 } else { k }
}

impl Elsewhere for Rc<Spice> {
    fn run(&self, screen: &Screen) {
        let weak = screen.downgrade();
        for part in [MAIN, DISPLAY, INPUTS, CURSOR, PLAYBACK] {
            let (s, w) = (self.clone(), weak.clone());
            glib::spawn_future_local(async move {
                let r = match part {
                    MAIN => s.run_main(&w).await,
                    DISPLAY => s.run_display(&w).await,
                    INPUTS => s.run_inputs().await,
                    PLAYBACK => s.run_playback().await,
                    _ => s.run_cursor(&w).await,
                };
                // (without a pointer, keys or sound it can still be looked at)
                if let (Err(e), true) = (r, matches!(part, MAIN | DISPLAY)) {
                    s.end(&e);
                }
            });
        }
    }

    fn on_end(&self, f: Box<dyn Fn(&str)>) {
        self.on_end.replace(Some(f));
    }

    fn close(&self) {
        self.closed.set(true);
        // the last releases still have to arrive, and the machine reads no
        // more of them once the main channel is gone
        let (inputs, main) = (self.inputs.take(), self.main.clone());
        self.shut_pictures();
        glib::spawn_future_local(async move {
            if let Some(i) = inputs {
                i.sent().await;
                glib::timeout_future(std::time::Duration::from_millis(100)).await;
                let _ = i.stream.socket().shutdown(true, true);
            }
            let _ = main.stream.socket().shutdown(true, true);
        });
    }

    fn key(&self, q: u32, _: gdk::Key, down: bool) {
        self.input(if down { 101 } else { 102 }, &scancode(q, down).to_le_bytes());
    }

    fn button(&self, b: u32, down: bool) {
        // 5 and 6 are back and forward
        if b > 6 {
            return;
        }
        let now = self.buttons.get();
        self.buttons.set(if down { now | 1 << b } else { now & !(1 << b) });
        let mut m = vec![b as u8 + 1];
        m.extend(self.buttons.get().to_le_bytes());
        self.input(if down { 113 } else { 114 }, &m);
    }

    fn pointer(&self, x: u32, y: u32) {
        let (ox, oy) = self.place.replace((x, y));
        let mut m = vec![];
        if self.absolute.get() {
            m.extend(x.to_le_bytes());
            m.extend(y.to_le_bytes());
            m.extend(self.buttons.get().to_le_bytes());
            m.push(0);
            self.input(112, &m);
        } else {
            m.extend((x as i32 - ox as i32).to_le_bytes());
            m.extend((y as i32 - oy as i32).to_le_bytes());
            m.extend(self.buttons.get().to_le_bytes());
            self.input(111, &m);
        }
    }

    fn ask_size(&self, w: u32, h: u32) {
        if self.size.get() == (w, h) {
            return;
        }
        let mut m = vec![];
        for n in [1, 0, h, w, 32, 0, 0] {
            m.extend(n.to_le_bytes());
        }
        self.tell_agent(2, &m);
    }

    fn give_text(&self, t: &str) {
        self.text.replace(Some(t.into()));
        self.tell_agent(7, &[0, 0, 0, 0, 1, 0, 0, 0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        let mut b = Bytes(&[1, 2, 0, 3, 0, 0, 0, 9], 0);
        assert_eq!((b.u8(), b.u16(), b.u32(), b.u32(), b.u8()), (1, 2, 3, 0, 0));
        assert_eq!(Bytes(&[], usize::MAX).u64(), 0);
        let r = Rect { x: 0, y: 0, x2: 10, y2: 10 };
        assert_eq!(r.both(Rect { x: 5, y: -3, x2: 20, y2: 4 }), Some(Rect { x: 5, y: 0, x2: 10, y2: 4 }));
        assert_eq!(r.both(Rect { x: 10, y: 0, x2: 20, y2: 4 }), None);
    }

    #[test]
    fn keys() {
        // A; the arrow up, which has a byte before
        assert_eq!([scancode(30, true), scancode(30, false), scancode(200, true), scancode(200, false)], [0x1e, 0x9e, 0x48e0, 0xc8e0]);
    }
}
