//! The command line of QEMU for a machine.

use crate::model::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Where the pieces of a machine are, and what this computer can do.
pub struct Place {
    pub dir: PathBuf,
    /// sockets, only while it runs
    pub run: PathBuf,
    pub firmware: PathBuf,
    pub kvm: bool,
    pub smbd: bool,
    /// open tap devices of bridged networks: number of the card, descriptor
    pub taps: Vec<(usize, i32)>,
    /// bus and device of what is plugged in
    pub usb: Vec<(u32, u32)>,
    /// wait before the first instruction: a saved state is loaded first
    pub hold: bool,
    /// a card whose own driver can go into the machine
    pub native: bool,
}

pub const SAVED: &str = "saved-state";

/// In the options of QEMU a comma ends the value, two are one.
fn esc(s: impl AsRef<std::ffi::OsStr>) -> String {
    s.as_ref().to_string_lossy().replace(',', ",,")
}

pub fn drive_path(dir: &Path, d: &Drive) -> PathBuf {
    dir.join(&d.file)
}

/// The format by its content: a raw file is never guessed by QEMU itself, a
/// system in it could pretend to be another format and read our files.
pub fn format(p: &Path) -> &'static str {
    use std::io::Read;
    let mut b = [0u8; 80];
    let n = std::fs::File::open(p).and_then(|mut f| f.read(&mut b)).unwrap_or(0);
    let b = &b[..n];
    if b.starts_with(b"QFI\xfb") { "qcow2" }
    else if b.starts_with(b"KDMV") || b.starts_with(b"# Disk DescriptorFile") { "vmdk" }
    else if b.starts_with(b"vhdxfile") { "vhdx" }
    else if b.starts_with(b"conectix") { "vpc" }
    else if b.get(64..68) == Some(&[0x7f, 0x10, 0xda, 0xbe]) { "vdi" }
    else { "raw" }
}

pub fn blockdev(dir: &Path, i: usize, d: &Drive) -> Value {
    let p = drive_path(dir, d);
    let format = format(&p);
    let ro = d.read_only || d.cdrom;
    let mut file = json!({"driver": "file", "filename": p, "read-only": ro, "cache": {"direct": d.cache == Cache::None, "no-flush": d.cache == Cache::Unsafe}});
    // a real disk or DVD drive
    if std::fs::metadata(&p).is_ok_and(|m| std::os::unix::fs::FileTypeExt::is_block_device(&m.file_type())) {
        file["driver"] = json!("host_device");
    }
    let mut v = json!({"node-name": format!("drive{i}"), "driver": format, "read-only": ro, "file": file,
        "cache": {"direct": d.cache == Cache::None, "no-flush": d.cache == Cache::Unsafe}});
    if !ro {
        // what the system deletes becomes free here
        v["discard"] = json!("unmap");
        v["detect-zeroes"] = json!("unmap");
    }
    v
}

