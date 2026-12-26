#!/bin/sh
# Packs Virtuals as an AppImage, for systems other than SplashOS.
#
#   build-appimage.sh QEMU_DIR [OUTPUT]
#
# QEMU_DIR: what build-qemu.sh made. The release build of the app has to be in
# target/release. Also needed: swtpm (the one of this system is packed),
# patchelf, appimagetool (APPIMAGETOOL=, or on PATH).
#
# In it: the app with GTK, and in usr/lib/virtuals-qemu QEMU, swtpm and the
# helper with their own libraries. The app copies that second part to
# ~/.local/share/splash-virtuals/runtime (src/host.rs): machines go on after the
# app closed, when the AppImage is no longer mounted, and root cannot look into
# it. Libraries every system has are not packed (excludelist and below). glibc
# is the system's: it has to be at least as new as that of the build machine.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
qemu=$1
out=${2:-Virtuals-x86_64.AppImage}
case $out in /*) ;; *) out=$PWD/$out ;; esac
tool=${APPIMAGETOOL:-appimagetool}
id=com.splashos.Virtuals

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
app=$work/Virtuals.AppDir
share=$app/usr/share
vm=$app/usr/lib/virtuals-qemu
mkdir -p "$app/usr/bin" "$app/usr/lib/virtuals" "$share/applications" "$share/glib-2.0/schemas" \
    "$share/icons/hicolor/scalable/apps" "$share/icons/hicolor/256x256/apps" "$share/icons/Adwaita"
cp -a "$qemu" "$vm"
mkdir -p "$vm/libexec" "$vm/lib/virtuals"
install -m755 "$repo/target/release/splash-virtuals" "$app/usr/bin/"
install -m755 "$repo/target/release/splash-virtuals-helper" "$vm/libexec/"
install -m755 "$(command -v swtpm)" "$vm/bin/"

# what stays the system's, besides the excludelist: what its graphics drivers
# are built against, and PipeWire, which loads plugins of its own version. (The
# loader of Vulkan is packed: GTK needs it to start and SplashOS has none.)
skip=$work/skip
sed 's/[[:space:]]*#.*//; /^$/d' "$here/excludelist" > "$skip"
cat >> "$skip" << 'EOF'
libgdk_pixbuf-2.0.so.0
libpipewire-0.3.so.0
libsystemd.so.0
libudev.so.1
libgbm.so.1
libdrm.so.2
libstdc++.so.6
libgcc_s.so.1
libwayland-client.so.0
libwayland-cursor.so.0
libwayland-egl.so.1
libwayland-server.so.0
libexpat.so.1
libz.so.1
libzstd.so.1
libdbus-1.so.3
libxkbcommon.so.0
EOF
# libraries DIR FILE…: what the files need goes into DIR
libraries() {
    dir=$1
    shift
    for f in "$@"; do ldd "$f" | awk '/=> \// {print $1, $3}'; done | sort -u | while read -r name path; do
        grep -qxF "$name" "$skip" || [ -e "$dir/$name" ] || cp -L "$path" "$dir/$name"
    done
    chmod 755 "$dir"/*
    # found from where they are: nothing leaks into programs the app opens
    for f in "$dir"/*; do patchelf --set-rpath '$ORIGIN' "$f"; done
}
libraries "$app/usr/lib/virtuals" "$app/usr/bin/splash-virtuals"
patchelf --set-rpath '$ORIGIN/../lib/virtuals' "$app/usr/bin/splash-virtuals"
# (our own virglrenderer is there already; it opens the loader of Vulkan by name)
cp -L "$(ldconfig -p | awk '/libvulkan.so.1 .*x86-64/ {print $NF; exit}')" "$vm/lib/virtuals/"
LD_LIBRARY_PATH="$vm/lib/virtuals" libraries "$vm/lib/virtuals" "$vm"/bin/* "$vm"/lib/qemu/*.so "$vm/libexec/virgl_render_server" "$vm/lib/virtuals/libvirglrenderer.so.1"
patchelf --set-rpath '$ORIGIN/../lib/virtuals' "$vm/libexec/virgl_render_server"
patchelf --set-rpath '$ORIGIN/../lib/virtuals' "$vm"/bin/*
patchelf --set-rpath '$ORIGIN/../virtuals' "$vm"/lib/qemu/*.so
# another build is another folder on the computer
(cd "$vm" && find . -type f | sort | xargs sha256sum | sha256sum | cut -c1-16) > "$work/stamp"
mv "$work/stamp" "$vm/stamp"

cp /usr/share/glib-2.0/schemas/org.gtk.gtk4.*.gschema.xml "$share/glib-2.0/schemas/"
glib-compile-schemas "$share/glib-2.0/schemas"
cp -a /usr/share/icons/Adwaita/index.theme /usr/share/icons/Adwaita/symbolic "$share/icons/Adwaita/"
cp /usr/share/icons/hicolor/index.theme "$share/icons/hicolor/"
install -m644 "$repo/data/$id.svg" "$share/icons/hicolor/scalable/apps/"
install -m644 "$repo/data/$id.png" "$share/icons/hicolor/256x256/apps/"
install -m644 "$repo/data/$id.desktop" "$share/applications/"
cp "$repo/data/$id.desktop" "$repo/data/$id.png" "$app/"
ln -s "$id.png" "$app/.DirIcon"
install -m755 "$here/AppRun" "$app/AppRun"

# (where AppImage updaters, as Gear Lever, find the next one)
rm -f "$out.part"
ARCH=x86_64 "$tool" --no-appstream -u "gh-releases-zsync|MVDW-SplashOS|Virtuals|latest-pre|$(basename "$out").zsync" "$app" "$out.part"
mv -f "$out.part" "$out"
rm -f "$out.part.zsync"
zsyncmake -q -u "$(basename "$out")" -o "$out.zsync" "$out"
ls -l "$out" "$out.zsync"
