//! A machine that runs, or not: starting QEMU, following it, ending it. QEMU
//! is a process of its own; the app may close and finds it again by its socket.

use crate::disk::{self, Res};
use crate::host::{self, Kvm};
use crate::model::*;
use crate::qemu::{self, Place, SAVED};
use crate::qmp::Qmp;
use crate::store::Store;
use gtk::glib;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fs;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::{Rc, Weak};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Off,
    /// 0 to 1; None while it waits for the first byte
    Fetching(Option<f64>),
    /// disks are copied, a snapshot is made
    Busy(&'static str),
    Starting,
    Running,
    Paused,
    Stopping,
}

impl State {
    pub fn on(&self) -> bool {
        matches!(self, State::Running | State::Paused | State::Stopping)
    }
}

/// The last two minutes, one a second.
#[derive(Default)]
pub struct Load {
    /// part of all processors of the machine, 0 to 1
    pub cpu: VecDeque<f64>,
    /// bytes a second, read and written
    pub disk: VecDeque<(f64, f64)>,
    /// MB of this computer
    pub memory: u64,
    last: (u64, u64, u64),
}

pub struct Vm {
    pub store: Store,
    pub machine: RefCell<Machine>,
    pub state: RefCell<State>,
    pub qmp: RefCell<Option<Rc<Qmp>>>,
    pub load: RefCell<Load>,
    /// what is asked for is not what runs
    pub stale: Cell<bool>,
    /// what runs now has 3D
    three_d: Cell<bool>,
    pid: Cell<u32>,
    watchers: RefCell<Vec<Rc<dyn Fn(&Rc<Vm>)>>>,
    pub trouble: RefCell<Option<Rc<dyn Fn(&Rc<Vm>, &str)>>>,
    /// USB devices that are lent now: vendor, product, id in QEMU
    pub lent: RefCell<Vec<(u16, u16, String)>>,
}

impl Vm {
    pub fn new(store: &Store, machine: Machine) -> Rc<Vm> {
        Rc::new(Vm {
            store: store.clone(), machine: RefCell::new(machine), state: RefCell::new(State::Off), qmp: RefCell::default(), load: RefCell::default(), stale: Cell::new(false),
            three_d: Cell::new(false), pid: Cell::new(0), watchers: RefCell::default(), trouble: RefCell::default(), lent: RefCell::default(),
        })
    }

    pub fn id(&self) -> String {
        self.machine.borrow().id.clone()
    }

    pub fn name(&self) -> String {
        self.machine.borrow().name.clone()
    }

    pub fn dir(&self) -> PathBuf {
        self.store.folder(&self.machine.borrow().id)
    }

    fn sockets(&self) -> PathBuf {
        self.store.runtime(&self.machine.borrow().id)
    }

    pub fn state(&self) -> State {
        self.state.borrow().clone()
    }

    pub fn watch(&self, f: impl Fn(&Rc<Vm>) + 'static) {
        self.watchers.borrow_mut().push(Rc::new(f));
    }

    pub fn tell(self: &Rc<Self>) {
        let w = self.watchers.borrow().clone();
        w.iter().for_each(|w| w(self));
    }

    pub fn set(self: &Rc<Self>, s: State) {
        if self.state.replace(s.clone()) != s {
            self.tell();
        }
    }

    fn complain(self: &Rc<Self>, what: &str) {
        let t = self.trouble.borrow().clone();
        match t {
            Some(t) => t(self, what),
            None => glib::g_warning!("virtuals", "{}: {what}", self.name()),
        }
    }

    /// Changes the machine, on the disk too.
    pub fn change(self: &Rc<Self>, f: impl FnOnce(&mut Machine)) -> Res<()> {
        let mut m = self.machine.borrow().clone();
        f(&mut m);
        if m == *self.machine.borrow() {
            return Ok(());
        }
        self.store.save(&m)?;
        self.machine.replace(m);
        if self.state().on() {
            self.stale.set(true);
        }
        self.tell();
        Ok(())
    }

    // ---- starting

