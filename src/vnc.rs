//! The screen of a machine elsewhere: a client for VNC (RFC 6143), with what
//! QEMU adds to it (keys by their place, another screen size). VNC does not
//! hide anything on the way, so other computers are best reached through SSH.

use crate::display::{Elsewhere, Screen};
use des::cipher::{BlockEncrypt, KeyInit};
use flate2::{Decompress, FlushDecompress};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Debug, PartialEq)]
pub enum Wrong {
    /// it wants one, or this is not it
    Password,
    Other(String),
}

impl From<String> for Wrong {
    fn from(s: String) -> Wrong {
        Wrong::Other(s)
    }
}

const RAW: i32 = 0;
const COPY: i32 = 1;
const ZLIB: i32 = 6;
const SIZE: i32 = -223;
const CURSOR: i32 = -239;
const KEYS: i32 = -258;
const BIG_SIZE: i32 = -308;

pub struct Vnc {
    stream: gio::IOStream,
    /// what came with looking who answers
    ahead: RefCell<Vec<u8>>,
    pub name: String,
    size: Cell<(u16, u16)>,
    out: RefCell<Vec<u8>>,
    writing: Rc<Cell<bool>>,
    buttons: Cell<u8>,
    place: Cell<(u16, u16)>,
    by_place: Cell<bool>,
    /// the number of the screen, when the server lets us change its size
    screen: Cell<Option<u32>>,
    closed: Cell<bool>,
    on_end: RefCell<Option<Box<dyn Fn(&str)>>>,
}

pub async fn read_from(stream: &gio::IOStream, ahead: &RefCell<Vec<u8>>, n: usize) -> Result<Vec<u8>, String> {
    let mut all = {
        let mut a = ahead.borrow_mut();
        let m = a.len().min(n);
        a.drain(..m).collect::<Vec<u8>>()
    };
    if all.len() < n {
        let missing = n - all.len();
        let (b, got, e) = stream.input_stream().read_all_future(vec![0u8; missing], glib::Priority::DEFAULT).await.map_err(|(_, e)| e.to_string())?;
        if got < missing {
            return Err(e.map_or("The connection ended".into(), |e| e.to_string()));
        }
        all.extend(b);
    }
    Ok(all)
}

pub async fn write_to(stream: &gio::IOStream, b: Vec<u8>) -> Result<(), String> {
    stream.output_stream().write_all_future(b, glib::Priority::DEFAULT).await.map(drop).map_err(|(_, e)| e.to_string())
}

/// What the server gets for its question: the question, locked with the password.
fn answer(password: &str, question: &[u8]) -> Vec<u8> {
    let mut key = [0u8; 8];
    // (VNC reads the bits of the key from the other side)
    key.iter_mut().zip(password.bytes()).for_each(|(k, b)| *k = b.reverse_bits());
    let des = des::Des::new(&key.into());
    question.chunks_exact(8).flat_map(|c| {
        let mut b = *des::cipher::Block::<des::Des>::from_slice(c);
        des.encrypt_block(&mut b);
        b.to_vec()
    }).collect()
}

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

