//! Talking to a running QEMU: one JSON per line, over a socket.

use futures_channel::oneshot;
use gtk::prelude::*;
use gtk::{gio, glib};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::IoSlice;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

type Reply = Result<Value, String>;
type Listener = Rc<dyn Fn(&str, &Value)>;

pub struct Qmp {
    connection: gio::SocketConnection,
    next: Cell<u64>,
    waiting: RefCell<HashMap<u64, oneshot::Sender<Reply>>>,
    /// events of QEMU; "" when the connection is gone
    listener: RefCell<Option<Listener>>,
    closed: Cell<bool>,
}

/// QEMU listens to one program at a time: the next one waits for this end.
impl Drop for Qmp {
    fn drop(&mut self) {
        let _ = self.connection.socket().shutdown(true, true);
    }
}

impl Qmp {
    pub async fn connect(socket: &Path) -> Result<Rc<Qmp>, String> {
        let client = gio::SocketClient::new();
        let connection = client.connect_future(&gio::UnixSocketAddress::new(socket)).await.map_err(|e| e.to_string())?;
        Qmp::over(connection, vec![]).await
    }

    /// `ahead`: what QEMU said already.
    pub async fn over(connection: gio::SocketConnection, ahead: Vec<u8>) -> Result<Rc<Qmp>, String> {
        let q = Rc::new(Qmp { connection, next: Cell::new(1), waiting: RefCell::default(), listener: RefCell::default(), closed: Cell::new(false) });
        let input = q.connection.input_stream();
        let weak = Rc::downgrade(&q);
        glib::spawn_future_local(async move {
            // (read_line_future of glib-rs aborts the program at the end)
            let mut rest = ahead;
            while let Ok(bytes) = input.read_bytes_future(1 << 16, glib::Priority::DEFAULT).await {
                if bytes.is_empty() {
                    break;
                }
                rest.extend_from_slice(&bytes);
                while let Some(end) = rest.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = rest.drain(..=end).collect();
                    let Some(q) = weak.upgrade() else { return };
                    if let Ok(v) = serde_json::from_slice::<Value>(&line) {
                        q.got(v);
                    }
                }
            }
            if let Some(q) = weak.upgrade() {
                q.closed.set(true);
                q.waiting.borrow_mut().clear();
                q.tell("", &Value::Null);
            }
        });
        glib::future_with_timeout(Duration::from_secs(8), q.run("qmp_capabilities", json!({}))).await.map_err(|_| "QEMU does not answer")??;
        Ok(q)
    }

    pub fn listen(&self, f: impl Fn(&str, &Value) + 'static) {
        self.listener.replace(Some(Rc::new(f)));
    }

    fn tell(&self, event: &str, data: &Value) {
        let l = self.listener.borrow().clone();
        if let Some(l) = l {
            l(event, data);
        }
    }

    fn got(&self, v: Value) {
        if let Some(e) = v["event"].as_str() {
            return self.tell(e, &v["data"]);
        }
        let Some(s) = v["id"].as_u64().and_then(|i| self.waiting.borrow_mut().remove(&i)) else { return };
        let _ = s.send(match v.get("error") {
            Some(e) => Err(e["desc"].as_str().unwrap_or("QEMU could not do that").to_string()),
            None => Ok(v["return"].clone()),
        });
    }

    pub async fn run(&self, command: &str, arguments: Value) -> Reply {
        self.send(command, arguments, None).await
    }

    /// The descriptor travels along with the text (SCM_RIGHTS).
    async fn send(&self, command: &str, arguments: Value, fd: Option<BorrowedFd<'_>>) -> Reply {
        if self.closed.get() {
            return Err("The machine is off".into());
        }
        let id = self.next.replace(self.next.get() + 1);
        let (tx, rx) = oneshot::channel();
        self.waiting.borrow_mut().insert(id, tx);
        let text = json!({"execute": command, "arguments": arguments, "id": id}).to_string() + "\n";
        // commands are far smaller than the buffer of the socket, so they go
        // in one piece, and never mixed with another
        let raw = self.connection.socket();
        // SAFETY: the socket is open as long as the connection we hold
        let socket = unsafe { BorrowedFd::borrow_raw(raw.as_raw_fd()) };
        let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut extra = rustix::net::SendAncillaryBuffer::new(&mut space);
        let fds = fd.map(|f| [f]);
        if let Some(f) = &fds {
            extra.push(rustix::net::SendAncillaryMessage::ScmRights(f));
        }
        match rustix::net::sendmsg(socket, &[IoSlice::new(text.as_bytes())], &mut extra, rustix::net::SendFlags::NOSIGNAL) {
            Ok(n) if n == text.len() => {}
            Ok(_) => return Err("QEMU does not listen".into()),
            Err(e) => return Err(e.to_string()),
        }
        rx.await.unwrap_or_else(|_| Err("The machine is off".into()))
    }

    /// The way in for the screen: a connection QEMU speaks D-Bus on.
    pub async fn display(&self) -> Result<gio::DBusConnection, String> {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().map_err(|e| e.to_string())?;
        self.send("getfd", json!({"fdname": "screen"}), Some(theirs.as_fd())).await?;
        self.run("add_client", json!({"protocol": "@dbus-display", "fdname": "screen", "skipauth": true})).await?;
        bus(ours.into()).await
    }

    /// Saving and loading are jobs: they go on after the answer.
    pub async fn job(&self, command: &str, mut arguments: Value) -> Result<(), String> {
        let id = format!("job{}", self.next.get());
        arguments["job-id"] = json!(id);
        self.run(command, arguments).await?;
        loop {
            glib::timeout_future(Duration::from_millis(100)).await;
            let jobs = self.run("query-jobs", json!({})).await?;
            let Some(j) = jobs.as_array().and_then(|j| j.iter().find(|j| j["id"] == id.as_str())) else { return Ok(()) };
            if j["status"] == "concluded" {
                let r = j["error"].as_str().map_or(Ok(()), |e| Err(e.to_string()));
                let _ = self.run("job-dismiss", json!({"id": id})).await;
                return r;
            }
        }
    }

    /// A command of the monitor, for people.
    pub async fn monitor(&self, line: &str) -> Result<String, String> {
        Ok(self.run("human-monitor-command", json!({"command-line": line})).await?.as_str().unwrap_or("").replace('\r', ""))
    }
}

/// D-Bus over one end of a pair of sockets; QEMU is the server.
pub async fn bus(fd: OwnedFd) -> Result<gio::DBusConnection, String> {
    // SAFETY: it is ours alone, and an open socket
    let socket = unsafe { gio::Socket::from_fd(fd) }.map_err(|e| e.to_string())?;
    let stream = socket.connection_factory_create_connection();
    let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::DELAY_MESSAGE_PROCESSING;
    gio::DBusConnection::new_future(&stream, None, flags, None).await.map_err(|e| e.to_string())
}
