//! The machines on this computer: a folder for each, with `machine.json` and
//! its disks, in `~/.local/share/splash-virtuals/machines`.

use crate::disk::{self, Res};
use crate::model::*;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct Store {
    pub dir: PathBuf,
    pub run: PathBuf,
}

const FILE: &str = "machine.json";

impl Store {
    pub fn open() -> Store {
        Store { dir: glib::user_data_dir().join("splash-virtuals"), run: glib::user_runtime_dir().join("splash-virtuals") }
    }

    pub fn images(&self) -> PathBuf {
        self.dir.join("images")
    }

    pub fn folder(&self, id: &str) -> PathBuf {
        self.dir.join("machines").join(id)
    }

    /// Sockets: their names may be about 100 characters, so the start of the id.
    pub fn runtime(&self, id: &str) -> PathBuf {
        self.run.join(id.get(..13).unwrap_or(id))
    }

    pub fn all(&self) -> Vec<Machine> {
        let mut v: Vec<Machine> = fs::read_dir(self.dir.join("machines")).into_iter().flatten().flatten().filter_map(|e| {
            let p = e.path().join(FILE);
            let m: Result<Machine, String> = fs::read(&p).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()));
            match m {
                // the folder says who it is, also after copying one by hand
                Ok(m) => Some(Machine { id: e.file_name().to_string_lossy().into(), ..m }),
                Err(e) => {
                    glib::g_warning!("virtuals", "{}: {e}", p.display());
                    None
                }
            }
        }).collect();
        v.sort_by_key(|m| (m.name.to_lowercase(), m.id.clone()));
        v
    }

    /// Whole or not at all: a full disk leaves the old file.
    pub fn save(&self, m: &Machine) -> Res<()> {
        let d = self.folder(&m.id);
        let write = || -> std::io::Result<()> {
            fs::create_dir_all(&d)?;
            let new = d.join(".machine.json");
            let mut f = fs::File::create(&new)?;
            std::io::Write::write_all(&mut f, &serde_json::to_vec_pretty(m)?)?;
            f.sync_all()?;
            fs::rename(new, d.join(FILE))
        };
        write().map_err(|e| format!("{} could not be saved: {e}", m.name))
    }

    /// Everything a new machine needs on the disk. Takes long with `import`.
    pub fn create(&self, m: &mut Machine, disk_gb: Option<u32>, import: Option<&Path>) -> Res<()> {
        let d = self.folder(&m.id);
        let r = (|| {
            fs::create_dir_all(&d).map_err(|e| e.to_string())?;
            private(&d);
            if m.firmware == Firmware::Uefi {
                disk::firmware(&d.join("firmware.qcow2"), m.secure_boot)?;
            }
            if let Some(from) = import {
                let ova = from.extension().is_some_and(|e| e.eq_ignore_ascii_case("ova"));
                let sources = if ova { disk::from_ova(from, &d)? } else { vec![from.to_path_buf()] };
                for (i, s) in sources.iter().enumerate() {
                    let name = if i == 0 { "disk.qcow2".into() } else { format!("disk{}.qcow2", i + 1) };
                    disk::import(s, &d.join(&name))?;
                    m.drives.insert(i, Drive::disk(&name, m.disk_bus()));
                    if ova {
                        let _ = fs::remove_file(s);
                    }
                }
                m.boot_disc = false;
            } else if let Some(gb) = disk_gb {
                disk::create(&d.join("disk.qcow2"), gb)?;
                m.drives.insert(0, Drive::disk("disk.qcow2", m.disk_bus()));
            }
            self.save(m)
        })();
        if r.is_err() {
            let _ = fs::remove_dir_all(&d);
        }
        r
    }

    /// A machine of its own with the same disks. `m` must be off.
    pub fn copy(&self, m: &Machine) -> Res<Machine> {
        let mut n = Machine { id: uuid(), name: self.free_name(&m.name), saved: false, autostart: false, fetch: None, ..m.clone() };
        for c in &mut n.nics {
            c.mac = mac();
            // two machines cannot have the same port
            c.forwards.clear();
        }
        let (from, to) = (self.folder(&m.id), self.folder(&n.id));
        let mut copy = || -> Res<()> {
            fs::create_dir_all(&to).map_err(|e| e.to_string())?;
            private(&to);
            for f in fs::read_dir(&from).map_err(|e| e.to_string())?.flatten() {
                let p = f.path();
                if p.is_file() && p.extension().is_some_and(|e| e != "json" && e != "log" && e != "png") {
                    clone_file(&p, &to.join(f.file_name())).map_err(|e| e.to_string())?;
                }
            }
            // disks elsewhere: a copy in the folder
            for (i, d) in n.drives.iter_mut().enumerate().filter(|(_, d)| !d.cdrom && d.file.is_absolute()) {
                let name = format!("copy{}.qcow2", i + 1);
                disk::import(&d.file, &to.join(&name))?;
                d.file = name.into();
            }
            // (the TPM starts anew: it is what makes a machine that machine)
            self.save(&n)
        };
        let r = copy();
        r.map(|_| n).inspect_err(|_| {
            let _ = fs::remove_dir_all(&to);
        })
    }

    pub fn free_name(&self, name: &str) -> String {
        let names: Vec<String> = self.all().into_iter().map(|m| m.name).collect();
        let base = name.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end();
        let base = if base.is_empty() || base.len() + 1 == name.len() && !name.contains(' ') { name } else { base };
        if !names.iter().any(|n| n == name) {
            return name.into();
        }
        (2..).map(|i| format!("{base} {i}")).find(|n| !names.contains(n)).unwrap()
    }

    /// With all disks in its folder; those elsewhere stay.
    pub fn delete(&self, id: &str) -> Res<()> {
        if id.is_empty() || id.contains('/') || id.starts_with('.') {
            return Err("No such machine".into());
        }
        fs::remove_dir_all(self.folder(id)).map_err(|e| e.to_string())
    }

    /// Bytes of a machine on the disk.
    pub fn used(&self, id: &str) -> u64 {
        use std::os::unix::fs::MetadataExt;
        fs::read_dir(self.folder(id)).into_iter().flatten().flatten().filter_map(|e| e.metadata().ok()).map(|m| m.blocks() * 512).sum()
    }
}

