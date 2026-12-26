//! `splash-virtuals-helper`: runs as root through pkexec, after polkit asked.
//! It lends a USB device or a place on a network card to the user who asked,
//! and nothing else.
//!
//! `libvirt` and `sound` are for the user, not for root: they ask libvirt for the
//! screen of a machine, or to pause it and so on, and play sound, away from the
//! app and its libraries.
//!
//! usb BUS DEVICE      the user may open this device until it is unplugged
//! bridge CARD MAC     a card for a machine on CARD; writes its /dev/tapN
//! libvirt URI UUID screen|toggle|shutdown|reset|destroy
//! sound RATE CHANNELS NAME   plays what it reads, 16 bits a sample

use std::path::Path;
use std::process::{exit, Command};

fn fail(why: &str) -> ! {
    eprintln!("{why}");
    exit(1)
}

/// `sbin` is not on every PATH, and that of the caller is not to be trusted.
fn run(name: &str, args: &[&str]) -> bool {
    let p = ["/usr/sbin", "/usr/bin", "/sbin", "/bin"].iter().map(|d| Path::new(d).join(name)).find(|p| p.exists()).unwrap_or_else(|| fail(&format!("{name} is not installed")));
    Command::new(p).args(args).env_clear().status().is_ok_and(|s| s.success())
}

fn read(p: &str) -> String {
    std::fs::read_to_string(p).unwrap_or_default().trim().to_string()
}

/// A name of a network card, as the kernel allows it, that is there.
fn card(n: &str) -> bool {
    !n.is_empty() && n.len() < 16 && !n.starts_with(['.', '-']) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) && Path::new("/sys/class/net").join(n).join("device").exists()
}

fn mac(m: &str) -> bool {
    m.len() == 17 && m.split(':').count() == 6 && m.split(':').all(|p| p.len() == 2 && p.bytes().all(|c| c.is_ascii_hexdigit())) && u8::from_str_radix(&m[..2], 16).is_ok_and(|b| b & 1 == 0)
}

/// libvirt.so is only there when something uses libvirt, so it is opened by name.
fn libvirt(uri: &str, uuid: &str, what: &str) {
    use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
    // never with more rights than the user has
    if rustix::process::geteuid().is_root() && std::env::var_os("PKEXEC_UID").is_some() {
        fail("this is not for root");
    }
    let text = |s: &str| CString::new(s).unwrap_or_else(|_| fail("no such machine"));
    // SAFETY: the functions as libvirt/libvirt-host.h and libvirt-domain.h
    // declare them, the same since 1.2; all pointers live until the end
    unsafe {
        let lib = libloading::Library::new("libvirt.so.0").unwrap_or_else(|_| fail("This machine belongs to libvirt, whose library (libvirt.so.0) is not on this computer"));
        macro_rules! f {
            ($name:literal, $t:ty) => { *lib.get::<$t>($name).unwrap_or_else(|_| fail("this libvirt is too old")) };
        }
        let why = f!(b"virGetLastErrorMessage\0", unsafe extern "C" fn() -> *const c_char);
        let wrong = || -> ! { fail(&CStr::from_ptr(why()).to_string_lossy()) };
        // (it writes its errors itself, too)
        f!(b"virSetErrorFunc\0", unsafe extern "C" fn(*mut c_void, Option<unsafe extern "C" fn(*mut c_void, *mut c_void)>))(std::ptr::null_mut(), Some(quiet));
        let uri = text(uri);
        let c = f!(b"virConnectOpen\0", unsafe extern "C" fn(*const c_char) -> *mut c_void)(uri.as_ptr());
        if c.is_null() {
            wrong();
        }
        let uuid = text(uuid);
        let d = f!(b"virDomainLookupByUUIDString\0", unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void)(c, uuid.as_ptr());
        if d.is_null() {
            wrong();
        }
        type Do = unsafe extern "C" fn(*mut c_void) -> c_int;
        let done = match what {
            "screen" => {
                // 1: libvirt already knows who we are
                let fd = f!(b"virDomainOpenGraphicsFD\0", unsafe extern "C" fn(*mut c_void, c_uint, c_uint) -> c_int)(d, 0, 1);
                if fd >= 0 {
                    use std::os::fd::{BorrowedFd, FromRawFd, OwnedFd};
                    let fd = [OwnedFd::from_raw_fd(fd)];
                    let fds = [BorrowedFd::borrow_raw(std::os::fd::AsRawFd::as_raw_fd(&fd[0]))];
                    let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
                    let mut extra = rustix::net::SendAncillaryBuffer::new(&mut space);
                    extra.push(rustix::net::SendAncillaryMessage::ScmRights(&fds));
                    if rustix::net::sendmsg(BorrowedFd::borrow_raw(0), &[std::io::IoSlice::new(b"@")], &mut extra, rustix::net::SendFlags::empty()).is_err() {
                        fail("nobody takes the connection");
                    }
                }
                fd
            }
            "toggle" => {
                let (mut state, mut reason) = (0, 0);
                f!(b"virDomainGetState\0", unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int, c_uint) -> c_int)(d, &mut state, &mut reason, 0);
                // 3 is paused
                if state == 3 { f!(b"virDomainResume\0", Do)(d) } else { f!(b"virDomainSuspend\0", Do)(d) }
            }
            "shutdown" => f!(b"virDomainShutdown\0", Do)(d),
            "reset" => f!(b"virDomainReset\0", unsafe extern "C" fn(*mut c_void, c_uint) -> c_int)(d, 0),
            "destroy" => f!(b"virDomainDestroy\0", Do)(d),
            _ => fail("screen, toggle, shutdown, reset or destroy"),
        };
        if done < 0 {
            wrong();
        }
    }
}