pub fn command(m: &Machine, at: &Place) -> Vec<String> {
    let mut a: Vec<String> = vec![];
    let mut arg = |k: &str, v: String| {
        a.push(format!("-{k}"));
        a.push(v);
    };
    let q35 = m.chipset == Chipset::Q35;
    let windows = m.system == System::Windows;
    let uefi = m.firmware == Firmware::Uefi;
    let secure = uefi && q35 && m.secure_boot;

    arg("name", format!("guest={},debug-threads=on", esc(&m.name)));
    arg("uuid", m.id.clone());
    let gl = m.gl && m.video == Video::Virtio;
    // memory of the card in the machine: OpenGL 4.6, Vulkan and native drivers
    let shares = gl && at.kvm && q35;
    let mut machine = format!("{},vmport=off,hpet=off", if q35 { "q35" } else { "pc" });
    if secure {
        machine += ",smm=on";
    }
    if uefi {
        machine += ",pflash0=code,pflash1=vars";
    }
    if gl {
        machine += ",memory-backend=ram";
    }
    arg("machine", machine);
    arg("accel", if at.kvm { "kvm" } else { "tcg,thread=multi" }.into());

    let mut cpu = match (m.cpu.as_str(), at.kvm) {
        ("", true) => "host".to_string(),
        ("", false) => "max".into(),
        (c, _) => esc(c),
    };
    if at.kvm {
        if !m.nested {
            // both names; the other one is not there
            cpu += if cfg!(target_arch = "x86_64") && has_flag("svm") { ",svm=off" } else { ",vmx=off" };
        }
        if windows {
            // Windows asks its host for these instead of trying hardware
            cpu += ",hv_relaxed,hv_vapic,hv_spinlocks=0x1fff,hv_vpindex,hv_runtime,hv_synic,hv_stimer,hv_time,hv_frequencies,hv_reset,hv_tlbflush,hv_ipi";
        }
    } else {
        // pointer authentication and the like cost much and bring nothing
        cpu += ",la57=off";
    }
    arg("cpu", cpu);
    let (s, t) = (m.sockets.max(1), m.threads.max(1));
    arg("smp", format!("cpus={},sockets={s},cores={},threads={t}", m.cpus, (m.cpus / (s * t)).max(1)));
    if gl {
        // pictures of the system go to the graphics card without copying
        arg("object", format!("memory-backend-memfd,id=ram,size={}M,share=on", m.memory));
    }
    arg("m", format!("size={}M", m.memory));

    arg("nodefaults", String::new());
    arg("no-user-config", String::new());
    if uefi {
        let code = at.firmware.join(if secure { "edk2-x86_64-secure-code.fd" } else { "edk2-x86_64-code.fd" });
        arg("blockdev", json!({"node-name": "code", "driver": "raw", "read-only": true, "file": {"driver": "file", "filename": code}}).to_string());
        arg("blockdev", json!({"node-name": "vars", "driver": "qcow2", "file": {"driver": "file", "filename": at.dir.join("firmware.qcow2")}}).to_string());
        if secure {
            arg("global", "driver=cfi.pflash01,property=secure,value=on".into());
        }
        if q35 {
            // sleeping to memory does not come back with this firmware
            arg("global", "ICH9-LPC.disable_s3=1".into());
        }
    }
    arg("rtc", if m.local_time { "base=localtime,driftfix=slew" } else { "base=utc" }.into());
    if at.kvm {
        arg("global", "kvm-pit.lost_tick_policy=delay".into());
    }

    // ---- drives
    let virt = |d: &str| json!({"driver": d});
    let mut dev = vec![];
    let order = boot_order(m);
    if q35 {
        // places to plug something in later
        for i in 0..6 {
            dev.push(json!({"driver": "pcie-root-port", "id": format!("port{i}"), "chassis": i + 1, "bus": "pcie.0"}));
        }
    } else if m.drives.iter().any(|d| d.bus == Bus::Sata) {
        dev.push(json!({"driver": "ahci", "id": "ahci"}));
    }
    dev.push(json!({"driver": "qemu-xhci", "id": "usb", "p2": 10, "p3": 6}));
    if m.drives.iter().any(|d| d.bus == Bus::Scsi) {
        dev.push(json!({"driver": "virtio-scsi-pci", "id": "scsi"}));
    }
    let mut sata = 0;
    for (i, d) in m.drives.iter().enumerate() {
        let empty = d.file.as_os_str().is_empty();
        if !empty {
            arg("blockdev", blockdev(&at.dir, i, d).to_string());
        }
        let mut v = match (d.bus, d.cdrom) {
            (Bus::Virtio, false) => virt("virtio-blk-pci"),
            (Bus::Nvme, false) => json!({"driver": "nvme", "serial": format!("virtuals{i}")}),
            (Bus::Scsi, false) => json!({"driver": "scsi-hd", "bus": "scsi.0"}),
            (Bus::Scsi, true) => json!({"driver": "scsi-cd", "bus": "scsi.0"}),
            (Bus::Usb, _) => json!({"driver": "usb-storage", "bus": "usb.0", "removable": true}),
            (_, cd) => {
                sata += 1;
                json!({"driver": if cd { "ide-cd" } else { "ide-hd" }, "bus": format!("{}.{}", if q35 { "ide" } else { "ahci" }, sata - 1)})
            }
        };
        v["id"] = json!(format!("disk{i}"));
        if !empty {
            v["drive"] = json!(format!("drive{i}"));
        }
        v["bootindex"] = json!(order.iter().position(|o| *o == i).unwrap_or(0) + 1);
        dev.push(v);
    }

    // ---- network
    for (i, n) in m.nics.iter().enumerate() {
        let id = format!("net{i}");
        match n.net {
            Net::Nat | Net::Host => {
                let mut v = format!("user,id={id}");
                if n.net == Net::Host {
                    v += ",restrict=on";
                }
                for f in &n.forwards {
                    v += &format!(",hostfwd={}:{}:{}-:{}", if f.udp { "udp" } else { "tcp" }, if f.open { "" } else { "127.0.0.1" }, f.host, f.guest);
                }
                // Windows sees the shared folder as \\10.0.2.4\qemu
                if let Some(s) = m.share.as_ref().filter(|s| windows && at.smbd && i == 0 && !s.to_string_lossy().contains([',', '"', '\n'])) {
                    v += &format!(",smb={}", s.display());
                }
                arg("netdev", v);
            }
            Net::Private => arg("netdev", format!("dgram,id={id},remote.type=inet,remote.host=230.{},local.type=inet,local.host=127.0.0.1,local.port=0", group(&n.link))),
            Net::Bridged => match at.taps.iter().find(|t| t.0 == i) {
                Some((_, fd)) => arg("netdev", format!("tap,id={id},fd={fd},vhost={}", if at.kvm && Path::new("/dev/vhost-net").exists() { "on" } else { "off" })),
                None => continue,
            },
        }
        let card = match n.card {
            Card::Virtio => "virtio-net-pci",
            Card::E1000e if q35 => "e1000e",
            Card::E1000e | Card::E1000 => "e1000",
            Card::Rtl8139 => "rtl8139",
        };
        // after the disks: starting from the network
        dev.push(json!({"driver": card, "netdev": id, "id": format!("nic{i}"), "mac": n.mac, "bootindex": m.drives.len() + i + 1}));
    }

    // ---- the screen, keyboard, sound
    arg("display", format!("dbus,p2p=on,gl={}", if gl { "on" } else { "off" }));
    if let Some(port) = m.vnc.filter(|p| *p >= 5900) {
        arg("vnc", format!("127.0.0.1:{}", port - 5900));
    }
    match m.video {
        Video::Virtio => {
            let mut v = json!({"driver": if gl { "virtio-vga-gl" } else { "virtio-vga" }, "id": "video", "xres": 1280, "yres": 800});
            if shares {
                v["blob"] = json!(true);
                v["hostmem"] = json!("4G");
                v["venus"] = json!(true);
                // the system takes the best it knows; one without the driver uses
                // virgl. With another card here the machine would have no screen
                v["drm_native_context"] = json!(m.native && at.native);
            }
            dev.push(v);
        }
        Video::Vga => dev.push(json!({"driver": "VGA", "id": "video", "vgamem_mb": 64, "xres": 1280, "yres": 800})),
        Video::Vmware => dev.push(json!({"driver": "vmware-svga", "id": "video"})),
        Video::None => {}
    }
    dev.push(json!({"driver": "usb-kbd", "bus": "usb.0"}));
    // says where the pointer is, not how far it moved: no grabbing
    dev.push(json!({"driver": "usb-tablet", "bus": "usb.0"}));
    dev.push(json!({"driver": "virtio-serial-pci", "id": "vserial"}));
    if m.clipboard {
        arg("chardev", "qemu-vdagent,id=agent,name=vdagent,clipboard=on,mouse=off".into());
        dev.push(json!({"driver": "virtserialport", "bus": "vserial.0", "chardev": "agent", "name": "com.redhat.spice.0"}));
    }
    arg("chardev", format!("socket,id=guest,path={},server=on,wait=off", esc(at.run.join("agent"))));
    dev.push(json!({"driver": "virtserialport", "bus": "vserial.0", "chardev": "guest", "name": "org.qemu.guest_agent.0"}));
    if m.sound {
        let driver = audio_driver();
        // how the mixer of this computer calls it
        let name = if driver == "none" { String::new() } else { format!(",in.stream-name={n},out.stream-name={n}", n = esc(m.name.replace(['"', '\\'], ""))) };
        arg("audiodev", format!("{driver},id=sound{name}"));
        dev.push(json!({"driver": if q35 { "ich9-intel-hda" } else { "intel-hda" }, "id": "hda"}));
        dev.push(json!({"driver": if m.microphone { "hda-duplex" } else { "hda-output" }, "bus": "hda.0", "audiodev": "sound"}));
    }
    for (i, (bus, device)) in at.usb.iter().enumerate() {
        dev.push(json!({"driver": "usb-host", "bus": "usb.0", "id": format!("host{i}"), "hostbus": bus, "hostaddr": device}));
    }

    // ---- the rest
    if let Some(s) = m.share.as_ref().filter(|_| !windows) {
        arg("fsdev", format!("local,id=share,path={},security_model=mapped-xattr{}", esc(s), if m.share_read_only { ",readonly=on" } else { "" }));
        dev.push(json!({"driver": "virtio-9p-pci", "fsdev": "share", "mount_tag": "shared"}));
    }
    if m.tpm {
        arg("chardev", format!("socket,id=tpm,path={}", esc(at.run.join("tpm"))));
        arg("tpmdev", "emulator,id=tpm0,chardev=tpm".into());
        dev.push(json!({"driver": if uefi { "tpm-crb" } else { "tpm-tis" }, "tpmdev": "tpm0"}));
    }
    dev.push(virt("virtio-balloon-pci"));
    dev.push(virt("virtio-rng-pci"));
    arg("chardev", format!("file,id=serial,path={}", esc(at.dir.join("serial.log"))));
    arg("serial", "chardev:serial".into());
    for d in dev {
        arg("device", d.to_string());
    }
    arg("qmp", format!("unix:{},server=on,wait=off", esc(at.run.join("qmp"))));
    arg("pidfile", at.run.join("pid").to_string_lossy().into());
    // a system that breaks out of QEMU finds little it may do; the server of
    // the shared folder and the one that draws Vulkan are programs of their own
    let spawns = windows && m.share.is_some() || shares;
    arg("sandbox", format!("on,obsolete=deny,elevateprivileges=deny,spawn={},resourcecontrol=deny", if spawns { "allow" } else { "deny" }));
    a.retain(|s| !s.is_empty());
    if at.hold {
        a.push("-S".into());
    }
    a.extend(words(&m.extra).unwrap_or_default());
    a
}

