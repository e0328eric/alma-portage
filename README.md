# alma-portage

My Gentoo Portage configuration, a small personal overlay, and a script that
restores all of it on a fresh install.

The system is amd64 with OpenRC, the `default/linux/amd64/23.0` profile, packages
built from source for `x86-64-v3`, and Intel + NVIDIA graphics.

Binary packages are off by default. `binrepos.conf` is kept so that
`emerge --getbinpkg <package>` still works for a single large package.

## Layout

| Path | Contents |
|---|---|
| `make.conf`, `package.*`, `repos.conf`, `binrepos.conf`, `savedconfig` | Portage configuration, linked from `/etc/portage` |
| `world` | Copy of `/var/lib/portage/world`, the packages I installed on purpose |
| `alma-repo` | Personal overlay |
| `bootstrap.sh` | Restores everything above on a fresh install |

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

New overlays and services are not recorded anywhere automatically. Add them to
`overlays` and `services_default` in `bootstrap.sh`.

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
3. As root, install git, which the stage3 does not include:

   ```sh
   emerge --ask --oneshot dev-vcs/git
   ```

4. As the user, clone the repo:

   ```sh
   git clone https://github.com/e0328eric/alma-portage ~/Github/alma-portage
   ```

5. On different hardware, adjust `MAKEOPTS`, `COMMON_FLAGS` and `VIDEO_CARDS` in
   `make.conf`.
6. As root, run the script:

   ```sh
   /home/almagest/Github/alma-portage/bootstrap.sh
   ```

The script links the configuration (moving existing files to
`/etc/portage.bak.<date>`), syncs the overlays, installs the packages in `world`,
enables the services, and adds the user to the needed groups. It can be run again
after a failed build.

It does not handle:

- the boot loader (`grub-install`, then `grub-mkconfig -o /boot/grub/grub.cfg`)
- locale, timezone and `fstab`
- `/etc/doas.conf`, `/etc/keyd` and `/etc/sddm.conf.d`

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

### Audio Init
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
