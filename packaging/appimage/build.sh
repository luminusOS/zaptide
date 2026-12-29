#!/bin/sh
# Builds the ZapTide AppImage with quick-sharun. Run it as root inside an Arch
# Linux container (Arch ships libadwaita 1.10 and has no 32-bit libs in /usr/lib):
#   podman run --rm -v "$PWD":/src -w /src archlinux ./packaging/appimage/build.sh
# Only stable builds require a .zsync file.
set -eux

case "${ZAPTIDE_RELEASE_CHANNEL:-stable}" in
	stable|nightly) ;;
	*) echo "Unsupported AppImage release channel" >&2; exit 1 ;;
esac

if [ "${ZAPTIDE_RELEASE_CHANNEL:-stable}" = nightly ]; then
	for artifact in ./dist/*.AppImage ./dist/*.AppImage.zsync; do
		if [ -e "$artifact" ] || [ -L "$artifact" ]; then
			echo "Nightly output directory contains an existing AppImage artifact: $artifact" >&2
			exit 1
		fi
	done
fi

ARCH="$(uname -m)"
# Pinned by commit and checked by hash; bump both together.
QUICK_SHARUN_URL="https://raw.githubusercontent.com/pkgforge-dev/Anylinux-AppImages/9559f2ca679a4d790c2f79c746fed29c77008a2e/useful-tools/quick-sharun.sh"
QUICK_SHARUN_SHA256=97453db8111947d0e88b19e71122f8acb1d16ad636d9318fc87c3210161e7a25

if command -v pacman >/dev/null; then
	# libadwaita 1.10 (GNOME 51) is only in the testing repos until Arch promotes it;
	# drop this block once extra has it. They must precede core and extra to win.
	sed -i 's|^\[core\]|[core-testing]\nInclude = /etc/pacman.d/mirrorlist\n[extra-testing]\nInclude = /etc/pacman.d/mirrorlist\n\n[core]|' /etc/pacman.conf

	# A digest-pinned image carries an old keyring that may not trust newer
	# packager keys, so refresh it before the full upgrade.
	pacman -Sy --noconfirm archlinux-keyring
	pacman -Syu --noconfirm base-devel gettext git wget rustup blueprint-compiler gtk4 libadwaita \
		gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav cmake libseccomp fontconfig \
		glycin bubblewrap mutter mesa dbus patchelf strace adwaita-icon-theme
	rustup default stable
else
	# Fedora 45 has libadwaita 1.10; used for aarch64, where Arch has no official image.
	dnf install -y --setopt=install_weak_deps=False \
		@development-tools gettext git wget file xz perl make rust cargo blueprint-compiler gtk4-devel libadwaita-devel \
		gstreamer1-devel gstreamer1-plugins-base-devel gstreamer1-plugins-base gstreamer1-plugins-good gstreamer1-plugins-bad-free gstreamer1-plugin-openh264 \
		cmake libseccomp-devel fontconfig-devel glycin-loaders bubblewrap \
		mutter mesa-dri-drivers dbus-daemon patchelf strace adwaita-icon-theme \
		libglvnd-gles libglvnd-egl libglvnd-glx mesa-dri-drivers mesa-vulkan-drivers vulkan-loader glibc-locale-source glibc-langpack-en
	# quick-sharun no longer finds this container's libraries on its own: /usr/lib has no
	# libc.so on Fedora, which keeps them in /usr/lib64.
	export LIB_DIR=/usr/lib64
fi

# ponytail: no get-debloated-pkgs; it downgrades gtk4 and libadwaita to builds for
# Arch stable, which lack 1.10. Add it back once extra ships libadwaita 1.10.

cargo build --release --locked
install -Dm755 target/release/zaptide /usr/bin/zaptide

wget "$QUICK_SHARUN_URL" -O ./quick-sharun
echo "$QUICK_SHARUN_SHA256  ./quick-sharun" | sha256sum -c -
chmod +x ./quick-sharun

export OUTPATH=./dist
export OUTNAME="zaptide-${VERSION:-dev}-$ARCH.AppImage"
export ICON=data/icons/zaptide.svg
export DESKTOP=data/org.luminusos.ZapTide.desktop
export STARTUPWMCLASS=org.luminusos.ZapTide
export GTK_CLASS_FIX=1
# Delta updates: AppImageUpdate reads this from the AppImage and fetches the
# .zsync published next to it in the latest GitHub release.
if [ "${ZAPTIDE_RELEASE_CHANNEL:-stable}" = nightly ]; then
	unset UPINFO GITHUB_REPOSITORY
else
	export UPINFO="gh-releases-zsync|luminusOS|zaptide|latest|zaptide-*-$ARCH.AppImage.zsync"
fi

./quick-sharun /usr/bin/zaptide
sh packaging/install-licenses.sh AppDir/share/licenses/zaptide
while read -r lang; do
    dir="AppDir/share/locale/$lang/LC_MESSAGES"
    mkdir -p "$dir"
    msgfmt --check -o "$dir/zaptide.mo" "data/po/$lang.po"
done < data/po/LINGUAS

# quick-sharun bundles only the build system's hicolor icons and expects the
# desktop to provide Adwaita, so a system without it shows missing-image icons.
# The cursors are 12 MB and unused. The check catches a package that stops
# shipping the symbolic icons.
mkdir -p AppDir/share/icons/Adwaita
cp -r /usr/share/icons/Adwaita/. AppDir/share/icons/Adwaita/
rm -rf AppDir/share/icons/Adwaita/cursors
test -d AppDir/share/icons/Adwaita/symbolic

# AppDir convention: the application lives under usr/. sharun's AppRun and
# hooks expect these directories beside AppRun, and the app does not start
# without them, so each one stays behind as a link. Skipping existing links
# keeps a rerun on the same AppDir from nesting them inside usr/.
mkdir -p AppDir/usr
for dir in bin lib share etc shared; do
	[ -d "AppDir/$dir" ] && [ ! -L "AppDir/$dir" ] || continue
	mv "AppDir/$dir" "AppDir/usr/$dir"
	ln -s "usr/$dir" "AppDir/$dir"
done

# Fail here if a quick-sharun bump changes its layout, not after an unusable
# image is published.
test -x AppDir/usr/bin/zaptide
test -d AppDir/usr/lib
test -d AppDir/usr/share
sh packaging/appimage/check-video-decoder.sh AppDir

./quick-sharun --make-appimage
test -s "$OUTPATH/$OUTNAME"
if [ "${ZAPTIDE_RELEASE_CHANNEL:-stable}" = nightly ]; then
	section=$(LC_ALL=C readelf -p .upd_info "$OUTPATH/$OUTNAME")
	printf '%s\n' "$section" | grep -Fq "String dump of section '.upd_info':"
	if printf '%s\n' "$section" | grep -q '\['; then
		echo "Nightly AppImage contains update information" >&2
		exit 1
	fi
else
	test -s "$OUTPATH/$OUTNAME.zsync"
	LC_ALL=C readelf -p .upd_info "$OUTPATH/$OUTNAME" | grep -Fq "$UPINFO"
fi