/// Which drive is tried first. The disc comes first while nothing is
/// installed: an empty disk is skipped by the firmware anyway, so later the
/// disk is first and the disc stays in without starting again.
pub fn boot_order(m: &Machine) -> Vec<usize> {
    let mut o: Vec<usize> = (0..m.drives.len()).collect();
    o.sort_by_key(|i| m.drives[*i].cdrom != m.boot_disc);
    o
}

/// An address for the machines of one private network.
fn group(name: &str) -> String {
    let h = name.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    format!("{}.{}.{},remote.port={}", h >> 8 & 0xff, h >> 16 & 0xff, h >> 24 & 0xff, 20000 + (h >> 32) % 20000)
}

fn has_flag(f: &str) -> bool {
    std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default().lines().find(|l| l.starts_with("flags")).is_some_and(|l| l.split_whitespace().any(|w| w == f))
}

fn audio_driver() -> &'static str {
    let run = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_default();
    if run.join("pipewire-0").exists() { "pipewire" } else if run.join("pulse/native").exists() { "pa" } else { "none" }
}

/// Words as in a shell, with quotes; None when a quote stays open.
pub fn words(s: &str) -> Option<Vec<String>> {
    if s.trim().is_empty() {
        return Some(vec![]);
    }
    glib::shell_parse_argv(s).ok().map(|v| v.into_iter().map(|w| w.to_string_lossy().into_owned()).collect())
}

