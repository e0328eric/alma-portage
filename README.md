# alma-portage

My Gentoo Portage configuration, a small personal overlay, and the steps to
restore all of it on a fresh install.

The system is amd64 with OpenRC, the `default/linux/amd64/23.0` profile, packages
built from source for `x86-64-v3`, and Intel + NVIDIA graphics.

Binary packages are off by default. `binrepos.conf` is kept so that
`emerge --getbinpkg <package>` still works for a single large package.

## Layout

| Path | Contents |
|---|---|
| `make.conf`, `package.*`, `repos.conf`, `binrepos.conf`, `savedconfig`, `patches` | Portage configuration, linked from `/etc/portage` |
| `world` | Copy of `/var/lib/portage/world`, the packages I installed on purpose |
| `alma-repo` | Personal overlay |
| `bootstrap.rs` | Single-file Rust program that syncs the repositories, installs the packages in `world` and enables the services |

`/etc/portage` contains symlinks to the files here, so editing this repo changes
the live configuration and nothing has to be copied back. Two things stay in
`/etc/portage` on purpose:

- `gnupg`, which holds the private key Portage uses to verify binary packages.
  `getuto` creates it on each machine. **Never commit it.**
- `make.profile`, which is managed by `eselect profile`.

## Everyday use

After installing or removing packages, refresh the package list and commit:

```sh
cp /var/lib/portage/world ~/Github/alma-portage/world
```

Packages installed with `--oneshot` are not in the world file, so they are not
restored.

Overlays added with `eselect repository` are recorded in `repos.conf`. New services
are not recorded anywhere automatically. Add them to the lists at the top of
`bootstrap.rs`.

`dispatch-conf` does not follow the symlinks. If Portage writes a `._cfg0000_*`
file into one of the linked directories, it shows up in `git status` and has to
be merged by hand.

## Restoring on a new system

