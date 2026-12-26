//! What this computer has: processors, memory, KVM, USB devices, networks.

use crate::model::Usb;
use std::fs;
use std::path::{Path, PathBuf};

pub fn cpus() -> u32 {
    std::thread::available_parallelism().map_or(1, |n| n.get() as u32)
}

/// MB
pub fn memory() -> u32 {
    meminfo("MemTotal:")
}

pub fn free_memory() -> u32 {
    meminfo("MemAvailable:")
}

fn meminfo(key: &str) -> u32 {
    let s = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    s.lines().find_map(|l| l.strip_prefix(key)).and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok()).map_or(4096, |kb| (kb / 1024) as u32)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kvm {
    Ready,
    /// the processor can do it, the firmware or the kernel does not
    Off,
    /// there, but not for this user
    Denied,
    /// the processor cannot
    Missing,
}

pub fn kvm() -> Kvm {
    // for tests, and to compare
    if std::env::var_os("SPLASH_VIRTUALS_NO_KVM").is_some() {
        return Kvm::Off;
    }
    match fs::OpenOptions::new().read(true).write(true).open("/dev/kvm") {
        Ok(_) => Kvm::Ready,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Kvm::Denied,
        Err(_) => {
            let info = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
            let flags = info.lines().find(|l| l.starts_with("flags")).unwrap_or("");
            if flags.split_whitespace().any(|f| f == "vmx" || f == "svm") { Kvm::Off } else { Kvm::Missing }
        }
    }
}

impl Kvm {
    pub fn words(self) -> Option<&'static str> {
        match self {
            Kvm::Ready => None,
            Kvm::Off => Some("Hardware virtualization is off, machines are very slow. Switch on SVM or VT-x in the firmware settings of this computer"),
            Kvm::Denied => Some("You may not use hardware virtualization (/dev/kvm), machines are very slow"),
            Kvm::Missing => Some("This processor has no hardware virtualization, machines are very slow"),
        }
    }
}

/// The QEMU an AppImage brings, copied out of it: machines go on after the app
/// closed, when the AppImage is not mounted any more, and root (the helper)
/// cannot look into it. Once for every build; older ones go when nothing runs
/// from them.
pub fn unpack(from: &Path, runtime: &Path) -> Result<PathBuf, String> {
    let stamp = text(from.join("stamp"));
    if stamp.is_empty() || !stamp.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err("the QEMU in the AppImage is damaged".into());
    }
    let to = runtime.join(&stamp);
    if !to.exists() {
        let part = runtime.join(format!(".{stamp}.part"));
        let _ = fs::remove_dir_all(&part);
        fs::create_dir_all(runtime).map_err(|e| e.to_string())?;
        let ok = std::process::Command::new("cp").args(["-a", "--"]).arg(from).arg(&part).status().is_ok_and(|s| s.success());
        if !ok {
            let _ = fs::remove_dir_all(&part);
            return Err(format!("QEMU could not be copied to {}", runtime.display()));
        }
        fs::rename(&part, &to).map_err(|e| e.to_string())?;
    }
    let running: Vec<PathBuf> = fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|p| fs::read_link(p.path().join("exe")).ok()).collect();
    for old in fs::read_dir(runtime).into_iter().flatten().flatten().map(|e| e.path()) {
        let real = old.canonicalize().unwrap_or_else(|_| old.clone());
        if old != to && !running.iter().any(|r| r.starts_with(&real)) {
            let _ = fs::remove_dir_all(old);
        }
    }
    Ok(to)
}

/// At the start, before anything asks for a program.
pub fn use_own_qemu() {
    let Some(from) = std::env::var_os("APPDIR").map(|d| Path::new(&d).join("usr/lib/virtuals-qemu")).filter(|d| d.is_dir()) else { return };
    match unpack(&from, &glib::user_data_dir().join("splash-virtuals/runtime")) {
        Ok(d) => std::env::set_var("SPLASH_VIRTUALS_QEMU", d),
        Err(e) => glib::g_warning!("virtuals", "{e}"),
    }
}

