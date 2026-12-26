#!/bin/sh
# Builds the QEMU of the AppImage into FOLDER, with the options of the qemu
# package of SplashOS (BuildScripts/qemu). Needs the libraries that
# .github/workflows/package.yml installs.
#
#   build-qemu.sh FOLDER
set -eu
version=11.2.0
sum=baae6eac4a6dbeffaff194e23f0fe7f72514480071bb2d0f0e9b70c3b4aaded5
out=$1
case $out in /*) ;; *) out=$PWD/$out ;; esac
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
curl -fsSL --retry 3 -o qemu.tar.xz "https://download.qemu.org/qemu-$version.tar.xz"
echo "$sum  qemu.tar.xz" | sha256sum -c -
tar xf qemu.tar.xz --strip-components=1
# QEMU finds its data and modules from where its program is, so the folder can
# be anywhere later
./configure --prefix=/usr --libdir=lib --target-list=x86_64-softmmu \
    --enable-kvm --enable-tools --enable-modules \
    --enable-dbus-display --enable-opengl --enable-virglrenderer --enable-spice-protocol \
    --enable-slirp --enable-libusb --enable-tpm --enable-virtfs --enable-seccomp --enable-gnutls \
    --enable-pipewire --enable-pa --smbd=/usr/sbin/smbd \
    --disable-docs --disable-gtk --disable-sdl --disable-vnc --disable-curses --disable-user \
    --disable-werror --disable-jack --disable-alsa
ninja -C build
DESTDIR=$work/root ninja -C build install > /dev/null
from=$work/root/usr
rm -rf "$out"
mkdir -p "$out/bin" "$out/lib" "$out/share/qemu"
cp "$from/bin/qemu-system-x86_64" "$from/bin/qemu-img" "$out/bin/"
cp -a "$from/lib/qemu" "$out/lib/"
cd "$from/share/qemu"
cp -a edk2-x86_64-code.fd edk2-x86_64-secure-code.fd edk2-licenses.txt bios*.bin vgabios*.bin kvmvapic.bin \
    linuxboot*.bin multiboot*.bin pvh.bin efi-*.rom pxe-*.rom keymaps "$out/share/qemu/"
strip --strip-unneeded "$out"/bin/* "$out"/lib/qemu/*.so
du -sh "$out"
