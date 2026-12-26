#!/usr/bin/env bash
#
# Restore the Portage configuration, packages and services on a fresh Gentoo
# install (amd64, OpenRC stage3).
#
# Before running:
#   - follow the handbook up to the point where the system (or the chroot) has
#     network access, and /boot and the ESP are mounted
#   - create the user and clone this repo to ~/Github/alma-portage
#
# Run as root:   ./bootstrap.sh
#
# Safe to run again: finished steps are skipped, so after a failed build just
# fix the problem and rerun it.

set -euo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
conf=/etc/portage
profile=default/linux/amd64/23.0

# Linked from /etc/portage to this repo. gnupg (private keys, created by getuto)
# and make.profile (set by eselect) stay in /etc/portage on purpose.
links=(
	make.conf
	binrepos.conf
	repos.conf
	savedconfig
	package.accept_keywords
	package.license
	package.mask
	package.unmask
	package.use
)

# Git overlays from repos.conf/eselect-repo.conf
overlays=(guru steam-overlay)

# Packages to install, a copy of /var/lib/portage/world. After installing or
# removing packages, refresh it with:
#   cp /var/lib/portage/world ~/Github/alma-portage/world
# Dependencies are not listed; Portage pulls them in.
world=$repo/world

# Only what a stage3 does not enable by itself.
services_boot=(elogind)
services_default=(
	NetworkManager
	chronyd
	dbus
	dhcpcd
	display-manager
	keyd
	sysklogd
)

groups=wheel,audio,video,pipewire

step() { printf '\n\e[1;32m==> %s\e[0m\n' "$*"; }
die() { printf '\e[1;31merror:\e[0m %s\n' "$*" >&2; exit 1; }

enable_service() {
	[[ -e /etc/runlevels/$2/$1 ]] || rc-update add "$1" "$2"
}

# --- checks -----------------------------------------------------------------

(( EUID == 0 )) || die "run this as root"
[[ -f /etc/gentoo-release ]] || die "this is not Gentoo"
command -v rc-update >/dev/null || die "OpenRC not found; use an OpenRC stage3"

grep -qxF "location = $repo/alma-repo" "$repo/repos.conf/alma-repo.conf" ||
	die "repos.conf/alma-repo.conf does not point to $repo/alma-repo; move the repo or fix the path"

# Ebuild phases run as the portage user, which must be able to reach alma-repo.
setpriv --reuid=portage --regid=portage --clear-groups \
	test -r "$repo/alma-repo/profiles/repo_name" ||
	die "the portage user cannot read $repo/alma-repo; try: chmod o+x on your home directory"

[[ -r $world ]] || die "missing: $world"
mapfile -t packages < <(grep -vE '^[[:space:]]*(#|$)' "$world")
(( ${#packages[@]} > 0 )) || die "no packages listed in $world"

user=$(stat -c %U -- "$repo")
[[ $user != root ]] || die "$repo is owned by root; it should belong to your user"

# --- /etc/portage -----------------------------------------------------------

step "Linking $conf to $repo"
backup=$conf.bak.$(date +%Y%m%d-%H%M%S)
for item in "${links[@]}"; do
	src=$repo/$item
	dst=$conf/$item
	[[ -e $src ]] || die "missing: $src"
	if [[ -L $dst && $(readlink -- "$dst") == "$src" ]]; then
		continue
	fi
	if [[ -e $dst || -L $dst ]]; then
		mkdir -p -- "$backup"
		mv -- "$dst" "$backup/"
		echo "moved the old $item to $backup"
	fi
	ln -s -- "$src" "$dst"
	echo "linked $item"
done

# --- repositories -----------------------------------------------------------

step "Preparing the repositories"
[[ -d /var/db/repos/gentoo/profiles ]] || emerge-webrsync
eselect profile set "$profile"

# The overlays are synced with git, which a stage3 does not include.
command -v git >/dev/null || emerge --oneshot --verbose dev-vcs/git
for overlay in "${overlays[@]}"; do
	emaint sync --repo "$overlay"
done

# --- packages ---------------------------------------------------------------

step "Installing the packages"
emerge --ask --verbose --update --deep --newuse --noreplace --keep-going \
	@world "${packages[@]}"

# --- services, groups -------------------------------------------------------

step "Enabling the services"
sed -i 's/^DISPLAYMANAGER=.*/DISPLAYMANAGER="sddm"/' /etc/conf.d/display-manager
for service in "${services_boot[@]}"; do
	enable_service "$service" boot
done
for service in "${services_default[@]}"; do
	enable_service "$service" default
done

step "Adding $user to groups: $groups"
usermod -aG "$groups" "$user"

step "Done"
cat <<'EOF'
Not handled by this script:
  - boot loader: grub-install, then grub-mkconfig -o /boot/grub/grub.cfg
  - /etc/doas.conf, /etc/keyd, /etc/sddm.conf.d, locale, timezone, fstab
EOF