    /// Finds a machine that was left running.
    pub async fn attach(self: &Rc<Self>) -> bool {
        let socket = self.sockets().join("qmp");
        if !socket.exists() || !matches!(self.state(), State::Off) {
            return false;
        }
        self.set(State::Starting);
        let r = self.follow().await;
        if let Err(e) = &r {
            let pid = fs::read_to_string(self.sockets().join("pid")).unwrap_or_default();
            let alive = fs::read_to_string(format!("/proc/{}/comm", pid.trim())).is_ok_and(|c| c.starts_with("qemu"));
            if alive {
                // its files stay: it still has the disks
                self.set(State::Off);
                self.complain(&format!("It runs, but cannot be reached: {e}"));
            } else {
                self.gone();
            }
        }
        r.is_ok()
    }

    pub async fn start(self: &Rc<Self>) -> Res<()> {
        let saved = self.machine.borrow().saved;
        self.start_from(saved.then_some(SAVED)).await
    }

    /// `state`: a snapshot of a running machine, to go on from.
    async fn start_from(self: &Rc<Self>, state: Option<&str>) -> Res<()> {
        if !matches!(self.state(), State::Off) {
            return Ok(());
        }
        self.set(State::Starting);
        let r = self.launch(state).await;
        if r.is_err() {
            self.end_process();
            self.gone();
        }
        r
    }

