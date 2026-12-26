# Copyright 2026 Gentoo Authors
# Distributed under the terms of the GNU General Public License v2
# making menifest: doas ebuild synology-drive-4.2.1.20062.ebuild manifest

EAPI=8                  # ebuild format version

inherit unpacker xdg    # helpers: unpack .deb, refresh menus and icons

MY_BUILD=$(ver_cut 4)   # 20062 from filename
MY_VER=$(ver_cut 1-3)   # 4.2.1 from filename

DESCRIPTION="Desktop client for syncing and backing up files to a Synology NAS"
HOMEPAGE="https://www.synology.com/en-global/releaseNote/SynologyDriveClient"
SRC_URI="https://global.synologydownload.com/download/Utility/SynologyDriveClient/${MY_VER}-${MY_BUILD}/Ubuntu/Installer/synology-drive-client-${MY_BUILD}.x86_64.deb"
S="${WORKDIR}"

LICENSE="Synology"
SLOT="0"
KEYWORDS="-* ~amd64"
RESTRICT="bindist mirror strip"

RDEPEND="
	dev-libs/glib:2
	media-libs/fontconfig
	media-libs/freetype
	sys-apps/dbus
	x11-libs/libdrm
	x11-libs/libICE
	x11-libs/libSM
	x11-libs/libX11
	x11-libs/libxcb
	x11-libs/libxkbcommon
	x11-libs/libXrender
	x11-libs/pango
"

QA_PREBUILT="*"
# Bundled Qt5/ICU, plus optional plugins that are unused without their toolkit
REQUIRES_EXCLUDE="libQt5*.so.5 libicu*.so.64 libfct-qt.so.1 libgtk-3.so.0 libgdk-3.so.0 libnautilus-extension.so.*"

src_install() {
	# mv keeps the executable bits that doins would drop
	mv opt "${ED}"/ || die
	dobin usr/bin/synology-drive                      # dobin file   : do bin
	insinto /usr/share                                # insinto /path: install into
	doins -r usr/share/applications usr/share/icons   # doins file   : do install
}

# see man 5 ebuild
