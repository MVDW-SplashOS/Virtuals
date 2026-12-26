#!/bin/sh
# Builds the QEMU of the AppImage into FOLDER, with virglrenderer (3D), as the
# packages of SplashOS (BuildScripts/qemu, virglrenderer). Needs the libraries that
# .github/workflows/package.yml installs.
#
#   build-qemu.sh FOLDER
set -eu
version=11.2.0
sum=baae6eac4a6dbeffaff194e23f0fe7f72514480071bb2d0f0e9b70c3b4aaded5
virgl=1.3.0
virgl_sum=088040d130eaa0458a978fe7867fbfb1fcf1fdff52bf3b27a00658828bc4189f
out=$1
case $out in /*) ;; *) out=$PWD/$out ;; esac
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
curl -fsSL --retry 3 -o virgl.tar.gz "https://gitlab.freedesktop.org/virgl/virglrenderer/-/archive/$virgl/virglrenderer-$virgl.tar.gz"
echo "$virgl_sum  virgl.tar.gz" | sha256sum -c -
mkdir virgl
tar xf virgl.tar.gz -C virgl --strip-components=1
meson setup virgl/build virgl --prefix="$work/v" --libdir=lib --libexecdir=libexec --buildtype=release \
    -Dvenus=true -Ddrm-renderers=amdgpu-experimental,i915-experimental -Dvideo=true
ninja -C virgl/build install > /dev/null
export PKG_CONFIG_PATH=$work/v/lib/pkgconfig LD_LIBRARY_PATH=$work/v/lib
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
    --disable-docs --disable-gtk --disable-sdl --enable-vnc --disable-vnc-sasl --disable-vnc-jpeg --disable-curses --disable-user \
    --disable-werror --disable-jack --disable-alsa
ninja -C build
DESTDIR=$work/root ninja -C build install > /dev/null
from=$work/root/usr
rm -rf "$out"
mkdir -p "$out/bin" "$out/lib/virtuals" "$out/libexec" "$out/share/qemu"
cp "$from/bin/qemu-system-x86_64" "$from/bin/qemu-img" "$out/bin/"
cp -a "$from/lib/qemu" "$out/lib/"
cp "$work/v/libexec/virgl_render_server" "$out/libexec/"
cp -L "$work/v/lib/libvirglrenderer.so.1" "$out/lib/virtuals/"
cd "$from/share/qemu"
cp -a edk2-x86_64-code.fd edk2-x86_64-secure-code.fd edk2-licenses.txt bios*.bin vgabios*.bin kvmvapic.bin \
    linuxboot*.bin multiboot*.bin pvh.bin efi-*.rom pxe-*.rom keymaps "$out/share/qemu/"
strip --strip-unneeded "$out"/bin/* "$out"/lib/qemu/*.so
du -sh "$out"
