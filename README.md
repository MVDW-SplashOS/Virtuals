# Virtuals

Virtual machines for SplashOS, written in Rust with GTK 4 and libadwaita. It
runs SplashOS, other Linux systems, Windows and the BSDs with
[QEMU](https://www.qemu.org) and KVM: as easy to start with as GNOME Boxes, with
the settings of VirtualBox and virt-manager in the properties of a machine.

| | |
|---|---|
| New machine | Downloads the newest image of a system from its maker and checks it, or takes an image or disk you have (.iso, .qcow2, .vmdk, .vdi, .vhd, .vhdx, .ova) |
| Processors | Number, sockets and threads, model, machines in the machine |
| Start | UEFI or BIOS, Secure Boot with the keys of Microsoft, TPM 2.0, chipset, order |
| Disks | VirtIO, SATA, NVMe, SCSI, USB; cache, larger, export; discs to change while it runs |
| Network | NAT with forwarded ports, bridged, private between machines, only this computer; several cards |
| Screen | The system gets the size of the window; full screen; OpenGL and Vulkan on the graphics card of this computer |
| Other QEMUs | Those that run on this computer are on the start page by themselves, also those of GNOME Boxes and virt-manager. On another computer: VNC, SPICE or the control socket of QEMU, also through SSH |
| Sharing | Copied text, a folder, USB devices |
| Snapshots | Of a running machine with everything open in it, or of one that is off |
| For those who know it | Own options for QEMU, its monitor, the command, the logs |

Machines are processes of their own: closing the window leaves them running,
and Virtuals finds them again. "Save and Close" writes one to the disk, to go on
later.

`splash-virtuals --start NAME` starts a machine, `splash-virtuals FILE` makes
one from an image or a disk.

## Where things are

A machine is a folder in `~/.local/share/splash-virtuals/machines`:
`machine.json` (its settings), its disks, `firmware.qcow2` (what UEFI remembers),
`tpm`, `qemu.log` and `serial.log` (a system with `console=ttyS0` writes there).
Downloads are in `images` next to it.

| File | What |
|------|------|
| `src/model.rs` | what a machine is; the format of `machine.json` |
| `src/qemu.rs` | the command line for a machine |
| `src/run.rs` | starting, following and ending it; snapshots, USB |
| `src/qmp.rs` | talking to QEMU |
| `src/display.rs` | its screen, keyboard, pointer and copied text: the D-Bus display of QEMU |
| `src/vnc.rs`, `src/spice.rs`, `src/remote.rs` | the screens of other QEMUs, finding them and getting there |
| `src/firmware.rs` | the memory of UEFI, with the keys of Secure Boot |
| `src/disk.rs`, `src/store.rs` | disks and the folders of the machines |
| `src/catalog.rs`, `data/systems.json` | systems to download |
| `src/download.rs` | downloading and checking |
| `src/helper.rs` | the only part that runs as root, through polkit: lends a USB device or a place on a network card. As the user: talks to libvirt |
| `src/gui/` | the windows |

## 3D

A machine draws with the graphics card of this computer, while this computer
goes on using it: no card is given away. Linux has the driver for that
(virtio-gpu), and its Mesa sends out what programs draw:

| In the machine | How |
|---|---|
| virgl | OpenGL as commands, for every card and every Linux |
| venus | Vulkan as commands |
| native | the driver of the real card itself (radeonsi, radv; iris, anv), nearly as fast as outside. AMD and Intel, experimental |

The picture never leaves the card: QEMU hands it over as a dmabuf and GTK shows
it. SplashOS has all three, inside and outside. New Linux machines have 3D on when
there is a card that is known to work. A machine with it cannot be saved while it
runs, because nobody can save what is on the card. Without 3D the picture is in
memory that QEMU and Virtuals share.

## Machines of other programs

Every 3 seconds the start page looks in `/proc` for QEMUs that something else
started, and reads from their command where their screen is. Machines of libvirt
(GNOME Boxes, also the one from Flathub, and virt-manager) have no address: libvirt
hands out a connection to them. `splash-virtuals-helper libvirt` asks for it, with
the `libvirt.so.0` of the system. SPICE shows one program at a time, so opening a
machine here closes its picture in Boxes; it goes on running. A QEMU with a window
of its own is listed but cannot be opened.

Sound comes along (SPICE only). Not in the SPICE client: the microphone, USB, dragging files, TLS, and packed pictures (it
asks for plain ones). Windows with the old QXL driver may not be drawn completely.

For its own machines Virtuals uses no libvirt and no SPICE: QEMU runs as the user, one process for each
machine.

## The catalog

`data/systems.json` has no versions. An address is a list of pieces; one that
starts with `~` is a pattern, and the newest link on the page so far that fits
it is taken. `sums` is the file with checksums next to the image: an entry
without one is not accepted. `cargo test --test online -- --ignored` asks all
servers whether everything is still there.

Microsoft gives Windows only on its website: Virtuals opens it, and goes on as
soon as the image is in Downloads.

## On other Linux systems

`Virtuals-x86_64.AppImage`, on the
[releases page](https://github.com/MVDW-SplashOS/Virtuals/releases), is made on every push. Make it
executable and start it: QEMU, swtpm and the firmware are in it. They are copied
once to `~/.local/share/splash-virtuals/runtime` (about 100 MB), because machines
go on when the app is closed. It needs glibc 2.41 or newer (Debian 13, Ubuntu
25.04, Fedora 42) and `curl` for downloads. Programs like Gear Lever can update
it. `packaging/appimage` makes it.

## What it needs

`qemu-system-x86_64` with `dbus-display`, `slirp`, `tpm` and `spice-protocol`
(only its headers, for copied text), `qemu-img`, `swtpm`, `curl`. For bridged networks and
USB: polkit, iproute2 and acl. A kernel with KVM, or machines are very slow.
In the machine, `spice-vdagent` is needed for copied text. Windows installs
without extra drivers; with those of
[virtio-win](https://github.com/virtio-win/virtio-win-pkg-scripts) VirtIO disks,
networks and screens work too.

## Building

```sh
cargo build --release
```

Needs GTK 4.14+ and libadwaita 1.5+. On SplashOS that libadwaita is
[SplashAdwaita](https://github.com/MVDW-SplashOS/SplashAdwaita), a drop-in
replacement: the app gets the SplashOS look from it.

`packaging/` is the SplashBuilder recipe. `.github/workflows/package.yml`
publishes the source tarball with the vendored crates as `v<version>`.

## Tests

```sh
cargo test --lib --bins
env -u WAYLAND_DISPLAY GDK_BACKEND=x11 xvfb-run -a cargo test --test gui
```

The GUI test opens the real windows and runs real machines, also without KVM.
`SPLASH_VIRTUALS_QEMU=<prefix>` takes another QEMU, `SPLASH_SHOTS=<dir>` saves
pictures, `TEST_ISO=<file>` starts a system in it.

## License

GPL-3.0-or-later. The certificates in `data/keys` are those of
[Microsoft](https://github.com/microsoft/secureboot_objects).