/// The part that runs as root.
pub fn helper() -> PathBuf {
    // for tests
    if let Some(p) = std::env::var_os("SPLASH_VIRTUALS_HELPER") {
        return p.into();
    }
    std::env::var_os("SPLASH_VIRTUALS_QEMU").map(|p| Path::new(&p).join("libexec/splash-virtuals-helper")).filter(|p| p.exists()).unwrap_or_else(|| "/usr/libexec/splash-virtuals-helper".into())
}

/// Of virglrenderer: Vulkan is drawn by a process of its own.
pub fn render_server() -> Option<PathBuf> {
    std::env::var_os("SPLASH_VIRTUALS_QEMU").map(|p| Path::new(&p).join("libexec/virgl_render_server")).filter(|p| p.exists())
}

/// What starts this app again, for a desktop file.
pub fn own_command() -> String {
    match std::env::var("APPIMAGE") {
        Ok(p) if p.starts_with('/') => {
            // quoted, then escaped once more, as the format wants it
            let q: String = p.chars().map(|c| match c { '"' | '`' | '$' | '\\' => format!("\\{c}"), '%' => "%%".into(), c => c.to_string() }).collect();
            format!("\"{}\"", q.replace('\\', "\\\\"))
        }
        _ => "splash-virtuals".into(),
    }
}

/// A program: in our own folder of QEMU when there is one, or on the PATH.
pub fn program(name: &str) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("SPLASH_VIRTUALS_QEMU").map(|p| Path::new(&p).join("bin").join(name)).filter(|p| p.exists()) {
        return Some(p);
    }
    glib::find_program_in_path(name)
}

/// The folder with the firmware of QEMU.
pub fn firmware_dir() -> Option<PathBuf> {
    let q = program("qemu-system-x86_64")?;
    let own = q.canonicalize().unwrap_or(q).parent()?.parent()?.join("share/qemu");
    [own, "/usr/share/qemu".into(), "/usr/local/share/qemu".into()].into_iter().find(|d| d.join("edk2-x86_64-code.fd").exists())
}

fn text(p: PathBuf) -> String {
    fs::read_to_string(p).unwrap_or_default().trim().to_string()
}

#[derive(Clone, Debug, PartialEq)]
pub struct UsbDevice {
    pub id: Usb,
    pub bus: u32,
    pub device: u32,
}

pub fn usb_devices() -> Vec<UsbDevice> {
    usb_in(Path::new("/sys/bus/usb/devices"))
}

fn usb_in(dir: &Path) -> Vec<UsbDevice> {
    let mut all: Vec<UsbDevice> = fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| {
        let d = e.path();
        let hex = |f: &str| u16::from_str_radix(&text(d.join(f)), 16).ok();
        // (interfaces have no idVendor, hubs stay here)
        let (vendor, product) = (hex("idVendor")?, hex("idProduct")?);
        if text(d.join("bDeviceClass")) == "09" {
            return None;
        }
        let name = format!("{} {}", text(d.join("manufacturer")), text(d.join("product")));
        let name = if name.trim().is_empty() { format!("USB device {vendor:04x}:{product:04x}") } else { name.trim().to_string() };
        Some(UsbDevice { id: Usb { vendor, product, name }, bus: text(d.join("busnum")).parse().ok()?, device: text(d.join("devnum")).parse().ok()? })
    }).collect();
    all.sort_by_key(|u| (u.bus, u.device));
    all
}

/// The driver of the first graphics card that can draw for a machine.
pub fn gpu() -> Option<String> {
    let mut v: Vec<PathBuf> = fs::read_dir("/sys/class/drm").into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("renderD"))).collect();
    v.sort();
    v.iter().filter(|p| fs::OpenOptions::new().read(true).write(true).open(Path::new("/dev/dri").join(p.file_name().unwrap())).is_ok())
        .find_map(|p| Some(fs::read_link(p.join("device/driver")).ok()?.file_name()?.to_string_lossy().into_owned()))
}

