#!/bin/sh
# Builds target/vidcut_<version>_amd64.deb. Run from anywhere: ./packaging/build-deb.sh
# Needs: cargo, dpkg-dev (for dpkg-shlibdeps and dpkg-deb).
set -eu

cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
ARCH=$(dpkg --print-architecture)
PKG=target/deb/vidcut_${VERSION}_${ARCH}

cargo build --release --locked

rm -rf "$PKG"
install -Dm755 target/release/vidcut "$PKG/usr/bin/vidcut"
strip "$PKG/usr/bin/vidcut"
install -Dm644 packaging/io.github.triqstr.VidCut.desktop "$PKG/usr/share/applications/io.github.triqstr.VidCut.desktop"
install -Dm644 packaging/io.github.triqstr.VidCut.svg "$PKG/usr/share/icons/hicolor/scalable/apps/io.github.triqstr.VidCut.svg"
install -Dm644 packaging/vidcut-mime.xml "$PKG/usr/share/mime/packages/vidcut.xml"
install -Dm644 packaging/copyright "$PKG/usr/share/doc/vidcut/copyright"
install -Dm644 README.md "$PKG/usr/share/doc/vidcut/README.md"

# Work out which system libraries the program needs.
mkdir -p "$PKG/DEBIAN" target/deb/shlibs/debian
touch target/deb/shlibs/debian/control
LIBS=$(cd target/deb/shlibs && dpkg-shlibdeps -O "../../../$PKG/usr/bin/vidcut" 2>/dev/null | sed -n 's/^shlibs:Depends=//p')

# Plugins that GStreamer loads at run time (not visible as linked libraries).
PLUGINS="gstreamer1.0-plugins-base, gstreamer1.0-plugins-good, gstreamer1.0-plugins-bad, gstreamer1.0-plugins-ugly, gstreamer1.0-libav"

SIZE=$(du -sk "$PKG/usr" | cut -f1)
cat > "$PKG/DEBIAN/control" <<CONTROL
Package: vidcut
Version: ${VERSION}
Architecture: ${ARCH}
Maintainer: Triqstr <Triqstr@users.noreply.github.com>
Installed-Size: ${SIZE}
Depends: ${LIBS}, ${PLUGINS}, curl
Recommends: gstreamer1.0-pulseaudio | gstreamer1.0-pipewire | gstreamer1.0-alsa, pkexec | policykit-1
Section: video
Priority: optional
Homepage: https://github.com/Triqstr/vidcut
Description: simple video editor for MP4 video and MP3 audio
 Ward's Video Editor imports MP4 video and MP3 audio, lets you separate a video's
 sound from its picture, cut, delete sections, close the gaps, and
 export the result as an MP4 file.
CONTROL

dpkg-deb --build --root-owner-group "$PKG" "target/vidcut_${VERSION}_${ARCH}.deb"
echo "Built target/vidcut_${VERSION}_${ARCH}.deb"