/// The command to look at or to run by hand.
pub fn shown(program: &Path, args: &[String]) -> String {
    let mut s = program.to_string_lossy().into_owned();
    for a in args {
        s += if a.starts_with('-') { " \\\n  " } else { " " };
        s += &if a.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_=.,/:".contains(&b)) { a.clone() } else { glib::shell_quote(a).to_string_lossy().into_owned() };
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place() -> Place {
        Place { dir: "/m/a,b".into(), run: "/run/x".into(), firmware: "/fw".into(), kvm: true, smbd: true, taps: vec![], usb: vec![(1, 4)], hold: false, native: true }
    }

    #[test]
    fn linux() {
        let mut m = Machine::suggest("Test, one", System::Linux, 16384, 8);
        m.drives = vec![Drive::disk("disk.qcow2", Bus::Virtio), Drive::cd("/iso/a, b.iso".into())];
        m.nics[0].forwards.push(Forward { udp: false, host: 2222, guest: 22, open: false });
        m.share = Some("/home/me/Shared, all".into());
        let c = command(&m, &place());
        let all = c.join(" ");
        assert!(all.contains("guest=Test,, one,"), "{all}");
        assert!(all.contains("hostfwd=tcp:127.0.0.1:2222-:22"));
        assert!(all.contains("path=/home/me/Shared,, all,"));
        assert!(all.contains(r#""filename":"/m/a,b/disk.qcow2""#));
        assert!(all.contains("spawn=deny") && !all.contains("smm=on") && !all.contains("hv_"));
        // first the disc, after installing the disk
        assert_eq!(boot_order(&m), [1, 0]);
        m.boot_disc = false;
        assert_eq!(boot_order(&m), [0, 1]);
        for (i, w) in c.iter().enumerate() {
            if w == "-device" || w == "-blockdev" {
                serde_json::from_str::<Value>(&c[i + 1]).unwrap();
            }
        }
    }

    #[test]
    fn windows() {
        let mut m = Machine::suggest("W", System::Windows, 16384, 8);
        m.drives = vec![Drive::disk("disk.qcow2", Bus::Sata), Drive::cd(PathBuf::new())];
        m.share = Some("/home/me/Shared".into());
        let all = command(&m, &place()).join(" ");
        for w in ["smm=on", "secure-code", "tpm-crb", "hv_stimer", "smb=/home/me/Shared", "spawn=allow", "base=localtime", "e1000e"] {
            assert!(all.contains(w), "{w}: {all}");
        }
        assert!(!all.contains("9p") && !all.contains("drive1"));
        // without SMM the firmware would not start
        m.chipset = Chipset::I440fx;
        assert!(!command(&m, &place()).join(" ").contains("secure-code"));
    }

    #[test]
    fn three_d() {
        let mut m = Machine::suggest("G", System::Linux, 16384, 8);
        let mut at = place();
        assert!(!command(&m, &at).join(" ").contains("venus"));
        m.gl = true;
        m.native = true;
        let all = command(&m, &at).join(" ");
        for w in [r#""venus":true"#, r#""drm_native_context":true"#, r#""hostmem":"4G""#, "memory-backend=ram", "gl=on", "spawn=allow"] {
            assert!(all.contains(w), "{w}: {all}");
        }
        at.native = false;
        assert!(command(&m, &at).join(" ").contains(r#""drm_native_context":false"#));
        // the memory of a card needs KVM
        at.kvm = false;
        let all = command(&m, &at).join(" ");
        assert!(all.contains("virtio-vga-gl") && !all.contains("venus") && all.contains("spawn=deny"));
    }

    #[test]
    fn shell_words() {
        assert_eq!(words(r#"-device "a b" 'c'"#).unwrap(), ["-device", "a b", "c"]);
        assert_eq!(words("  "), Some(vec![]));
        assert_eq!(words("'open"), None);
        assert!(shown(Path::new("/q"), &["-m".into(), "{\"a\"}".into()]).ends_with(r#"-m '{"a"}'"#));
    }
}
