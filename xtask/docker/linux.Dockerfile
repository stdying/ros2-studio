# Linux build environment for the desktop app (task P0-03), modelled on tdesktop's
# Telegram/build/docker/centos_env: Rocky Linux 8 (glibc 2.28) + gcc-toolset, so the
# binaries run on old distributions too.
#
# Besides the toolchain, the image holds what the release binary links statically
# (everything in /usr/local/lib = LIBRARY_PATH; apps/desktop-qt/build_static_qt.rs puts
# it ahead of the system's shared libraries):
# the X11 client libraries Qt's xcb support uses: the libxcb extensions, xcb-util and
# friends, libxkbcommon (tdesktop's versions). libstdc++ and libgcc are linked statically
# too (build_static_qt.rs, from gcc-toolset). What cannot be linked statically stays
# shared: glibc, libxcb (core), libX11, GL/EGL, drm, wayland, fontconfig, freetype, glib.
#
# The static Qt is built by `cargo xtask prepare` into the mounted Libraries directory;
# its cache key includes a hash of this file, so Qt is rebuilt when the libraries change.
# Built and run through `cargo xtask docker` / `cargo xtask prepare --docker`; the image
# tag carries a hash of this file and rust-toolchain.toml.

# Rocky publishes the same image on quay.io; it avoids Docker Hub rate limits and mirrors.
FROM quay.io/rockylinux/rockylinux:8
SHELL ["/bin/bash", "-euo", "pipefail", "-c"]

ENV LANG=C.UTF-8
ENV TOOLSET=gcc-toolset-14
ENV PATH=/opt/rh/$TOOLSET/root/usr/bin:/opt/rust/cargo/bin:$PATH
ENV LD_LIBRARY_PATH=/opt/rh/$TOOLSET/root/usr/lib64:/opt/rh/$TOOLSET/root/usr/lib
ENV PKG_CONFIG_PATH=/usr/local/lib/pkgconfig:/usr/local/share/pkgconfig:/opt/rh/$TOOLSET/root/usr/lib64/pkgconfig

# Toolchain, autotools / meson inputs, and the system libraries that stay shared.
RUN <<EOF
dnf -y install epel-release
dnf config-manager --set-enabled powertools
dnf -y install \
	$TOOLSET-gcc $TOOLSET-gcc-c++ $TOOLSET-binutils lld \
	cmake ninja-build git which file pkgconfig perl python3 python3.11 python3.11-pip \
	autoconf automake libtool make m4 gperf bison xorg-x11-util-macros \
	zlib-devel fontconfig-devel freetype-devel glib2-devel \
	libX11-devel libxcb-devel libXau-devel \
	wayland-devel wayland-protocols-devel \
	mesa-libGL-devel mesa-libEGL-devel libglvnd-devel libdrm-devel
dnf clean all
EOF

# EPEL's Ninja (1.8.2) is too old for Qt 6; take current Ninja and Meson from PyPI like
# tdesktop (into /usr/local/bin, ahead of /usr/bin in PATH).
RUN <<EOF
python3.11 -m pip install --no-cache-dir ninja meson
ninja --version
meson --version
EOF

# build-from-git <repo> <tag|commit> autotools|meson [configure options...]:
# a shallow checkout (with submodules), built as a static, position-independent library
# and installed into /usr/local.
RUN <<EOF
cat > /usr/local/bin/build-from-git <<'SCRIPT'
#!/bin/bash
set -euo pipefail
repo=$1 ref=$2 kind=$3
shift 3
dir=$(mktemp -d)
git -C "$dir" init -q
git -C "$dir" fetch -q --depth=1 "$repo" "$ref"
git -C "$dir" -c advice.detachedHead=false checkout -q FETCH_HEAD
git -C "$dir" submodule -q update --init --recursive --depth=1
cd "$dir"
export CFLAGS="-O2 -pipe -fPIC"
if [ "$kind" = autotools ]; then
	./autogen.sh --prefix=/usr/local --libdir=/usr/local/lib --enable-static --disable-shared "$@"
	make -j"$(nproc)"
	make install
else
	meson setup build --prefix=/usr/local --libdir=lib --buildtype=release --default-library=static "$@"
	meson compile -C build
	meson install -C build
fi
# libtool archives only record dependency paths (some of which are removed below).
rm -f /usr/local/lib/*.la
cd /
rm -rf "$dir"
SCRIPT
chmod +x /usr/local/bin/build-from-git
EOF

# libxcb's extension libraries. The core libxcb stays the system's shared library (as
# in tdesktop), so libxcb.a and xcb.pc are removed. (Qt uses its bundled
# xcb-xinput, so XInput is not needed here.)
ARG FDO=https://github.com/gitlab-freedesktop-mirrors
RUN <<EOF
build-from-git $FDO/xcbproto.git xcb-proto-1.16.0 autotools
build-from-git $FDO/libxcb.git libxcb-1.16.1 autotools --enable-xkb --disable-devel-docs --without-doxygen
rm /usr/local/lib/libxcb.a /usr/local/lib/pkgconfig/xcb.pc
EOF

# xcb-util family (versions and commits as in tdesktop).
RUN <<EOF
build-from-git $FDO/libxcb-util.git xcb-util-0.4.1-gitlab autotools
build-from-git $FDO/libxcb-image.git xcb-util-image-0.4.1-gitlab autotools
build-from-git $FDO/libxcb-keysyms.git ef5cb393d27511ba511c68a54f8ff7b9aab4a384 autotools
build-from-git $FDO/libxcb-render-util.git 5ad9853d6ddcac394d42dd2d4e34436b5db9da39 autotools
build-from-git $FDO/libxcb-wm.git xcb-util-wm-0.4.2 autotools
build-from-git $FDO/libxcb-cursor.git 4929f6051658ba5424b41703a1fb63f9db896065 autotools \
	--with-cursorpath='~/.local/share/icons:~/.icons:/usr/share/icons:/usr/share/pixmaps'
EOF

# libxkbcommon (+ -x11), reading the system's keyboard data at run time.
RUN <<EOF
build-from-git https://github.com/xkbcommon/libxkbcommon.git xkbcommon-1.6.0 meson \
	-Denable-docs=false \
	-Denable-wayland=false \
	-Denable-xkbregistry=false \
	-Dxkb-config-root=/usr/share/X11/xkb \
	-Dxkb-config-extra-path=/etc/xkb \
	-Dx-locale-root=/usr/share/X11/locale
EOF

# Where the static libraries are (also Qt's implicit link directory, so its .prl files
# name them as plain -l<name>).
ENV LIBRARY_PATH=/usr/local/lib

# Rust, pinned to the channel of rust-toolchain.toml, with its components and targets
# (keep in sync; rustup would otherwise download them in every container run).
# World-writable so the container can run as the host user (keeps file ownership in the
# mounted directories).
ARG RUST_TOOLCHAIN
ENV RUSTUP_HOME=/opt/rust/rustup
RUN <<EOF
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs -o /tmp/rustup-init.sh
CARGO_HOME=/opt/rust/cargo sh /tmp/rustup-init.sh -y --no-modify-path --profile minimal \
	--default-toolchain "$RUST_TOOLCHAIN" --component rustfmt,clippy --target wasm32-wasip2
rm /tmp/rustup-init.sh
chmod -R a+rwX /opt/rust
EOF

# Marks the environment for `cargo xtask prepare` (Linux builds only run in here).
ENV ROS2STUDIO_BUILD_ENV=rocky8
ENV HOME=/tmp
