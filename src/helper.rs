//! `splash-virtuals-helper`: runs as root through pkexec, after polkit asked.
//! It lends a USB device or a place on a network card to the user who asked,
//! and nothing else.
//!
//! usb BUS DEVICE      the user may open this device until it is unplugged
//! bridge CARD MAC     a card for a machine on CARD; writes its /dev/tapN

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

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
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