/// Whether 3D is on for new machines. Not in a machine without 3D itself: its
/// "card" is only a screen. NVIDIA's own driver does not share its pictures.
pub fn good_gpu() -> bool {
    matches!(gpu().as_deref(), Some("amdgpu" | "radeon" | "i915" | "xe" | "nouveau"))
}

/// Whether the driver of the card here can be used in a machine.
pub fn native_gpu() -> bool {
    matches!(gpu().as_deref(), Some("amdgpu" | "i915"))
}

/// Real network cards, those a machine can share, with a mark for Wi-Fi.
pub fn cards() -> Vec<(String, bool)> {
    let mut v: Vec<_> = fs::read_dir("/sys/class/net").into_iter().flatten().flatten()
        .filter(|e| e.path().join("device").exists())
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path().join("wireless").exists())).collect();
    v.sort();
    v
}

/// Free room at a place, bytes.
pub fn free_space(p: &Path) -> u64 {
    p.ancestors().find_map(|d| rustix::fs::statvfs(d).ok()).map_or(u64::MAX, |s| s.f_bavail * s.f_frsize)
}

/// Processor time (ticks of 1/100 s) and memory (kB) of a process.
pub fn usage(pid: u32) -> Option<(u64, u64)> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // the name between ( ) may have spaces
    let f: Vec<&str> = stat[stat.rfind(')')? + 2..].split(' ').collect();
    let rss = fs::read_to_string(format!("/proc/{pid}/status")).ok()?.lines().find_map(|l| l.strip_prefix("VmRSS:")).and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())?;
    Some((f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?, rss))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_computer() {
        assert!(cpus() > 0 && memory() > 256 && free_memory() <= memory());
        assert!(usage(std::process::id()).unwrap().1 > 100);
        assert!(free_space(Path::new("/tmp/not/there")) < u64::MAX);
    }

    #[test]
    fn unpacking() {
        let d = std::env::temp_dir().join(format!("virtuals-unpack-{}", std::process::id()));
        let (from, to) = (d.join("from"), d.join("runtime"));
        fs::create_dir_all(from.join("bin")).unwrap();
        fs::write(from.join("bin/x"), "1").unwrap();
        assert!(unpack(&from, &to).is_err());
        fs::write(from.join("stamp"), "aa1\n").unwrap();
        assert_eq!(fs::read_to_string(unpack(&from, &to).unwrap().join("bin/x")).unwrap(), "1");
        // a program that runs from the old one keeps it
        fs::copy("/usr/bin/sleep", to.join("aa1/bin/sleep")).unwrap();
        let mut p = std::process::Command::new(to.join("aa1/bin/sleep")).arg("60").spawn().unwrap();
        fs::write(from.join("stamp"), "bb2").unwrap();
        unpack(&from, &to).unwrap();
        assert_eq!(fs::read_dir(&to).unwrap().count(), 2);
        p.kill().unwrap();
        p.wait().unwrap();
        unpack(&from, &to).unwrap();
        assert_eq!(fs::read_dir(&to).unwrap().count(), 1);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn usb() {
        let d = std::env::temp_dir().join(format!("virtuals-usb-{}", std::process::id()));
        for (n, class) in [("1-1", "00"), ("usb1", "09")] {
            fs::create_dir_all(d.join(n)).unwrap();
            for (f, v) in [("idVendor", "046d"), ("idProduct", "c52b"), ("bDeviceClass", class), ("product", "Receiver"), ("busnum", "1"), ("devnum", "3")] {
                fs::write(d.join(n).join(f), format!("{v}\n")).unwrap();
            }
        }
        fs::create_dir_all(d.join("1-1:1.0")).unwrap();
        let u = usb_in(&d);
        fs::remove_dir_all(&d).unwrap();
        assert_eq!(u, vec![UsbDevice { id: Usb { vendor: 0x46d, product: 0xc52b, name: "Receiver".into() }, bus: 1, device: 3 }]);
    }
}
