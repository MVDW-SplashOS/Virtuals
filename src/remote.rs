//! Machines that Virtuals did not start: another QEMU on this computer, or on
//! another one. The address is a screen (VNC), or the control socket of QEMU
//! (QMP), which has the screen too and can pause it and so on. Through SSH
//! nothing on the way is open, and QEMU there only has to listen for itself.

use crate::disk::Res;
use crate::qmp::Qmp;
use crate::vnc::{Vnc, Wrong};
use gtk::prelude::*;
use gtk::{gio, glib};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::cell::Cell;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::Duration;

/// One that is kept on the start page. Never with its password.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Place {
    pub id: String,
    pub name: String,
    pub address: String,
    /// user@computer, or a name of ~/.ssh/config; empty: straight
    pub ssh: String,
}

#[derive(Clone, Debug, PartialEq)]
enum Target {
    Unix(PathBuf),
    Tcp(String, u16),
}

/// `host`, `host:1` (the first screen, port 5901), `host:5901`, `host::5901`,
/// all also with vnc:// or tcp:// before it, or the path of a socket.
fn target(address: &str) -> Res<Target> {
    let a = address.trim();
    let a = ["vnc://", "tcp://", "tcp:", "unix://", "unix:"].iter().find_map(|p| a.strip_prefix(p)).unwrap_or(a);
    if a.starts_with('/') {
        // (tcp://host/ is no path: that has lost its beginning)
        return Ok(Target::Unix(a.into()));
    }
    let a = a.split(['/', ',']).next().unwrap_or("");
    // [::1]:5901
    let (host, rest) = match a.strip_prefix('[').and_then(|a| a.split_once(']')) {
        Some((h, r)) => (h, r),
        None => a.split_at(a.find(':').unwrap_or(a.len())),
    };
    let ok = !host.starts_with('-') && host.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:%".contains(&b));
    let wrong = || format!("{address} is not an address. Give one like computer:5901, or the path of a socket");
    let host = if host.is_empty() { "localhost" } else { host };
    let port = match rest {
        "" => 5900,
        r => {
            let direct = r.starts_with("::");
            let n: u16 = r.trim_start_matches(':').parse().map_err(|_| wrong())?;
            // small numbers are screens, as VNC programs do it
            if n < 100 && !direct { 5900 + n } else { n }
        }
    };
    if ok && !a.is_empty() && port > 0 { Ok(Target::Tcp(host.into(), port)) } else { Err(wrong()) }
}

/// ssh that passes on one socket, as long as this lives.
pub struct Tunnel(Child, PathBuf);

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = std::fs::remove_file(&self.1);
    }
}

thread_local! {
    static COUNT: Cell<u32> = const { Cell::new(0) };
}

async fn tunnel(ssh: &str, to: &Target, run: &Path) -> Res<Tunnel> {
    if ssh.starts_with('-') || ssh.contains(char::is_whitespace) {
        return Err(format!("{ssh} is not the name of a computer"));
    }
    std::fs::create_dir_all(run).map_err(|e| e.to_string())?;
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(run, std::fs::Permissions::from_mode(0o700));
    let socket = run.join(format!("ssh-{}-{}", std::process::id(), COUNT.replace(COUNT.get() + 1)));
    let there = match to {
        Target::Unix(p) => p.to_string_lossy().into_owned(),
        Target::Tcp(h, p) if h.contains(':') => format!("[{h}]:{p}"),
        Target::Tcp(h, p) => format!("{h}:{p}"),
    };
    // no questions: there is no terminal to answer in
    let child = Command::new("ssh").args(["-N", "-T", "-o", "BatchMode=yes", "-o", "ExitOnForwardFailure=yes", "-o", "ConnectTimeout=15", "-o", "ServerAliveInterval=20", "-o", "StreamLocalBindUnlink=yes", "-L"])
        .arg(format!("{}:{there}", socket.display())).arg("--").arg(ssh).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|_| "ssh is not installed")?;
    let mut t = Tunnel(child, socket);
    for _ in 0..300 {
        if t.1.exists() {
            return Ok(t);
        }
        if let Ok(Some(_)) = t.0.try_wait() {
            let mut e = String::new();
            let _ = t.0.stderr.take().map(|mut s| s.read_to_string(&mut e));
            let e = e.trim();
            return Err(match e {
                e if e.contains("Host key verification") => format!("This computer does not know {ssh} yet. Connect once in the Terminal: ssh {ssh}"),
                e if e.contains("Permission denied") => format!("{ssh} does not let you in without a password. Set up a key first: ssh-copy-id {ssh}"),
                e => e.lines().last().unwrap_or("ssh ended").to_string(),
            });
        }
        glib::timeout_future(Duration::from_millis(100)).await;
    }
    Err("ssh takes too long".into())
}

