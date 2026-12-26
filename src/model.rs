//! What a virtual machine is: the format of `machine.json`. Fields may be
//! added (with a default), not renamed: these files are on people's disks.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum System {
    #[default]
    Linux,
    Windows,
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Firmware {
    #[default]
    Uefi,
    Bios,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Chipset {
    #[default]
    Q35,
    /// for systems from before 2010
    I440fx,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Bus {
    #[default]
    Virtio,
    Sata,
    Nvme,
    Scsi,
    Usb,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cache {
    #[default]
    Writeback,
    /// past the page cache of this computer
    None,
    /// every write waits for the real disk
    Writethrough,
    /// never waits: fast, and lost when the power goes
    Unsafe,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Drive {
    /// a name alone is a file in the folder of the machine
    pub file: PathBuf,
    pub bus: Bus,
    pub cdrom: bool,
    pub cache: Cache,
    pub read_only: bool,
}

impl Default for Drive {
    fn default() -> Drive {
        Drive { file: PathBuf::new(), bus: Bus::Virtio, cdrom: false, cache: Cache::Writeback, read_only: false }
    }
}

impl Drive {
    pub fn disk(file: &str, bus: Bus) -> Drive {
        Drive { file: file.into(), bus, ..Drive::default() }
    }

    pub fn cd(file: PathBuf) -> Drive {
        Drive { file, bus: Bus::Sata, cdrom: true, read_only: true, ..Drive::default() }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Net {
    /// behind this computer, like behind a router
    #[default]
    Nat,
    /// only this computer
    Host,
    /// only other machines with the same network name
    Private,
    /// its own place in the network this computer is in
    Bridged,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Card {
    #[default]
    Virtio,
    E1000e,
    E1000,
    Rtl8139,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forward {
    #[serde(default)]
    pub udp: bool,
    pub host: u16,
    pub guest: u16,
    /// also for other computers, not just this one
    #[serde(default)]
    pub open: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Nic {
    pub net: Net,
    pub card: Card,
    pub mac: String,
    pub forwards: Vec<Forward>,
    /// the card of this computer (bridged), or the name of the private network
    pub link: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Video {
    #[default]
    Virtio,
    Vga,
    Vmware,
    /// no screen at all
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usb {
    pub vendor: u16,
    pub product: u16,
    pub name: String,
}

/// Where to get what the machine installs from; gone when it is there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fetch {
    pub url: String,
    pub file: String,
    #[serde(default)]
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Machine {
    pub id: String,
    pub name: String,
    pub notes: String,
    pub system: System,
    /// which one of the catalog, for its picture
    pub from: String,
    /// MB
    pub memory: u32,
    pub cpus: u32,
    /// threads of a core, sockets; the cores follow
    pub threads: u32,
    pub sockets: u32,
    /// empty: the processor of this computer
    pub cpu: String,
    pub nested: bool,
    pub firmware: Firmware,
    pub secure_boot: bool,
    pub tpm: bool,
    pub chipset: Chipset,
    pub local_time: bool,
    /// in the order they are tried at the start
    pub drives: Vec<Drive>,
    /// start with the discs once, until something is on the disk
    pub boot_disc: bool,
    pub nics: Vec<Nic>,
    pub video: Video,
    pub gl: bool,
    /// the driver of the real graphics card in the machine, instead of virgl and Venus
    pub native: bool,
    pub fit: bool,
    pub clipboard: bool,
    pub sound: bool,
    pub microphone: bool,
    pub usb: Vec<Usb>,
    pub share: Option<PathBuf>,
    pub share_read_only: bool,
    pub autostart: bool,
    pub extra: String,
    /// also a VNC screen, at this port of this computer only
    pub vnc: Option<u16>,
    pub fetch: Option<Fetch>,
    /// saved while it was running: goes on from there
    pub saved: bool,
}

impl Default for Machine {
    fn default() -> Machine {
        Machine {
            id: String::new(), name: String::new(), notes: String::new(), system: System::Linux, from: String::new(), memory: 4096, cpus: 2, threads: 1,
            sockets: 1, cpu: String::new(), nested: false, firmware: Firmware::Uefi, secure_boot: false, tpm: false, chipset: Chipset::Q35, local_time: false,
            drives: vec![], boot_disc: true, nics: vec![], video: Video::Virtio, gl: false, native: false, fit: true, clipboard: true, sound: true, microphone: false,
            usb: vec![], share: None, share_read_only: false, autostart: false, extra: String::new(), vnc: None, fetch: None, saved: false,
        }
    }
}

/// A name nobody else has: 128 random bits from the kernel, as a UUID.
pub fn uuid() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/uuid").map(|s| s.trim().to_string()).unwrap_or_else(|_| glib::uuid_string_random().to_string())
}

/// An address in the range of QEMU.
pub fn mac() -> String {
    let u = uuid();
    format!("52:54:00:{}:{}:{}", &u[0..2], &u[2..4], &u[4..6])
}

pub fn valid_mac(m: &str) -> bool {
    let p: Vec<&str> = m.split(':').collect();
    // an odd first byte is a group, not a card
    p.len() == 6 && p.iter().all(|b| b.len() == 2 && b.bytes().all(|c| c.is_ascii_hexdigit())) && u8::from_str_radix(p[0], 16).is_ok_and(|b| b & 1 == 0)
}

impl Machine {
    /// A machine as `system` likes it, on a computer with `memory` MB and
    /// `cpus` processors.
    pub fn suggest(name: &str, system: System, memory: u32, cpus: u32) -> Machine {
        let windows = system == System::Windows;
        let other = system == System::Other;
        let want = if other { 2048 } else { 4096.max(memory / 4).min(8192) };
        Machine {
            id: uuid(), name: name.into(), system,
            memory: want.min(memory / 2).max(512) / 256 * 256,
            cpus: (cpus / 2).clamp(1, if other { 2 } else { 4 }),
            // Windows asks for all three
            secure_boot: windows, tpm: windows, local_time: windows,
            // the drivers of these are in every system
            nics: vec![Nic { card: if system == System::Linux { Card::Virtio } else { Card::E1000e }, mac: mac(), ..Nic::default() }],
            ..Machine::default()
        }
    }

    pub fn disk_bus(&self) -> Bus {
        if self.system == System::Linux { Bus::Virtio } else { Bus::Sata }
    }

    /// Room for a new disk, GB; a qcow2 only takes what is used.
    pub fn disk_size(&self) -> u32 {
        match self.system {
            System::Windows => 80,
            System::Linux => 40,
            System::Other => 20,
        }
    }

    /// What does not go together, in words.
    pub fn problems(&self) -> Vec<String> {
        let mut p = vec![];
        if self.name.trim().is_empty() {
            p.push("The machine has no name".into());
        }
        if self.secure_boot && (self.firmware != Firmware::Uefi || self.chipset != Chipset::Q35) {
            p.push("Secure Boot needs UEFI and the modern chipset".into());
        }
        if self.cpus == 0 || self.threads == 0 || self.sockets == 0 || self.cpus % (self.threads * self.sockets) != 0 {
            p.push("The processors do not divide over the sockets and threads".into());
        }
        if self.vnc.is_some() && self.gl {
            p.push("Reaching the machine from elsewhere does not go with 3D acceleration".into());
        }
        for (i, n) in self.nics.iter().enumerate() {
            if !valid_mac(&n.mac) {
                p.push(format!("Network {}: {} is not a hardware address", i + 1, n.mac));
            }
            if n.net == Net::Bridged && n.link.is_empty() {
                p.push(format!("Network {}: no network card chosen", i + 1));
            }
            for (j, f) in n.forwards.iter().enumerate() {
                if f.host < 1024 {
                    p.push(format!("Port {} of this computer is only for the system; take one from 1024", f.host));
                }
                if self.nics.iter().enumerate().any(|(k, o)| o.forwards.iter().enumerate().any(|(l, g)| (k, l) < (i, j) && g.host == f.host && g.udp == f.udp)) {
                    p.push(format!("Port {} is forwarded twice", f.host));
                }
            }
        }
        p
    }

    pub fn summary(&self) -> String {
        format!("{} · {} processor{}", size_mb(self.memory), self.cpus, if self.cpus == 1 { "" } else { "s" })
    }
}

pub fn size_mb(mb: u32) -> String {
    if mb % 1024 == 0 { format!("{} GB", mb / 1024) } else if mb > 1024 { format!("{:.1} GB", mb as f64 / 1024.) } else { format!("{mb} MB") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions() {
        let w = Machine::suggest("Windows 11", System::Windows, 32768, 16);
        assert!(w.tpm && w.secure_boot && w.local_time && w.memory == 8192 && w.cpus == 4);
        assert_eq!((w.disk_bus(), w.nics[0].card), (Bus::Sata, Card::E1000e));
        assert!(w.problems().is_empty());
        // never more than half of a small computer
        let l = Machine::suggest("Linux", System::Linux, 4096, 2);
        assert_eq!((l.memory, l.cpus, l.disk_bus()), (2048, 1, Bus::Virtio));
        assert!(valid_mac(&mac()) && !valid_mac("01:00:00:00:00:00") && !valid_mac("52:54:00:1:2:3"));
    }

    #[test]
    fn old_files_open() {
        let m: Machine = serde_json::from_str(r#"{"id":"a","name":"b","something new":1}"#).unwrap();
        assert_eq!((m.memory, m.fit), (4096, true));
        let again: Machine = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(m, again);
    }

    #[test]
    fn wrong_settings() {
        let mut m = Machine::suggest("x", System::Linux, 8192, 4);
        m.firmware = Firmware::Bios;
        m.secure_boot = true;
        m.cpus = 3;
        m.threads = 2;
        m.nics[0].forwards = vec![Forward { udp: false, host: 2222, guest: 22, open: false }, Forward { udp: false, host: 2222, guest: 23, open: false }, Forward { udp: true, host: 2222, guest: 23, open: false }];
        assert_eq!(m.problems().len(), 3, "{:?}", m.problems());
        m.nics[0].forwards[0].host = 80;
        assert_eq!(m.problems().len(), 3);
    }
}