impl Vnc {
    /// `ahead`: bytes of the server that were read already.
    pub async fn connect(stream: gio::IOStream, ahead: Vec<u8>, password: Option<&str>) -> Result<Rc<Vnc>, Wrong> {
        let ahead = RefCell::new(ahead);
        let read = |n| read_from(&stream, &ahead, n);
        let hello = read(12).await?;
        let version: u32 = std::str::from_utf8(&hello).ok().and_then(|h| h.strip_prefix("RFB 003.")).and_then(|v| v.trim().parse().ok()).ok_or("That is not a VNC server".to_string())?;
        let version = if version >= 8 { 8 } else if version == 7 { 7 } else { 3 };
        write_to(&stream, format!("RFB 003.00{version}\n").into_bytes()).await?;
        let reason = || async {
            let n = be32(&read(4).await?, 0).min(4096) as usize;
            Ok::<_, String>(String::from_utf8_lossy(&read(n).await?).into_owned())
        };
        let kinds = if version == 3 { vec![be32(&read(4).await?, 0) as u8] } else {
            let n = read(1).await?[0] as usize;
            read(n).await?
        };
        if kinds.is_empty() || kinds == [0] {
            return Err(Wrong::Other(reason().await?));
        }
        let kind = [1, 2].into_iter().find(|k| kinds.contains(k)).ok_or("This server wants a kind of sign-in Virtuals does not have. Let it listen without one on its own computer only, and reach it through SSH".to_string())?;
        if kind == 2 && password.is_none() {
            return Err(Wrong::Password);
        }
        if version > 3 {
            write_to(&stream, vec![kind]).await?;
        }
        if kind == 2 {
            let question = read(16).await?;
            write_to(&stream, answer(password.unwrap_or(""), &question)).await?;
        }
        if (kind == 2 || version == 8) && be32(&read(4).await?, 0) != 0 {
            return Err(if kind == 2 { Wrong::Password } else { Wrong::Other(reason().await?) });
        }
        // others may look too
        write_to(&stream, vec![1]).await?;
        let init = read(24).await?;
        let name = read(be32(&init, 20).min(4096) as usize).await?;
        let v = Rc::new(Vnc {
            name: String::from_utf8_lossy(&name).into_owned(), size: Cell::new((be16(&init, 0), be16(&init, 2))), ahead: RefCell::new(ahead.take()), out: RefCell::default(), writing: Rc::default(),
            buttons: Cell::new(0), place: Cell::new((0, 0)), by_place: Cell::new(false), screen: Cell::new(None), closed: Cell::new(false), on_end: RefCell::default(), stream: stream.clone(),
        });
        // 4 bytes a pixel, blue first, as GTK takes it
        v.send(&[0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
        // on this computer packing only costs time
        let near = stream.downcast_ref::<gio::SocketConnection>().and_then(|c| c.remote_address().ok()).is_none_or(|a| match a.downcast_ref::<gio::InetSocketAddress>() {
            Some(a) => a.address().is_loopback(),
            None => true,
        });
        let kinds = if near { [COPY, RAW, ZLIB] } else { [COPY, ZLIB, RAW] };
        let kinds: Vec<i32> = kinds.into_iter().chain([CURSOR, SIZE, BIG_SIZE, KEYS]).collect();
        let mut m = vec![2, 0];
        m.extend((kinds.len() as u16).to_be_bytes());
        kinds.iter().for_each(|k| m.extend(k.to_be_bytes()));
        v.send(&m);
        Ok(v)
    }

    /// In the order they came, one after the other.
    fn send(self: &Rc<Self>, b: &[u8]) {
        self.out.borrow_mut().extend(b);
        if self.closed.get() || self.writing.replace(true) {
            return;
        }
        let v = self.clone();
        glib::spawn_future_local(async move {
            loop {
                let b = v.out.take();
                if b.is_empty() || write_to(&v.stream, b).await.is_err() {
                    break;
                }
            }
            v.writing.set(false);
        });
    }

    async fn read(&self, n: usize) -> Result<Vec<u8>, String> {
        read_from(&self.stream, &self.ahead, n).await
    }

    fn ask(self: &Rc<Self>, only_changes: bool) {
        let (w, h) = self.size.get();
        let mut m = vec![3, only_changes as u8, 0, 0, 0, 0];
        m.extend(w.to_be_bytes());
        m.extend(h.to_be_bytes());
        self.send(&m);
    }

    async fn message(self: &Rc<Self>, screen: &glib::WeakRef<Screen>, unpack: &mut Decompress) -> Result<(), String> {
        let gone = || "The connection ended".to_string();
        match self.read(1).await?[0] {
            0 => {
                let n = be16(&self.read(3).await?, 1);
                let mut all = false;
                for _ in 0..n {
                    let r = self.read(12).await?;
                    let (x, y, w, h) = (be16(&r, 0) as usize, be16(&r, 2) as usize, be16(&r, 4) as usize, be16(&r, 6) as usize);
                    let bytes = w * h * 4;
                    let wrong = || "The server sent a picture that does not fit".to_string();
                    match be32(&r, 8) as i32 {
                        RAW | ZLIB if bytes > 1 << 28 => return Err(wrong()),
                        kind @ (RAW | ZLIB) => {
                            let d = if kind == RAW { self.read(bytes).await? } else {
                                let n = be32(&self.read(4).await?, 0) as usize;
                                if n > 1 << 28 {
                                    return Err(wrong());
                                }
                                unzip(unpack, &self.read(n).await?, bytes).ok_or_else(wrong)?
                            };
                            let mut ok = true;
                            screen.upgrade().ok_or_else(gone)?.draw(None, |f| {
                                ok = f.put(x as i32, y as i32, w as i32, h as i32, w as u32 * 4, 0x2002_0888, &d);
                                Some((y, h))
                            });
                            if !ok {
                                return Err(wrong());
                            }
                        }
                        COPY => {
                            let p = self.read(4).await?;
                            screen.upgrade().ok_or_else(gone)?.draw(None, |f| f.copy((be16(&p, 0) as usize, be16(&p, 2) as usize), (x, y), w, h).then_some((y, h)));
                        }
                        CURSOR => {
                            if w > 512 || h > 512 {
                                return Err(wrong());
                            }
                            let mut d = self.read(bytes).await?;
                            let row = w.div_ceil(8);
                            let mask = self.read(row * h).await?;
                            d.chunks_exact_mut(4).enumerate().for_each(|(i, p)| {
                                let on = mask[i / w * row + i % w / 8] >> (7 - i % w % 8) & 1 == 1;
                                if on { p[3] = 255 } else { p.fill(0) }
                            });
                            screen.upgrade().ok_or_else(gone)?.pointer_picture(w as i32, h as i32, (x as i32, y as i32), &d);
                        }
                        KEYS => self.by_place.set(true),
                        kind @ (SIZE | BIG_SIZE) => {
                            if kind == BIG_SIZE {
                                let n = self.read(4).await?[0] as usize;
                                let s = self.read(n * 16).await?;
                                self.screen.set(Some(if n > 0 { be32(&s, 0) } else { 0 }));
                                // (y: why a size we asked for was refused)
                                if x == 1 && y != 0 {
                                    continue;
                                }
                            }
                            if w == 0 || h == 0 || w > 16384 || h > 16384 {
                                return Err(wrong());
                            }
                            let new = (w as u16, h as u16);
                            if self.size.replace(new) != new {
                                screen.upgrade().ok_or_else(gone)?.draw(Some((w, h)), |_| None);
                                all = true;
                            } else if let Some(s) = screen.upgrade().filter(|_| kind == BIG_SIZE && x == 0) {
                                // the first time: now we know that it can change
                                s.draw_size();
                            }
                        }
                        k => return Err(format!("The server sent something unknown ({k})")),
                    }
                }
                // the next only when this one is shown: a slow line does not fall behind
                self.ask(!all);
            }
            // colours of a palette: not with our format
            1 => {
                let n = be16(&self.read(5).await?, 3) as usize;
                self.read(n * 6).await?;
            }
            2 => screen.upgrade().ok_or_else(gone)?.error_bell(),
            3 => {
                let n = be32(&self.read(7).await?, 3) as i32;
                if n.unsigned_abs() > 16 << 20 {
                    return Err("The server sent too much text".into());
                }
                let t = self.read(n.unsigned_abs() as usize).await?;
                if n > 0 {
                    // (VNC only has the letters of Western Europe)
                    screen.upgrade().ok_or_else(gone)?.take_text(t.into_iter().map(char::from).collect());
                }
            }
            k => return Err(format!("The server said something unknown ({k})")),
        }
        Ok(())
    }

    fn point(self: &Rc<Self>) {
        let (x, y) = self.place.get();
        let mut m = vec![5, self.buttons.get()];
        m.extend(x.to_be_bytes());
        m.extend(y.to_be_bytes());
        self.send(&m);
    }
}

impl Elsewhere for Rc<Vnc> {
    fn run(&self, screen: &Screen) {
        let (v, screen) = (self.clone(), screen.downgrade());
        let (w, h) = v.size.get();
        if let Some(s) = screen.upgrade() {
            s.draw(Some((w as usize, h as usize)), |_| None);
        }
        v.ask(false);
        glib::spawn_future_local(async move {
            let mut unpack = Decompress::new(true);
            let e = loop {
                if let Err(e) = v.message(&screen, &mut unpack).await {
                    break e;
                }
            };
            if !v.closed.replace(true) {
                if let Some(f) = &*v.on_end.borrow() {
                    f(&e);
                }
            }
        });
    }

    fn on_end(&self, f: Box<dyn Fn(&str)>) {
        self.on_end.replace(Some(f));
    }

    fn close(&self) {
        if !self.closed.replace(true) {
            // the last releases still have to be sent
            let (stream, writing) = (self.stream.clone(), self.writing.clone());
            glib::spawn_future_local(async move {
                for _ in 0..100 {
                    if !writing.get() {
                        break;
                    }
                    glib::timeout_future(std::time::Duration::from_millis(5)).await;
                }
                stream.close_async(glib::Priority::DEFAULT, gio::Cancellable::NONE, |_| ());
            });
        }
    }

    fn key(&self, q: u32, sym: gdk::Key, down: bool) {
        use glib::translate::IntoGlib;
        let sym = if sym == gdk::Key::VoidSymbol { 0 } else { sym.into_glib() };
        let mut m = if self.by_place.get() { vec![255, 0, 0, down as u8] } else { vec![4, down as u8, 0, 0] };
        m.extend(sym.to_be_bytes());
        if self.by_place.get() {
            m.extend(q.to_be_bytes());
        } else if sym == 0 {
            return;
        }
        self.send(&m);
    }

    fn button(&self, b: u32, down: bool) {
        let bit = match b {
            0..=4 => 1u8 << b,
            7 | 8 => 1 << (b - 2),
            _ => return,
        };
        let now = self.buttons.get();
        self.buttons.set(if down { now | bit } else { now & !bit });
        self.point();
    }

    fn pointer(&self, x: u32, y: u32) {
        self.place.set((x as u16, y as u16));
        self.point();
    }

    fn ask_size(&self, w: u32, h: u32) {
        let (Some(id), Ok(w), Ok(h)) = (self.screen.get(), u16::try_from(w), u16::try_from(h)) else { return };
        if self.size.get() == (w, h) {
            return;
        }
        let mut m = vec![251, 0];
        m.extend(w.to_be_bytes());
        m.extend(h.to_be_bytes());
        m.extend([1, 0]);
        m.extend(id.to_be_bytes());
        m.extend([0; 4]);
        m.extend(w.to_be_bytes());
        m.extend(h.to_be_bytes());
        m.extend([0; 4]);
        self.send(&m);
    }

    fn give_text(&self, t: &str) {
        let t: Vec<u8> = t.chars().map(|c| u8::try_from(c as u32).unwrap_or(b'?')).collect();
        let mut m = vec![6, 0, 0, 0];
        m.extend((t.len() as u32).to_be_bytes());
        m.extend(t);
        self.send(&m);
    }
}

/// The next `n` bytes of a stream that goes on over all pictures.
fn unzip(z: &mut Decompress, from: &[u8], n: usize) -> Option<Vec<u8>> {
    let mut to = Vec::with_capacity(n);
    let start = z.total_in();
    loop {
        let used = (z.total_in() - start) as usize;
        let had = to.len();
        z.decompress_vec(&from[used..], &mut to, FlushDecompress::Sync).ok()?;
        if to.len() == n {
            return Some(to);
        }
        if to.len() == had && (z.total_in() - start) as usize == used {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords() {
        // from the source of a VNC server
        assert_eq!(answer("password", &[0; 16]).len(), 16);
        let des = des::Des::new(&[0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef].into());
        let mut b = des::cipher::Block::<des::Des>::clone_from_slice(b"Now is t");
        des.encrypt_block(&mut b);
        assert_eq!(b[..], [0x3f, 0xa4, 0x0e, 0x8a, 0x98, 0x4d, 0x48, 0x15]);
        assert_eq!(answer("12345678", b"ABCDEFGHABCDEFGH")[..8], answer("12345678, and more", b"ABCDEFGH")[..]);
    }

    #[test]
    fn one_stream() {
        let mut c = flate2::Compress::new(flate2::Compression::fast(), true);
        let mut z = Decompress::new(true);
        for i in 1..4u8 {
            let d = vec![i; 5000 * i as usize];
            let mut p = Vec::with_capacity(9000);
            c.compress_vec(&d, &mut p, flate2::FlushCompress::Sync).unwrap();
            assert_eq!(unzip(&mut z, &p, d.len()).unwrap(), d);
        }
        assert_eq!(unzip(&mut z, &[1, 2, 3], 10), None);
    }
}
