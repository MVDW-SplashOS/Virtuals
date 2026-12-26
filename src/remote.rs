//! Machines that Virtuals did not start: another QEMU on this computer, or on
//! another one. The address is a screen (VNC or SPICE), or the control socket of QEMU
//! (QMP), which has the screen too and can pause it and so on. Through SSH
//! nothing on the way is open, and QEMU there only has to listen for itself.

use crate::disk::Res;
use crate::qmp::Qmp;
use crate::display::Elsewhere;
use crate::spice::Spice;
use crate::vnc::{Vnc, Wrong};
use gtk::prelude::*;
use gtk::{gio, glib};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::cell::Cell;
use std::io::Read;
use std::os::fd::OwnedFd;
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
pub enum Target {
    Unix(PathBuf),
    Tcp(String, u16),
}

/// `host`, `host:1` (the first screen, port 5901), `host:5901`, `host::5901`,
/// all also with vnc:// or tcp:// before it, or the path of a socket.
fn target(address: &str) -> Res<Target> {
    let a = address.trim();
    let a = ["vnc://", "spice://", "tcp://", "tcp:", "unix://", "unix:"].iter().find_map(|p| a.strip_prefix(p)).unwrap_or(a);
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

/// A way to a machine that can be opened several times: SPICE wants a
/// connection for the picture, one for the keys and so on.
#[derive(Clone)]
pub enum Door {
    Socket(Target, Option<Rc<Tunnel>>),
    /// libvirt has the machine and hands out connections to its screen
    Libvirt(Libvirt),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Libvirt {
    pub uri: String,
    pub uuid: String,
}

/// Talks to libvirt in a process of its own: its library brings others along,
/// and must not wait in ours.
async fn virt(l: &Libvirt, what: &str, socket: Option<OwnedFd>) -> Res<()> {
    let (l, what) = (l.clone(), what.to_string());
    gio::spawn_blocking(move || {
        let mut c = Command::new(crate::host::helper());
        c.args(["libvirt", &l.uri, &l.uuid, &what]).stdin(socket.map_or_else(Stdio::null, Stdio::from)).stdout(Stdio::null()).stderr(Stdio::piped());
        let o = c.output().map_err(|e| format!("The helper of Virtuals is not installed: {e}"))?;
        if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
    }).await.unwrap_or(Err("libvirt did not answer".into()))
}

impl Libvirt {
    pub async fn act(&self, what: &str) -> Res<()> {
        virt(self, what, None).await
    }
}

impl Door {
    async fn new(t: Target, ssh: &str, run: &Path) -> Res<Door> {
        let u = if ssh.is_empty() { None } else { Some(Rc::new(tunnel(ssh, &t, run).await?)) };
        Ok(Door::Socket(t, u))
    }

    /// Descriptors only travel over a socket of this computer.
    pub fn passes_descriptors(&self) -> bool {
        matches!(self, Door::Socket(Target::Unix(_), None) | Door::Libvirt(_))
    }

    pub async fn open(&self) -> Res<gio::SocketConnection> {
        let (t, tunnel) = match self {
            Door::Libvirt(l) => {
                let (ours, theirs) = std::os::unix::net::UnixStream::pair().map_err(|e| e.to_string())?;
                virt(l, "screen", Some(theirs.into())).await?;
                // the helper sent one byte with the connection
                let fd = received(&ours)?;
                // SAFETY: it is ours alone, and an open socket
                let socket = unsafe { gio::Socket::from_fd(fd) }.map_err(|e| e.to_string())?;
                return Ok(socket.connection_factory_create_connection());
            }
            Door::Socket(t, u) => (t, u),
        };
        let client = gio::SocketClient::new();
        client.set_timeout(20);
        let c = match (t, tunnel) {
            (_, Some(u)) => client.connect_future(&gio::UnixSocketAddress::new(&u.1)).await,
            (Target::Unix(p), _) => client.connect_future(&gio::UnixSocketAddress::new(p)).await,
            (Target::Tcp(h, p), _) => client.connect_future(&gio::NetworkAddress::new(h, *p)).await,
        }.map_err(|e| e.to_string())?;
        // only for getting there: a machine may be silent for hours
        c.socket().set_timeout(0);
        if matches!(t, Target::Tcp(..)) && tunnel.is_none() {
            let _ = c.socket().set_option(6, 1, 1); // TCP_NODELAY: every key at once
        }
        Ok(c)
    }
}

fn received(s: &std::os::unix::net::UnixStream) -> Res<OwnedFd> {
    let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut extra = rustix::net::RecvAncillaryBuffer::new(&mut space);
    let mut b = [0u8; 1];
    rustix::net::recvmsg(s, &mut [std::io::IoSliceMut::new(&mut b)], &mut extra, rustix::net::RecvFlags::CMSG_CLOEXEC | rustix::net::RecvFlags::DONTWAIT).map_err(|e| e.to_string())?;
    let fd = extra.drain().find_map(|m| match m {
        rustix::net::RecvAncillaryMessage::ScmRights(mut f) => f.next(),
        _ => None,
    });
    fd.ok_or_else(|| "libvirt gave no connection".into())
}

/// A connection to a machine elsewhere.
pub struct Remote {
    pub screen: Option<Rc<dyn Elsewhere>>,
    pub qmp: Option<Rc<Qmp>>,
    pub libvirt: Option<Libvirt>,
    pub name: String,
}

pub async fn connect(p: &Place, password: Option<&str>, run: &Path) -> Result<Remote, Wrong> {
    if let Some((l, spice)) = libvirt(&p.address) {
        let door = Door::Libvirt(l.clone());
        let screen: Rc<dyn Elsewhere> = if spice { Rc::new(Spice::connect(door, password).await?) } else { Rc::new(Vnc::connect(door.open().await?.upcast(), vec![], password).await?) };
        return Ok(Remote { screen: Some(screen), qmp: None, libvirt: Some(l), name: p.name.clone() });
    }
    let t = target(&p.address)?;
    let door = Door::new(t.clone(), &p.ssh, run).await?;
    if p.address.starts_with("spice://") {
        return Ok(Remote { screen: Some(Rc::new(Spice::connect(door, password).await?)), qmp: None, libvirt: None, name: String::new() });
    }
    let c = door.open().await?;
    // VNC and QEMU itself say something first; SPICE waits for us
    let hello = glib::future_with_timeout(Duration::from_millis(if p.ssh.is_empty() { 1500 } else { 5000 }), c.input_stream().read_bytes_future(4096, glib::Priority::DEFAULT)).await;
    let Ok(hello) = hello else {
        drop(c);
        let s = Spice::connect(door, password).await.map_err(|e| match e {
            Wrong::Password => e,
            Wrong::Other(e) => Wrong::Other(format!("Neither VNC, SPICE nor QEMU itself answers there: {e}")),
        })?;
        return Ok(Remote { screen: Some(Rc::new(s)), qmp: None, libvirt: None, name: String::new() });
    };
    let hello = hello.map_err(|e| e.to_string())?;
    if hello.starts_with(b"RFB ") {
        let v = Vnc::connect(c.upcast(), hello.to_vec(), password).await?;
        let name = clean(&v.name);
        return Ok(Remote { name, screen: Some(Rc::new(v)), qmp: None, libvirt: None });
    }
    if !hello.starts_with(b"{\"QMP\"") {
        return Err(Wrong::Other(if hello.is_empty() { "The connection was closed at once. The control socket of QEMU takes one program at a time: another one may have it".into() } else { "Something else than QEMU answers there".to_string() }));
    }
    let q = Qmp::over(c, hello.to_vec()).await?;
    let name = q.run("query-name", json!({})).await.ok().and_then(|n| Some(n["name"].as_str()?.to_string())).unwrap_or_default();
    // on this computer, and started with -display dbus,p2p=on
    if door.passes_descriptors() {
        let display = q.run("query-display-options", json!({})).await.unwrap_or_default();
        if display["type"] == "dbus" && display["p2p"] == true {
            return Ok(Remote { name, screen: None, qmp: Some(q), libvirt: None });
        }
    }
    // everywhere is also where we came from
    let from = |host: &str| match (&t, host) {
        (Target::Tcp(h, _), "" | "0.0.0.0" | "::" | "*") => h.clone(),
        (_, "" | "0.0.0.0" | "::" | "*") => "localhost".into(),
        (_, h) => h.to_string(),
    };
    let v = q.run("query-vnc", json!({})).await.unwrap_or_default();
    if v["enabled"] == true {
        let service = v["service"].as_str().unwrap_or("");
        let screen = if v["family"] == "unix" { Target::Unix(service.into()) } else {
            Target::Tcp(from(v["host"].as_str().unwrap_or("")), service.parse().map_err(|_| "QEMU has a screen without an address".to_string())?)
        };
        let v = Vnc::connect(Door::new(screen, &p.ssh, run).await?.open().await?.upcast(), vec![], password).await?;
        return Ok(Remote { name, screen: Some(Rc::new(v)), qmp: Some(q), libvirt: None });
    }
    let s = q.run("query-spice", json!({})).await.unwrap_or_default();
    if let Some(port) = s["port"].as_u64().and_then(|p| u16::try_from(p).ok()) {
        let door = Door::new(Target::Tcp(from(s["host"].as_str().unwrap_or("")), port), &p.ssh, run).await?;
        return Ok(Remote { name, screen: Some(Rc::new(Spice::connect(door, password).await?)), qmp: Some(q), libvirt: None });
    }
    Err(Wrong::Other("This QEMU shows its screen in a window of its own, and Virtuals cannot take that over. Start it with -vnc 127.0.0.1:1, or -display dbus,p2p=on".into()))
}

/// `libvirt:URI#UUID#spice` or `…#vnc`
fn libvirt(address: &str) -> Option<(Libvirt, bool)> {
    let (rest, kind) = address.strip_prefix("libvirt:")?.rsplit_once('#')?;
    let (uri, uuid) = rest.rsplit_once('#')?;
    Some((Libvirt { uri: uri.into(), uuid: uuid.into() }, kind == "spice"))
}

/// "QEMU (name)" is what QEMU calls its screen.
fn clean(n: &str) -> String {
    n.strip_prefix("QEMU (").and_then(|n| n.strip_suffix(')')).unwrap_or(n).to_string()
}

/// A QEMU that runs here and that we did not start.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub pid: u32,
    pub place: Place,
    /// what has it, in words
    pub by: String,
}

/// Every QEMU of this computer that is not ours, also those that cannot be
/// opened (without an address). Reads /proc: not on the main thread.
pub fn running(own: &Path) -> Vec<Found> {
    let mut v: Vec<Found> = std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| {
        let pid: u32 = e.file_name().to_str()?.parse().ok()?;
        let args = std::fs::read(e.path().join("cmdline")).ok()?;
        let args: Vec<String> = args.split(|b| *b == 0).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
        let program = args.first()?.rsplit('/').next()?;
        if !program.starts_with("qemu-system-") && program != "qemu-kvm" {
            return None;
        }
        use std::os::unix::fs::MetadataExt;
        let uid = e.metadata().ok()?.uid();
        let mine = uid == rustix::process::getuid().as_raw();
        // Boxes from Flathub has a libvirt of its own, in its own small world
        let uri = if !mine { "qemu:///system".to_string() } else {
            let at = ["virtqemud-sock", "libvirt-sock"].iter().map(|n| format!("/proc/{pid}/root/run/user/{uid}/libvirt/{n}")).find(|p| Path::new(p).exists());
            at.map_or("qemu:///session".into(), |p| format!("qemu:///session?socket={p}"))
        };
        let (place, by) = described(&args, own, &uri, mine)?;
        Some(Found { pid, place, by })
    }).collect();
    v.sort_by(|a, b| (&a.place.name, a.pid).cmp(&(&b.place.name, b.pid)));
    v
}

