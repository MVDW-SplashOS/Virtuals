//! Disks, through qemu-img. Nothing here is for the disk of a running machine.

use crate::host;
use serde::Deserialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

pub type Res<T> = Result<T, String>;

fn tool(args: &[OsString]) -> Res<Vec<u8>> {
    let p = host::program("qemu-img").ok_or("QEMU is not installed")?;
    let o = Command::new(p).args(args).output().map_err(|e| e.to_string())?;
    if o.status.success() {
        return Ok(o.stdout);
    }
    let e = String::from_utf8_lossy(&o.stderr);
    Err(e.trim().trim_start_matches("qemu-img: ").to_string())
}

macro_rules! img {
    ($($a:expr),* $(,)?) => { tool(&[$(OsString::from($a)),*]) };
}

/// GB; the file grows with what is written.
pub fn create(p: &Path, gb: u32) -> Res<()> {
    if p.exists() {
        return Err(format!("{} is there already", p.display()));
    }
    img!("create", "-q", "-f", "qcow2", "-o", "lazy_refcounts=on", p, format!("{gb}G")).map(drop)
}

/// Any disk into a qcow2 of the machine; `from` stays as it is.
pub fn import(from: &Path, to: &Path) -> Res<()> {
    let r = img!("convert", "-f", crate::qemu::format(from), "-O", "qcow2", from, to).map(drop);
    if r.is_err() {
        let _ = std::fs::remove_file(to);
    }
    r
}

pub fn export(from: &Path, to: &Path, format: &str) -> Res<()> {
    img!("convert", "-O", format, from, to).map(drop)
}

/// Only larger: what is behind the new end would be gone.
pub fn grow(p: &Path, gb: u32) -> Res<()> {
    if info(p)?.size > gb as u64 * GB {
        return Err("A disk can only become larger".into());
    }
    img!("resize", "-q", "-f", crate::qemu::format(p), p, format!("{gb}G")).map(drop)
}

pub const GB: u64 = 1 << 30;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case", default)]
pub struct Snapshot {
    pub name: String,
    pub vm_state_size: u64,
    pub date_sec: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct Info {
    #[serde(rename = "virtual-size")]
    pub size: u64,
    #[serde(rename = "actual-size")]
    pub used: u64,
    pub format: String,
    pub snapshots: Vec<Snapshot>,
    pub backing_filename: Option<PathBuf>,
}

/// Also while the machine runs.
pub fn info(p: &Path) -> Res<Info> {
    serde_json::from_slice(&img!("info", "-U", "-f", crate::qemu::format(p), "--output=json", p)?).map_err(|e| e.to_string())
}

pub fn snapshot(p: &Path, what: &str, name: &str) -> Res<()> {
    img!("snapshot", "-q", what, name, p).map(drop)
}

/// The settings of UEFI, in a file that can hold snapshots.
pub fn firmware(p: &Path, secure: bool) -> Res<()> {
    let raw = p.with_extension("new");
    std::fs::write(&raw, crate::firmware::variables(secure)).map_err(|e| e.to_string())?;
    let r = img!("convert", "-f", "raw", "-O", "qcow2", &raw, p).map(drop);
    let _ = std::fs::remove_file(raw);
    r
}

/// The disk out of an appliance (.ova): that is a tar with a .vmdk.
pub fn from_ova(ova: &Path, dir: &Path) -> Res<Vec<PathBuf>> {
    let o = Command::new("tar").arg("-tf").arg(ova).output().map_err(|e| e.to_string())?;
    let list = String::from_utf8_lossy(&o.stdout).into_owned();
    // only plain names: nothing may land outside `dir`
    let disks: Vec<&str> = list.lines().filter(|l| l.to_lowercase().ends_with(".vmdk") && !l.contains('/') && !l.starts_with('-')).collect();
    if disks.is_empty() {
        return Err("There is no disk in this appliance".into());
    }
    let ok = Command::new("tar").arg("-xf").arg(ova).arg("-C").arg(dir).arg("--").args(&disks).status().is_ok_and(|s| s.success());
    if ok { Ok(disks.iter().map(|d| dir.join(d)).collect()) } else { Err("The appliance is damaged, or there is too little room".into()) }
}

pub fn size(bytes: u64) -> String {
    glib::format_size(bytes).to_string()
}

/// How large a disk was made: in the same GB as it was asked for.
pub fn room(bytes: u64) -> String {
    let gb = bytes as f64 / GB as f64;
    if gb < 1. { size(bytes) } else if (gb - gb.round()).abs() < 0.05 { format!("{gb:.0} GB") } else { format!("{gb:.1} GB") }
}