/// Other people of this computer do not look into the disks.
fn private(d: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(d, fs::Permissions::from_mode(0o700));
}

/// On btrfs a copy that takes no room until one of the two changes.
fn clone_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let (a, b) = (fs::File::open(from)?, fs::File::create(to)?);
    if rustix::fs::ioctl_ficlone(&b, &a).is_ok() {
        return Ok(());
    }
    drop((a, b));
    // cp keeps the holes
    match std::process::Command::new("cp").args(["--sparse=always", "--"]).arg(from).arg(to).status() {
        Ok(s) if s.success() => Ok(()),
        _ => fs::copy(from, to).map(drop),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files() {
        let d = std::env::temp_dir().join(format!("virtuals-store-{}", std::process::id()));
        let s = Store { dir: d.clone(), run: d.join("run") };
        let mut m = Machine::suggest("Fedora 45", System::Linux, 8192, 4);
        m.name = "Fedora".into();
        m.nics[0].forwards.push(Forward { udp: false, host: 2222, guest: 22, open: false });
        s.save(&m).unwrap();
        fs::write(s.folder(&m.id).join("disk.qcow2"), vec![7; 9000]).unwrap();
        // a damaged one does not take the others along
        fs::create_dir_all(s.folder("broken")).unwrap();
        fs::write(s.folder("broken").join(FILE), "{").unwrap();
        assert_eq!(s.all(), vec![m.clone()]);
        let c = s.copy(&m).unwrap();
        assert_eq!(c.name, "Fedora 2");
        assert!(c.nics[0].mac != m.nics[0].mac && c.nics[0].forwards.is_empty() && c.id != m.id);
        assert_eq!(fs::read(s.folder(&c.id).join("disk.qcow2")).unwrap().len(), 9000);
        assert_eq!(s.free_name("Fedora 2"), "Fedora 3");
        assert!(s.used(&c.id) > 8000);
        s.delete(&c.id).unwrap();
        assert!(s.delete("../..").is_err() && s.delete("").is_err());
        assert_eq!(s.all().len(), 1);
        fs::remove_dir_all(d).unwrap();
    }
}