/// A connection to a machine elsewhere.
pub struct Remote {
    pub vnc: Option<Rc<Vnc>>,
    pub qmp: Option<Rc<Qmp>>,
    pub name: String,
    /// the picture comes over D-Bus, not VNC
    pub direct: bool,
    _tunnels: Vec<Tunnel>,
}

async fn reach(t: &Target, ssh: &str, run: &Path, tunnels: &mut Vec<Tunnel>) -> Res<gio::SocketConnection> {
    let client = gio::SocketClient::new();
    client.set_timeout(20);
    let c = if ssh.is_empty() {
        match t {
            Target::Unix(p) => client.connect_future(&gio::UnixSocketAddress::new(p)).await,
            Target::Tcp(h, p) => client.connect_future(&gio::NetworkAddress::new(h, *p)).await,
        }
    } else {
        let u = tunnel(ssh, t, run).await?;
        let c = client.connect_future(&gio::UnixSocketAddress::new(&u.1)).await;
        tunnels.push(u);
        c
    };
    let c = c.map_err(|e| e.to_string())?;
    // only for getting there: a machine may be silent for hours
    c.socket().set_timeout(0);
    if matches!(t, Target::Tcp(..)) && ssh.is_empty() {
        let _ = c.socket().set_option(6, 1, 1); // TCP_NODELAY: every key at once
    }
    Ok(c)
}

pub async fn connect(p: &Place, password: Option<&str>, run: &Path) -> Result<Remote, Wrong> {
    let t = target(&p.address)?;
    let mut tunnels = vec![];
    let c = reach(&t, &p.ssh, run, &mut tunnels).await?;
    // both say something first
    let hello = glib::future_with_timeout(Duration::from_secs(15), c.input_stream().read_bytes_future(4096, glib::Priority::DEFAULT)).await.map_err(|_| "Nothing answers there".to_string())?.map_err(|e| e.to_string())?;
    if hello.starts_with(b"RFB ") {
        let v = Vnc::connect(c.upcast(), hello.to_vec(), password).await?;
        let name = clean(&v.name);
        return Ok(Remote { name, vnc: Some(v), qmp: None, direct: false, _tunnels: tunnels });
    }
    if !hello.starts_with(b"{\"QMP\"") {
        return Err(Wrong::Other(if hello.is_empty() { "The connection was closed at once. The control socket of QEMU takes one program at a time: another one may have it".into() } else { "Something else than QEMU answers there".to_string() }));
    }
    let q = Qmp::over(c, hello.to_vec()).await?;
    let name = q.run("query-name", json!({})).await.ok().and_then(|n| Some(n["name"].as_str()?.to_string())).unwrap_or_default();
    // on this computer, and started with -display dbus,p2p=on
    if p.ssh.is_empty() && matches!(t, Target::Unix(_)) {
        let display = q.run("query-display-options", json!({})).await.unwrap_or_default();
        if display["type"] == "dbus" && display["p2p"] == true {
            return Ok(Remote { name, vnc: None, qmp: Some(q), direct: true, _tunnels: tunnels });
        }
    }
    let v = q.run("query-vnc", json!({})).await.unwrap_or_default();
    if v["enabled"] != true {
        return Err(Wrong::Other("This QEMU shows its screen in a way Virtuals cannot take over. Start it with -vnc 127.0.0.1:1, or -display dbus,p2p=on".into()));
    }
    let (host, service) = (v["host"].as_str().unwrap_or(""), v["service"].as_str().unwrap_or(""));
    let screen = if v["family"] == "unix" { Target::Unix(service.into()) } else {
        // everywhere is also where we came from
        let host = match (&t, host) {
            (Target::Tcp(h, _), "" | "0.0.0.0" | "::") => h.clone(),
            (_, "" | "0.0.0.0" | "::") => "localhost".into(),
            (_, h) => h.into(),
        };
        Target::Tcp(host, service.parse().map_err(|_| "QEMU has a screen without an address".to_string())?)
    };
    let c = reach(&screen, &p.ssh, run, &mut tunnels).await?;
    let v = Vnc::connect(c.upcast(), vec![], password).await?;
    Ok(Remote { name, vnc: Some(v), qmp: Some(q), direct: false, _tunnels: tunnels })
}

