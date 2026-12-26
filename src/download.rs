//! Downloading images, with curl: it goes on where it stopped, and the image
//! only gets its name when its checksum is right.

use crate::disk::Res;
use crate::model::Fetch;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

fn curl() -> Command {
    let mut c = Command::new("curl");
    // only secure addresses, also after being sent elsewhere; servers of
    // Linux systems are many small mirrors, some are slow
    c.args(["-sSfL", "--proto", "=https", "--proto-redir", "=https", "--connect-timeout", "20", "--retry", "3", "-A", "splash-virtuals"]);
    if cfg!(debug_assertions) && std::env::var_os("SPLASH_VIRTUALS_HTTP").is_some() {
        c.args(["--proto", "=http", "--proto-redir", "=http"]);
    }
    c
}

fn words(e: &[u8]) -> String {
    let e = String::from_utf8_lossy(e);
    let l = e.lines().last().unwrap_or("The download did not work");
    if l.contains("resolve") { "There is no internet connection".into() } else { l.trim_start_matches("curl: ").to_string() }
}

/// A page, as text.
pub fn page(url: &str) -> Res<String> {
    let o = curl().args(["--max-time", "60", "--"]).arg(url).output().map_err(|e| e.to_string())?;
    if o.status.success() { Ok(String::from_utf8_lossy(&o.stdout).into()) } else { Err(words(&o.stderr)) }
}

#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    /// 0: the server did not say
    pub total: AtomicU64,
    pub checking: AtomicBool,
    pub stop: AtomicBool,
}

pub const STOPPED: &str = "stopped";

/// How large it will be.
fn length(url: &str) -> u64 {
    let o = curl().args(["-I", "--max-time", "30", "-o", "/dev/null", "-w", "%header{content-length}", "--"]).arg(url).output();
    o.ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok()).unwrap_or(0)
}

/// Blocks until it is there. The file: complete and checked.
pub fn fetch(f: &Fetch, dir: &Path, p: &Arc<Progress>) -> Res<PathBuf> {
    let to = dir.join(&f.file);
    if to.exists() {
        return Ok(to);
    }
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let part = dir.join(format!("{}.part", f.file));
    let total = length(&f.url);
    p.total.store(total, Relaxed);
    let have = || fs::metadata(&part).map_or(0, |m| m.len());
    if total > 0 && total.saturating_sub(have()) + (1 << 28) > crate::host::free_space(dir) {
        return Err(format!("There is too little room for {}", crate::disk::size(total)));
    }
    if have() < total || total == 0 {
        let mut c = curl().args(["-C", "-", "--speed-limit", "1000", "--speed-time", "60", "-o"]).arg(&part).arg("--").arg(&f.url).stdin(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
        let status = loop {
            if let Some(s) = c.try_wait().map_err(|e| e.to_string())? {
                break s;
            }
            if p.stop.load(Relaxed) {
                let _ = c.kill();
                let _ = c.wait();
                return Err(STOPPED.into());
            }
            p.done.store(have(), Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(200));
        };
        if !status.success() {
            let mut e = vec![];
            let _ = c.stderr.take().map(|mut s| s.read_to_end(&mut e));
            return Err(words(&e));
        }
    }
    p.done.store(have(), Relaxed);
    if let Some(want) = &f.sha256 {
        p.checking.store(true, Relaxed);
        let is = sha256(&part, p)?;
        if &is != want {
            // not the start of the right one either
            let _ = fs::remove_file(&part);
            return Err("The download is damaged: its checksum is not the one of the maker. Try again".into());
        }
    }
    fs::rename(&part, &to).map_err(|e| e.to_string())?;
    Ok(to)
}

fn sha256(p: &Path, progress: &Progress) -> Res<String> {
    let mut f = fs::File::open(p).map_err(|e| e.to_string())?;
    let (mut h, mut b) = (Sha256::new(), vec![0; 1 << 20]);
    loop {
        if progress.stop.load(Relaxed) {
            return Err(STOPPED.into());
        }
        match f.read(&mut b).map_err(|e| e.to_string())? {
            0 => return Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect()),
            n => h.update(&b[..n]),
        }
    }
}

/// Images that are here already: ours, and those in Downloads.
pub fn images(ours: &Path) -> Vec<PathBuf> {
    let downloads = glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(|| glib::home_dir().join("Downloads"));
    let mut v: Vec<PathBuf> = [ours.to_path_buf(), downloads].iter().flat_map(|d| fs::read_dir(d).into_iter().flatten().flatten()).map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("iso"))).collect();
    v.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A server that says yes to everything, also to a part of the file.
    fn serve(body: Vec<u8>) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        std::thread::spawn(move || for mut s in l.incoming().flatten() {
            let mut b = [0; 4096];
            let n = s.read(&mut b).unwrap_or(0);
            let q = String::from_utf8_lossy(&b[..n]).to_string();
            let from = q.lines().find_map(|l| l.strip_prefix("Range: bytes=")).and_then(|r| r.trim_end_matches('-').parse::<usize>().ok());
            let part = &body[from.unwrap_or(0)..];
            let _ = write!(s, "HTTP/1.1 {}\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n", if from.is_some() { "206 Partial Content" } else { "200 OK" }, part.len(),
                from.map(|f| format!("Content-Range: bytes {f}-{}/{}\r\n", body.len() - 1, body.len())).unwrap_or_default());
            if !q.starts_with("HEAD") {
                let _ = s.write_all(part);
            }
        });
        format!("http://{a}/x.iso")
    }

    #[test]
    fn goes_on_and_checks() {
        std::env::set_var("SPLASH_VIRTUALS_HTTP", "1");
        let body: Vec<u8> = (0..300_000u32).flat_map(|i| i.to_le_bytes()).collect();
        let sum: String = Sha256::digest(&body).iter().map(|b| format!("{b:02x}")).collect();
        let d = std::env::temp_dir().join(format!("virtuals-fetch-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let url = serve(body.clone());
        // the first half is there from before
        fs::write(d.join("x.iso.part"), &body[..500_000]).unwrap();
        let mut f = Fetch { url, file: "x.iso".into(), sha256: Some(sum) };
        let p = Arc::new(Progress::default());
        assert_eq!(fs::read(fetch(&f, &d, &p).unwrap()).unwrap(), body);
        assert_eq!(p.total.load(Relaxed), 1_200_000);
        // a wrong one is thrown away
        fs::remove_file(d.join("x.iso")).unwrap();
        f.sha256 = Some("0".repeat(64));
        assert!(fetch(&f, &d, &p).unwrap_err().contains("checksum"));
        assert_eq!(fs::read_dir(&d).unwrap().count(), 0);
        fs::remove_dir_all(d).unwrap();
    }
}