/// PulseAudio's simplest library; PipeWire answers to it, too.
fn sound(rate: u32, channels: u8, name: &str) {
    use std::ffi::{c_char, c_int, c_void, CString};
    use std::io::Read;
    if rustix::process::geteuid().is_root() && std::env::var_os("PKEXEC_UID").is_some() {
        fail("this is not for root");
    }
    #[repr(C)]
    struct Spec(c_int, u32, u8);
    #[repr(C)]
    struct Buffer(u32, u32, u32, u32, u32);
    type New = unsafe extern "C" fn(*const c_char, *const c_char, c_int, *const c_char, *const c_char, *const Spec, *const c_void, *const Buffer, *mut c_int) -> *mut c_void;
    let name = CString::new(name).unwrap_or_default();
    let frame = 2 * channels as usize;
    // 60 ms: enough for a computer that is busy, not to be noticed otherwise
    let target = rate * frame as u32 * 60 / 1000;
    // SAFETY: as pulse/simple.h declares them, the same since 2006
    unsafe {
        let lib = libloading::Library::new("libpulse-simple.so.0").unwrap_or_else(|_| fail("libpulse-simple.so.0 is not on this computer"));
        let new = lib.get::<New>(b"pa_simple_new\0").unwrap_or_else(|_| fail("no sound"));
        let write = lib.get::<unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int>(b"pa_simple_write\0").unwrap_or_else(|_| fail("no sound"));
        let drain = lib.get::<unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int>(b"pa_simple_drain\0").unwrap_or_else(|_| fail("no sound"));
        // 3: 16 bits, little-endian; 1: playing
        let (spec, buffer) = (Spec(3, rate, channels), Buffer(target * 2, target, u32::MAX, u32::MAX, u32::MAX));
        let mut e = 0;
        let s = new(std::ptr::null(), name.as_ptr(), 1, std::ptr::null(), name.as_ptr(), &spec, std::ptr::null(), &buffer, &mut e);
        if s.is_null() {
            fail(&format!("the mixer of this computer does not answer ({e})"));
        }
        let mut input = std::io::stdin().lock();
        let (mut b, mut have) = ([0u8; 4096], 0);
        while let Ok(n) = input.read(&mut b[have..]) {
            if n == 0 {
                break;
            }
            have += n;
            let whole = have / frame * frame;
            if whole > 0 && write(s, b.as_ptr().cast(), whole, &mut e) < 0 {
                fail(&format!("the mixer went away ({e})"));
            }
            b.copy_within(whole..have, 0);
            have -= whole;
        }
        drain(s, &mut e);
    }
}

unsafe extern "C" fn quiet(_: *mut std::ffi::c_void, _: *mut std::ffi::c_void) {}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if let ["libvirt", uri, uuid, what] = a.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        return libvirt(uri, uuid, what);
    }
    if let ["sound", rate, channels, name] = a.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        let (Ok(r), Ok(c)) = (rate.parse(), channels.parse()) else { fail("no such sound") };
        return sound(r, c, name);
    }
    let uid: u32 = std::env::var("PKEXEC_UID").ok().and_then(|u| u.parse().ok()).unwrap_or_else(|| fail("this is for pkexec"));
    match a.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["usb", bus, device] => {
            let (Ok(b), Ok(d)) = (bus.parse::<u16>(), device.parse::<u16>()) else { fail("no such device") };
            let p = format!("/dev/bus/usb/{b:03}/{d:03}");
            if !Path::new(&p).exists() {
                fail("the device is gone");
            }
            // gone with the device: the next one gets a new file
            if !run("setfacl", &["-m", &format!("u:{uid}:rw"), &p]) {
                fail("the device could not be lent");
            }
        }
        ["bridge", link, address] => {
            if !card(link) || !mac(address) {
                fail("no such network card");
            }
            // the same address again: one that was left over
            let name = format!("vm{}", address.replace(':', "").to_lowercase());
            let old = Path::new("/sys/class/net").join(&name);
            if old.exists() && !run("ip", &["link", "delete", &name]) {
                fail("the network of this machine is still in use");
            }
            let _ = run("modprobe", &["-q", "macvtap"]);
            if !run("ip", &["link", "add", "link", link, "name", &name, "address", address, "type", "macvtap", "mode", "bridge"]) {
                fail("the network card cannot be shared; Wi-Fi often cannot");
            }
            if !run("ip", &["link", "set", &name, "up"]) {
                run("ip", &["link", "delete", &name]);
                fail("the network card cannot be shared; Wi-Fi often cannot");
            }
            let n: u32 = read(&format!("/sys/class/net/{name}/ifindex")).parse().unwrap_or_else(|_| fail("no card"));
            let tap = format!("/dev/tap{n}");
            for _ in 0..50 {
                if Path::new(&tap).exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            if std::os::unix::fs::chown(&tap, Some(uid), None).is_err() {
                run("ip", &["link", "delete", &name]);
                fail("the network card could not be lent");
            }
            println!("{tap}");
        }
        _ => fail("usb BUS DEVICE, or bridge CARD MAC"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_asked() {
        assert!(mac("52:54:00:12:34:56") && !mac("53:54:00:12:34:56") && !mac("52:54:00:12:34:5;") && !mac("52540012345678901"));
        for n in ["", "../x", "-h", "eth0;x", "not-there", "averyveryverylongname"] {
            assert!(!card(n), "{n}");
        }
    }
}