fn described(args: &[String], own: &Path, uri: &str, mine: bool) -> Option<(Place, String)> {
    let all = |names: &'static [&'static str]| args.iter().zip(args.iter().skip(1)).filter(move |(k, _)| k.starts_with('-') && names.contains(&k.trim_start_matches('-'))).map(|(_, v)| v.as_str());
    let first = |v: &str| v.split(',').next().unwrap_or("").to_string();
    let part = |v: &str, name: &str| v.split(',').find_map(|p| p.strip_prefix(name)?.strip_prefix('=').map(String::from));
    let mut names: Vec<String> = all(&["name"]).map(|n| part(n, "guest").unwrap_or_else(|| first(n))).collect();
    let name = names.pop().unwrap_or_else(|| "QEMU".into());
    let qmp = all(&["qmp", "qmp-pretty"]).map(first).find(|a| a.starts_with("unix:") || a.starts_with("tcp:"));
    if qmp.as_ref().is_some_and(|q| Path::new(q.trim_start_matches("unix:")).starts_with(own)) {
        return None;
    }
    let vnc = all(&["vnc"]).next();
    let spice = all(&["spice"]).next();
    // libvirt holds the control socket, and names it like this
    if all(&["chardev"]).any(|c| c.contains("id=charmonitor")) {
        let by = if !mine { "virt-manager (system)" } else if uri.contains("/proc/") && args.iter().any(|a| a.contains("gnome-boxes") || a.contains("org.gnome.Boxes")) { "GNOME Boxes" } else { "libvirt" };
        let uuid = all(&["uuid"]).next().unwrap_or("");
        let address = match (spice, vnc) {
            _ if uuid.is_empty() => String::new(),
            (Some(_), _) => format!("libvirt:{uri}#{uuid}#spice"),
            (None, Some(_)) => format!("libvirt:{uri}#{uuid}#vnc"),
            _ => String::new(),
        };
        return Some((Place { name, address, ..Place::default() }, by.into()));
    }
    let spice = spice.and_then(|s| {
        if part(s, "unix").is_some_and(|u| u == "on") || s.split(',').any(|p| p == "unix") {
            return part(s, "addr").map(|a| format!("spice://{a}"));
        }
        let host = part(s, "addr").filter(|a| !matches!(a.as_str(), "" | "0.0.0.0" | "::")).unwrap_or_else(|| "localhost".into());
        part(s, "port").filter(|p| p != "0").map(|p| if host.contains(':') { format!("spice://[{host}]::{p}") } else { format!("spice://{host}::{p}") })
    });
    // the control socket is better: it knows the screen, and can pause and so on
    let address = qmp.filter(|_| mine).or(vnc.map(first).filter(|a| a != "none" && !a.is_empty())).or(spice).unwrap_or_default();
    Some((Place { name, address, ..Place::default() }, if mine { "QEMU".into() } else { "QEMU of another user".into() }))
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
        let d = |s: &str| described(&a(s), own, "qemu:///session", true).map(|(p, by)| (p.name, p.address, by));
        let r = |n: &str, a: &str, b: &str| Some((n.to_string(), a.to_string(), b.to_string()));
        assert_eq!(d("qemu -name guest=Web,debug-threads=on -vnc 127.0.0.1:3,password=on"), r("Web", "127.0.0.1:3", "QEMU"));
        assert_eq!(d("qemu -vnc :1 -qmp unix:/tmp/q,server=on"), r("QEMU", "unix:/tmp/q", "QEMU"));
        assert_eq!(d("qemu -name x -qmp unix:/run/user/1/splash-virtuals/a/qmp,server=on"), None);
        assert_eq!(d("qemu -name x -spice port=5930,addr=127.0.0.1,disable-ticketing=on"), r("x", "spice://127.0.0.1::5930", "QEMU"));
        assert_eq!(d("qemu -spice unix=on,addr=/tmp/s,disable-ticketing=on"), r("QEMU", "spice:///tmp/s", "QEMU"));
        // a window of its own: found, but not to be opened
        assert_eq!(d("qemu -name x -display gtk"), r("x", "", "QEMU"));
        // as libvirt starts them, for virt-manager and Boxes
        let v = "qemu -name guest=fedora,debug-threads=on -uuid 1-2 -chardev socket,id=charmonitor,fd=23,server=on,wait=off -mon chardev=charmonitor,id=monitor,mode=control -spice port=0,disable-ticketing=on,seamless-migration=on";
        assert_eq!(d(v), r("fedora", "libvirt:qemu:///session#1-2#spice", "libvirt"));
        assert_eq!(libvirt("libvirt:qemu:///session?socket=/proc/1/x#1-2#spice"), Some((Libvirt { uri: "qemu:///session?socket=/proc/1/x".into(), uuid: "1-2".into() }, true)));
        assert_eq!(target("spice:///tmp/s"), Ok(Target::Unix("/tmp/s".into())));
        assert_eq!(target("spice://127.0.0.1::5930"), Ok(Target::Tcp("127.0.0.1".into(), 5930)));
        assert_eq!(clean("QEMU (Web)"), "Web");
    }
}