/// "QEMU (name)" is what QEMU calls its screen.
fn clean(n: &str) -> String {
    n.strip_prefix("QEMU (").and_then(|n| n.strip_suffix(')')).unwrap_or(n).to_string()
}

/// QEMUs of this user that are not ours and can be reached.
pub fn running(own: &Path) -> Vec<Place> {
    let mut v: Vec<Place> = std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| {
        let exe = std::fs::read_to_string(e.path().join("comm")).ok()?;
        if !exe.starts_with("qemu") {
            return None;
        }
        let args = std::fs::read(e.path().join("cmdline")).ok()?;
        let args: Vec<String> = args.split(|b| *b == 0).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
        described(&args, own)
    }).collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

fn described(args: &[String], own: &Path) -> Option<Place> {
    let after = |names: &[&str]| args.iter().zip(args.iter().skip(1)).find(|(k, _)| names.contains(&k.trim_start_matches('-'))).map(|(_, v)| v.as_str());
    let first = |v: &str| v.split(',').next().unwrap_or("").to_string();
    let name = after(&["name"]).map(|n| first(n).trim_start_matches("guest=").to_string()).unwrap_or_else(|| "QEMU".into());
    let qmp = after(&["qmp", "qmp-pretty"]).map(first).filter(|a| a.starts_with("unix:") || a.starts_with("tcp:"));
    let vnc = after(&["vnc"]).map(first).filter(|a| a != "none");
    if qmp.as_ref().is_some_and(|q| Path::new(q.trim_start_matches("unix:")).starts_with(own)) {
        return None;
    }
    Some(Place { address: qmp.or(vnc)?, name, ..Place::default() })
}

fn file() -> PathBuf {
    glib::user_data_dir().join("splash-virtuals/connections.json")
}

pub fn kept() -> Vec<Place> {
    std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn keep(all: &[Place]) -> Res<()> {
    let f = file();
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(f.parent().unwrap())?;
        let new = f.with_extension("new");
        std::fs::write(&new, serde_json::to_vec_pretty(all)?)?;
        std::fs::rename(new, &f)
    };
    write().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let tcp = |h: &str, p| Ok(Target::Tcp(h.into(), p));
        for (a, t) in [
            ("server", tcp("server", 5900)), ("server:1", tcp("server", 5901)), (":2", tcp("localhost", 5902)), ("vnc://10.0.0.2:5905/", tcp("10.0.0.2", 5905)), ("s::80", tcp("s", 80)),
            ("[::1]:5901", tcp("::1", 5901)), ("tcp:localhost:4444,server=on", tcp("localhost", 4444)), ("unix:/run/a b", Ok(Target::Unix("/run/a b".into()))), ("/x", Ok(Target::Unix("/x".into()))),
        ] {
            assert_eq!(target(a), t, "{a}");
        }
        for a in ["", "a b", "-oProxyCommand=x", "a:b", "a:70000", "a;b"] {
            assert!(target(a).is_err(), "{a}");
        }
    }

    #[test]
    fn found() {
        let a = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        let own = Path::new("/run/user/1/splash-virtuals");
        assert_eq!(described(&a("qemu -name guest=Web,debug-threads=on -vnc 127.0.0.1:3,password=on"), own).unwrap(), Place { name: "Web".into(), address: "127.0.0.1:3".into(), ..Place::default() });
        assert_eq!(described(&a("qemu -vnc :1 -qmp unix:/tmp/q,server=on"), own).unwrap().address, "unix:/tmp/q");
        assert_eq!(described(&a("qemu -name x -qmp unix:/run/user/1/splash-virtuals/a/qmp,server=on"), own), None);
        assert_eq!(described(&a("qemu -name x -spice port=1"), own), None);
        assert_eq!(clean("QEMU (Web)"), "Web");
    }
}