    async fn launch(self: &Rc<Self>, state: Option<&str>) -> Res<()> {
        let m = self.machine.borrow().clone();
        if let Some(p) = m.problems().first() {
            return Err(p.clone());
        }
        let program = host::program("qemu-system-x86_64").ok_or("QEMU is not installed")?;
        let kvm = host::kvm() == Kvm::Ready;
        let (dir, run) = (self.dir(), self.sockets());
        let _ = fs::remove_dir_all(&run);
        fs::create_dir_all(&run).map_err(|e| e.to_string())?;
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&run, fs::Permissions::from_mode(0o700));
        for d in &m.drives {
            let p = qemu::drive_path(&dir, d);
            if !d.file.as_os_str().is_empty() && !p.exists() {
                return Err(format!("{} is not there any more. Remove it in the properties, or put it back", p.display()));
            }
        }
        if m.firmware == Firmware::Uefi && !dir.join("firmware.qcow2").exists() {
            disk::firmware(&dir.join("firmware.qcow2"), m.secure_boot)?;
        }
        if m.tpm {
            let p = host::program("swtpm").ok_or("The security chip (TPM) needs swtpm, which is not installed")?;
            let _ = fs::create_dir_all(dir.join("tpm"));
            let ok = Command::new(p).args(["socket", "--tpm2", "--daemon", "--terminate", "--tpmstate"]).arg(format!("dir={}", dir.join("tpm").display()))
                .arg("--ctrl").arg(format!("type=unixio,path={}", run.join("tpm").display()))
                .arg("--pid").arg(format!("file={}", run.join("tpm.pid").display()))
                .arg("--log").arg(format!("file={},level=1", dir.join("tpm.log").display())).process_group(0).status();
            if !ok.is_ok_and(|s| s.success()) {
                return Err("The security chip (TPM) did not start; see tpm.log in the folder of the machine".into());
            }
        }
        let (usb, missing) = self.plugged(&m).await;
        // the network cards of the machine in the network of this computer
        let mut taps = vec![];
        for (i, n) in m.nics.iter().enumerate().filter(|(_, n)| n.net == Net::Bridged) {
            let place = helper(&["bridge", &n.link, &n.mac]).await?;
            let f = fs::OpenOptions::new().read(true).write(true).open(place.trim()).map_err(|e| format!("The network {}: {e}", n.link))?;
            let _ = rustix::io::fcntl_setfd(&f, rustix::io::FdFlags::empty());
            taps.push((i, f));
        }
        let place = Place {
            dir: dir.clone(), run: run.clone(), kvm, firmware: host::firmware_dir().ok_or("The firmware of QEMU is not installed")?, usb,
            smbd: std::path::Path::new("/usr/sbin/smbd").exists(), taps: taps.iter().map(|(i, f)| (*i, f.as_raw_fd())).collect(), hold: state.is_some(), native: host::native_gpu(),
        };
        let args = qemu::command(&m, &place);
        let log = fs::File::create(dir.join("qemu.log")).map_err(|e| e.to_string())?;
        let mut c = Command::new(&program);
        // (its own group: Ctrl+C in a terminal is for the app)
        c.args(&args).current_dir(&dir).stdin(Stdio::null()).stdout(log.try_clone().map_err(|e| e.to_string())?).stderr(log).process_group(0);
        if let Some(p) = host::render_server() {
            c.env("RENDER_SERVER_EXEC_PATH", p);
        }
        let child = c.spawn().map_err(|e| format!("QEMU did not start: {e}"))?;
        drop(taps);
        self.pid.set(child.id());
        self.wait_for(child);
        // QEMU opens the socket when all is well; a saved state can take long to read
        let socket = run.join("qmp");
        for _ in 0..600 {
            if self.pid.get() == 0 {
                return Err(self.last_words());
            }
            if socket.exists() && self.follow().await.is_ok() {
                let q = self.qmp.borrow().clone();
                if let (Some(q), Some(tag)) = (q, state) {
                    // (which disk has the memory is said: QEMU would look in the first)
                    let nodes = self.nodes_with(tag);
                    let first = nodes.first().ok_or("The saved state is gone")?;
                    q.job("snapshot-load", json!({"tag": tag, "vmstate": first, "devices": nodes})).await?;
                    if tag == SAVED {
                        // on the disk it is of no use any more
                        self.change(|m| m.saved = false)?;
                        let _ = q.job("snapshot-delete", json!({"tag": tag, "devices": nodes})).await;
                    }
                    q.run("cont", json!({})).await?;
                }
                self.stale.set(false);
                self.tell();
                if !missing.is_empty() {
                    self.complain(&format!("Not connected: {}", missing.join(", ")));
                }
                return Ok(());
            }
            glib::timeout_future(Duration::from_millis(100)).await;
        }
        Err("QEMU does not answer".into())
    }

    /// The process is ours: collect it when it ends.
    fn wait_for(self: &Rc<Self>, mut child: std::process::Child) {
        let me = Rc::downgrade(self);
        let pid = child.id();
        glib::spawn_future_local(async move {
            let _ = gtk::gio::spawn_blocking(move || child.wait()).await;
            if let Some(v) = me.upgrade().filter(|v| v.pid.get() == pid) {
                v.pid.set(0);
                if v.state().on() {
                    v.ended();
                }
            }
        });
    }

    fn last_words(&self) -> String {
        let s = fs::read_to_string(self.dir().join("qemu.log")).unwrap_or_default();
        let l = s.lines().filter(|l| !l.contains("warning:")).next_back().unwrap_or("QEMU stopped at once");
        l.split_once("qemu-system-x86_64: ").map_or(l, |x| x.1).to_string()
    }

    async fn follow(self: &Rc<Self>) -> Res<()> {
        let q = Qmp::connect(&self.sockets().join("qmp")).await?;
        let me = Rc::downgrade(self);
        q.listen(move |event, data| if let Some(v) = me.upgrade() { v.event(event, data) });
        let status = q.run("query-status", json!({})).await?;
        if self.pid.get() == 0 {
            self.pid.set(fs::read_to_string(self.sockets().join("pid")).ok().and_then(|p| p.trim().parse().ok()).unwrap_or(0));
        }
        self.qmp.replace(Some(q));
        self.load.take();
        let cmd = fs::read(format!("/proc/{}/cmdline", self.pid.get())).unwrap_or_default();
        self.three_d.set(String::from_utf8_lossy(&cmd).contains("virtio-vga-gl"));
        self.set(if status["running"] == true { State::Running } else { State::Paused });
        self.measure();
        Ok(())
    }

    fn event(self: &Rc<Self>, event: &str, data: &Value) {
        match event {
            "STOP" => self.set(State::Paused),
            "RESUME" => self.set(State::Running),
            "BLOCK_IO_ERROR" => {
                let why = data["reason"].as_str().unwrap_or("");
                self.complain(if data["nospace"] == true { "The disk of this computer is full. The machine waits; make room and let it go on" } else { why });
            }
            // after installing the disc is not needed first any more
            "RESET" if data["guest"] == true && self.machine.borrow().boot_disc && self.installed() => {
                let stale = self.stale.get();
                let _ = self.change(|m| m.boot_disc = false);
                self.stale.set(stale);
            }
            "" => self.ended(),
            _ => {}
        }
    }

    /// Something was put on the disk: more than an empty qcow2 with a table.
    pub fn installed(&self) -> bool {
        use std::os::unix::fs::MetadataExt;
        let (m, dir) = (self.machine.borrow(), self.dir());
        m.drives.iter().filter(|d| !d.cdrom).any(|d| fs::metadata(qemu::drive_path(&dir, d)).is_ok_and(|f| f.blocks() * 512 > 500 << 20))
    }

    fn ended(self: &Rc<Self>) {
        if !self.state().on() {
            return;
        }
        if self.machine.borrow().boot_disc && self.installed() {
            let _ = self.change(|m| m.boot_disc = false);
        }
        self.gone();
    }

    fn gone(self: &Rc<Self>) {
        self.qmp.take();
        self.lent.take();
        self.stale.set(false);
        self.pid.set(0);
        let _ = fs::remove_dir_all(self.sockets());
        self.set(State::Off);
    }

    /// Of a start that did not work; QEMU itself is always ours then.
    fn end_process(&self) {
        if let Some(p) = rustix::process::Pid::from_raw(self.pid.get() as i32) {
            let _ = rustix::process::kill_process(p, rustix::process::Signal::KILL);
        }
        // the TPM ends by itself when QEMU has connected to it, not before
        let t = fs::read_to_string(self.sockets().join("tpm.pid")).ok().and_then(|p| p.trim().parse().ok()).and_then(rustix::process::Pid::from_raw);
        if let Some(p) = t {
            let _ = rustix::process::kill_process(p, rustix::process::Signal::TERM);
        }
    }

    // ---- while it runs

    pub async fn run(&self, command: &str, arguments: Value) -> Res<Value> {
        let q = self.qmp.borrow().clone().ok_or("The machine is off")?;
        q.run(command, arguments).await
    }

    pub async fn pause(&self) -> Res<()> {
        let c = if self.state() == State::Paused { "cont" } else { "stop" };
        self.run(c, json!({})).await.map(drop)
    }

    /// As with the button of a computer; the system may ask or ignore it.
    pub async fn shut_down(self: &Rc<Self>) -> Res<()> {
        if self.state() == State::Paused {
            self.run("cont", json!({})).await?;
        }
        self.run("system_powerdown", json!({})).await.map(drop)
    }

    pub async fn restart(&self) -> Res<()> {
        self.run("system_reset", json!({})).await.map(drop)
    }

    pub async fn force_off(self: &Rc<Self>) -> Res<()> {
        self.set(State::Stopping);
        // (the connection ends before or after the answer)
        let pid = self.pid.get();
        if glib::future_with_timeout(Duration::from_secs(4), self.run("quit", json!({}))).await.is_err() && pid != 0 && self.pid.get() == pid {
            // QEMU itself hangs
            if let Some(p) = rustix::process::Pid::from_raw(pid as i32) {
                let _ = rustix::process::kill_process(p, rustix::process::Signal::KILL);
            }
        }
        Ok(())
    }

    /// Keys at once, as Ctrl+Alt+Delete.
    pub async fn keys(&self, keys: &[u32]) -> Res<()> {
        let k: Vec<Value> = keys.iter().map(|k| json!({"type": "number", "data": k})).collect();
        self.run("send-key", json!({"keys": k})).await.map(drop)
    }

    /// Another disc, or none.
    pub async fn disc(self: &Rc<Self>, drive: usize, file: PathBuf) -> Res<()> {
        if self.state().on() {
            let id = format!("disk{drive}");
            if file.as_os_str().is_empty() {
                self.run("blockdev-open-tray", json!({"id": id, "force": true})).await?;
                let _ = self.run("blockdev-remove-medium", json!({"id": id})).await;
                self.run("blockdev-close-tray", json!({"id": id})).await?;
            } else {
                // (the format is said, not guessed)
                self.run("blockdev-change-medium", json!({"id": id, "filename": file, "format": qemu::format(&file), "force": true, "read-only-mode": "read-only"})).await?;
            }
        }
        let stale = self.stale.get();
        self.change(|m| if let Some(d) = m.drives.get_mut(drive) { d.file = file })?;
        self.stale.set(stale);
        self.tell();
        Ok(())
    }

    pub async fn screenshot(&self, to: &std::path::Path) -> Res<()> {
        self.run("screendump", json!({"filename": to, "format": "png"})).await.map(drop)
    }

    // ---- USB

    /// The devices of the machine that are there now, after asking for them.
    async fn plugged(&self, m: &Machine) -> (Vec<(u32, u32)>, Vec<String>) {
        let there = host::usb_devices();
        let (mut now, mut missing, mut lent) = (vec![], vec![], vec![]);
        for u in &m.usb {
            match there.iter().find(|d| d.id.vendor == u.vendor && d.id.product == u.product) {
                Some(d) if lend(d.bus, d.device).await.is_ok() => {
                    lent.push((u.vendor, u.product, format!("host{}", now.len())));
                    now.push((d.bus, d.device));
                }
                _ => missing.push(u.name.clone()),
            }
        }
        self.lent.replace(lent);
        (now, missing)
    }

    pub async fn plug(self: &Rc<Self>, d: &host::UsbDevice) -> Res<()> {
        lend(d.bus, d.device).await?;
        let id = format!("usb{:04x}{:04x}{}", d.id.vendor, d.id.product, d.device);
        self.run("device_add", json!({"driver": "usb-host", "bus": "usb.0", "id": id, "hostbus": d.bus, "hostaddr": d.device})).await?;
        self.lent.borrow_mut().push((d.id.vendor, d.id.product, id));
        Ok(())
    }

    pub async fn unplug(self: &Rc<Self>, vendor: u16, product: u16) -> Res<()> {
        let Some(i) = self.lent.borrow().iter().position(|l| (l.0, l.1) == (vendor, product)) else { return Ok(()) };
        let id = self.lent.borrow()[i].2.clone();
        self.run("device_del", json!({"id": id})).await?;
        self.lent.borrow_mut().remove(i);
        Ok(())
    }

    // ---- snapshots

    /// What is in a snapshot: the disks that can hold one, and the firmware.
    fn files(&self) -> Vec<(String, PathBuf)> {
        let (m, dir) = (self.machine.borrow(), self.dir());
        let mut v: Vec<_> = m.drives.iter().enumerate().filter(|(_, d)| !d.cdrom && !d.read_only).map(|(i, d)| (format!("drive{i}"), qemu::drive_path(&dir, d))).collect();
        if m.firmware == Firmware::Uefi {
            v.push(("vars".into(), dir.join("firmware.qcow2")));
        }
        v
    }

    fn nodes(&self) -> Vec<String> {
        self.files().into_iter().map(|f| f.0).collect()
    }

    fn can_snapshot(&self) -> Res<()> {
        let f = self.files();
        if !f.iter().any(|f| f.0 != "vars") {
            return Err("There is no disk to make a snapshot of".into());
        }
        if self.state().on() && self.three_d.get() {
            return Err("A running machine with 3D acceleration cannot be saved: what is on the graphics card stays there. Shut it down first, or switch 3D off".into());
        }
        match f.iter().find(|f| qemu::format(&f.1) != "qcow2") {
            Some(f) => Err(format!("{} cannot hold snapshots; only disks in the format qcow2 can", f.1.file_name().unwrap_or_default().to_string_lossy())),
            None => Ok(()),
        }
    }

    pub fn snapshots(&self) -> Vec<disk::Snapshot> {
        let Some(f) = self.files().into_iter().find(|f| f.0 != "vars") else { return vec![] };
        let mut s = disk::info(&f.1).map(|i| i.snapshots).unwrap_or_default();
        s.retain(|s| s.name != SAVED);
        s.sort_by_key(|s| -s.date_sec);
        s
    }

    /// Of a running machine with everything that is open in it.
    pub async fn take_snapshot(self: &Rc<Self>, name: &str) -> Res<()> {
        self.can_snapshot()?;
        if self.snapshots().iter().any(|s| s.name == name) || name == SAVED {
            return Err("There is a snapshot with this name".into());
        }
        let before = self.state();
        self.set(State::Busy("Taking a snapshot…"));
        let r = async {
            let q = self.qmp.borrow().clone();
            match q {
                Some(q) => {
                    let nodes = self.nodes();
                    q.job("snapshot-save", json!({"tag": name, "vmstate": nodes[0], "devices": nodes})).await?;
                }
                None => self.each(name, "-c").await?,
            }
            self.keep_tpm(name)
        }.await;
        self.set(self.now(before));
        r
    }

    /// The state before something that took a while: it may have ended.
    fn now(&self, before: State) -> State {
        if before.on() && self.qmp.borrow().is_none() { State::Off } else { before }
    }

    async fn each(&self, name: &str, what: &'static str) -> Res<()> {
        let (files, name) = (self.files(), name.to_string());
        gtk::gio::spawn_blocking(move || {
            for (i, f) in files.iter().enumerate() {
                // a disk that came later has nothing to go back to
                if what == "-a" && !disk::info(&f.1).is_ok_and(|i| i.snapshots.iter().any(|s| s.name == name)) {
                    continue;
                }
                if let Err(e) = disk::snapshot(&f.1, what, &name) {
                    // half a snapshot is none
                    if what == "-c" {
                        files[..i].iter().for_each(|f| drop(disk::snapshot(&f.1, "-d", &name)));
                    }
                    // (an older snapshot may be from before a disk was added)
                    if what != "-d" {
                        return Err(e);
                    }
                }
            }
            Ok(())
        }).await.unwrap_or(Err("It went wrong".into()))
    }

    /// Back to a snapshot; one of a running machine goes on where it was.
    pub async fn restore(self: &Rc<Self>, s: &disk::Snapshot) -> Res<()> {
        self.can_snapshot()?;
        let live = s.vm_state_size > 0;
        if self.state().on() {
            self.force_off().await?;
            for _ in 0..100 {
                if self.state() == State::Off {
                    break;
                }
                glib::timeout_future(Duration::from_millis(100)).await;
            }
        }
        if self.state() != State::Off {
            return Err("The machine does not stop".into());
        }
        self.set(State::Busy("Going back to the snapshot…"));
        let r = self.each(&s.name, "-a").await.and_then(|_| self.tpm_back(&s.name));
        self.set(State::Off);
        r?;
        let _ = self.change(|m| m.saved = false);
        if !live {
            return Ok(());
        }
        self.start_from(Some(&s.name)).await.map_err(|e| format!("The disks are back as they were, but the machine has to start anew: {e}"))
    }

    /// The disks that have this snapshot; one may have come later.
    fn nodes_with(&self, name: &str) -> Vec<String> {
        self.files().into_iter().filter(|f| disk::info(&f.1).is_ok_and(|i| i.snapshots.iter().any(|s| s.name == name))).map(|f| f.0).collect()
    }

    pub async fn delete_snapshot(self: &Rc<Self>, name: &str) -> Res<()> {
        let _ = fs::remove_dir_all(self.dir().join(tpm_copy(name)));
        let q = self.qmp.borrow().clone();
        match q {
            Some(q) => q.job("snapshot-delete", json!({"tag": name, "devices": self.nodes_with(name)})).await,
            None => self.each(name, "-d").await,
        }
    }

    /// The chip has files of its own.
    fn keep_tpm(&self, name: &str) -> Res<()> {
        if !self.machine.borrow().tpm {
            return Ok(());
        }
        copy_dir(&self.dir().join("tpm"), &self.dir().join(tpm_copy(name)))
    }

    fn tpm_back(&self, name: &str) -> Res<()> {
        let from = self.dir().join(tpm_copy(name));
        if from.exists() { copy_dir(&from, &self.dir().join("tpm")) } else { Ok(()) }
    }

    /// Everything on the disk, to go on later.
    pub async fn save(self: &Rc<Self>) -> Res<()> {
        self.can_snapshot()?;
        let q = self.qmp.borrow().clone().ok_or("The machine is off")?;
        let before = self.state();
        self.set(State::Busy("Saving…"));
        let nodes = self.nodes();
        let r = async {
            q.run("stop", json!({})).await?;
            q.job("snapshot-save", json!({"tag": SAVED, "vmstate": nodes[0], "devices": nodes})).await
        }.await;
        if r.is_err() {
            let _ = q.run("cont", json!({})).await;
            self.set(self.now(before));
            return r;
        }
        self.set(State::Stopping);
        self.change(|m| m.saved = true)?;
        let _ = q.run("quit", json!({})).await;
        Ok(())
    }

    /// Without its saved state: as after pulling the plug.
    pub async fn discard_saved(self: &Rc<Self>) -> Res<()> {
        self.change(|m| m.saved = false)?;
        self.each(SAVED, "-d").await
    }

    // ---- how busy it is

    fn measure(self: &Rc<Self>) {
        let me: Weak<Vm> = Rc::downgrade(self);
        let q = self.qmp.borrow().as_ref().map(Rc::downgrade);
        glib::spawn_future_local(async move {
            loop {
                glib::timeout_future_seconds(1).await;
                let Some(v) = me.upgrade() else { return };
                let same = v.qmp.borrow().as_ref().map(Rc::downgrade);
                let (Some(q), true) = (v.qmp.borrow().clone(), same.zip(q.clone()).is_some_and(|(a, b)| a.ptr_eq(&b))) else { return };
                let stats = q.run("query-blockstats", json!({})).await.unwrap_or_default();
                let sum = |k: &str| stats.as_array().into_iter().flatten().filter_map(|s| s["stats"][k].as_u64()).sum::<u64>();
                let (r, w) = (sum("rd_bytes"), sum("wr_bytes"));
                let Some((ticks, rss)) = host::usage(v.pid.get()) else { continue };
                let cpus = v.machine.borrow().cpus.max(1) as f64;
                {
                    let mut l = v.load.borrow_mut();
                    let first = l.last == (0, 0, 0);
                    let (t0, r0, w0) = std::mem::replace(&mut l.last, (ticks, r, w));
                    l.memory = rss / 1024;
                    if !first {
                        l.cpu.push_back((ticks.saturating_sub(t0) as f64 / 100. / cpus).min(1.));
                        l.disk.push_back((r.saturating_sub(r0) as f64, w.saturating_sub(w0) as f64));
                        if l.cpu.len() > 120 {
                            l.cpu.pop_front();
                            l.disk.pop_front();
                        }
                    }
                }
            }
        });
    }
}