1. Install Gentoo from an OpenRC stage3 by following the
   [handbook](https://wiki.gentoo.org/wiki/Handbook:AMD64), until the Gentoo
   repository is synced and `/boot` and the ESP are mounted.
2. Create the user `almagest`. The repo has to be in
   `/home/almagest/Github/alma-portage`, because `repos.conf/alma-repo.conf`
   uses that path.
3. As root, install git and Rust, which the stage3 does not include:

   ```sh
   emerge --ask --oneshot dev-vcs/git dev-lang/rust-bin
   ```

4. As the user, clone the repo:

   ```sh
   git clone https://github.com/e0328eric/alma-portage ~/Github/alma-portage
   ```

5. On different hardware, adjust `MAKEOPTS`, `COMMON_FLAGS` and `VIDEO_CARDS` in
   `make.conf`.
6. Let the `portage` user reach `alma-repo` inside the home directory:

   ```sh
   chmod o+x /home/almagest
   ```

The remaining steps are run as root.

7. Link the configuration. Existing files are moved to `/etc/portage.bak`. Run this
   only once:

   ```sh
   mkdir /etc/portage.bak
   cd /etc/portage
   for f in make.conf binrepos.conf repos.conf savedconfig patches \
            package.accept_keywords package.license package.mask \
            package.unmask package.use; do
       [ -e "$f" ] && mv "$f" /etc/portage.bak/
       ln -s "/home/almagest/Github/alma-portage/$f" "$f"
   done
   ```

8. Set the profile:

   ```sh
   eselect profile set default/linux/amd64/23.0
   ```

9. Build and run `bootstrap`. It needs only `rustc`, not cargo. It looks for `world`
   in the current directory, so run it from the repo:

   ```sh
   cd /home/almagest/Github/alma-portage
   rustc --edition 2024 -o /tmp/bootstrap bootstrap.rs
   /tmp/bootstrap
   ```

   It runs three steps and stops at the first one that fails:

   | Step | What it does |
   |---|---|
   | `sync` | Syncs every repository with `emaint sync --auto` |
   | `world` | Runs `emerge -avn` with every package in `world` |
   | `services` | Adds the system services, and the audio services of the user who owns the repo, with `rc-update` |

   Everything that is already done is skipped, so it can be run again after a failed
   build. To skip the sync, name the steps: `/tmp/bootstrap world services`. Use `-n`
   to only print the commands.

10. Rebuild the stage3 packages that are affected by the new USE flags:

    ```sh
    emerge -avuDN @world
    ```

11. Set `DISPLAYMANAGER="sddm"` in `/etc/conf.d/display-manager`.

12. Add the user to the needed groups:

    ```sh
    usermod -aG wheel,audio,video,lp,lpadmin almagest
    ```

These steps do not cover:

- the boot loader (`grub-install`, then `grub-mkconfig -o /boot/grub/grub.cfg`)
- locale, timezone and `fstab`
- `/etc/doas.conf`, `/etc/keyd` and `/etc/sddm.conf.d`
- the GPU suspend, open file limit and SDDM touchpad settings, which are described
  below

## alma-repo

| Package | Description |
|---|---|
| `net-misc/synology-drive` | Synology Drive desktop client, repackaged from the official `.deb` |

The ebuild takes the version and build number from its file name. To update it,
rename the ebuild to the new version and regenerate the manifest:

```sh
cd alma-repo/net-misc/synology-drive
doas ebuild synology-drive-<version>.ebuild manifest
```

### Hyprland and hyproverlay

Hyprland is not in the Gentoo repository. It comes from
[hyproverlay](https://codeberg.org/hyproverlay/hyproverlay). Like guru, the whole
overlay is masked and only the 11 packages that Hyprland needs are allowed, in
`package.unmask/hyproverlay`. If a new version needs another package from the overlay,
add it there.

```sh
doas emaint sync -r hyproverlay
doas emerge -av gui-wm/hyprland
```

If a new version is out but hyproverlay does not have it yet, add it to `alma-repo`.
This example goes from 0.57.2 to 0.57.3:

```sh
cd ~/Github/alma-portage/alma-repo
mkdir -p gui-wm/hyprland
cp -r /var/db/repos/hyproverlay/gui-wm/hyprland/files gui-wm/hyprland/
cp /var/db/repos/hyproverlay/gui-wm/hyprland/metadata.xml gui-wm/hyprland/
cp /var/db/repos/hyproverlay/gui-wm/hyprland/hyprland-0.57.2.ebuild gui-wm/hyprland/hyprland-0.57.3.ebuild
cd gui-wm/hyprland
doas ebuild hyprland-0.57.3.ebuild manifest
doas ebuild hyprland-0.57.3.ebuild clean compile
doas emerge -av gui-wm/hyprland
```

Before the manifest step, compare `CMakeLists.txt` of the two versions and update
`RDEPEND` and `DEPEND` if the required libraries changed. Delete the copy once
hyproverlay has the same version.

### Audio Init
`bootstrap` does this.
```
rc-update --user add pipewire default
rc-update --user add wireplumber default
rc-update --user add pipewire-pulse default
```

## eix
eix is a portage package search tool
```
doas eix-update # use once

eix mpv              # 이름에 mpv가 들어간 패키지
eix -e mpv           # 이름이 정확히 mpv인 패키지
eix -S "video player"  # 설명에서 검색
eix -I               # 설치된 패키지
eix -Iu              # 설치된 것 중 업데이트 가능한 패키지
eix -c mpv           # 한 줄씩 간략히
```

### disable suspend of GPU
```
echo "options nvidia NVreg_DynamicPowerManagement=0x00" | doas tee /etc/modprobe.d/nvidia-power.conf
```
After rebooting, check `Runtine D3 Status` is `Disabled`.
```
cat /proc/driver/nvidia/gpus/0000:01:00.0/power
```

### raise the open file limit
OpenRC keeps the kernel default hard limit of 4096 open files per process. That is
too low for some Wine/Proton games: Silver Palace stopped at a black screen with
`Too many open files` in the Heroic log.
```
echo 'almagest hard nofile 524288' | doas tee /etc/security/limits.d/30-nofile.conf
```
After rebooting, check that this prints `524288`.
```
ulimit -Hn
```

### enable tap-to-click in SDDM
The SDDM greeter runs in Weston, which turns tap-to-click off by default.
```
printf '[libinput]\nenable-tap=true\ntap-and-drag=true\n' | doas install -Dm644 /dev/stdin /etc/xdg/weston/weston.ini
```
It takes effect the next time the greeter starts.

# Break Nvidia GPU power limit
`bootstrap` does this.
```
doas rc-update add nvidia-powerd default
```