fn tpm_copy(name: &str) -> String {
    // any name can be a file name this way
    format!("tpm-{}", name.bytes().map(|b| format!("{b:02x}")).collect::<String>().get(..200).map(String::from).unwrap_or_else(|| name.bytes().map(|b| format!("{b:02x}")).collect()))
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) -> Res<()> {
    let copy = || -> std::io::Result<()> {
        let _ = fs::remove_dir_all(to);
        fs::create_dir_all(to)?;
        for f in fs::read_dir(from)?.flatten().filter(|f| f.path().is_file()) {
            fs::copy(f.path(), to.join(f.file_name()))?;
        }
        Ok(())
    };
    copy().map_err(|e| format!("The security chip could not be copied: {e}"))
}

/// The part that needs root; polkit asks the user.
async fn helper(args: &[&str]) -> Res<String> {
    let mut a: Vec<String> = vec![host::helper().to_string_lossy().into()];
    a.extend(args.iter().map(|s| s.to_string()));
    let o = gtk::gio::spawn_blocking(move || Command::new("pkexec").args(a).output()).await;
    match o {
        Ok(Ok(o)) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into()),
        // 126: the window was closed, 127: not allowed
        Ok(Ok(o)) if matches!(o.status.code(), Some(126 | 127)) => Err("That needs the password of an administrator".into()),
        Ok(Ok(o)) => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
        _ => Err("pkexec is not installed".into()),
    }
}

async fn lend(bus: u32, device: u32) -> Res<()> {
    let node = format!("/dev/bus/usb/{bus:03}/{device:03}");
    if fs::OpenOptions::new().read(true).write(true).open(&node).is_ok() {
        return Ok(());
    }
    helper(&["usb", &bus.to_string(), &device.to_string()]).await.map(drop)
}
