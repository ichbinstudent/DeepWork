# Install on Arch Linux or CachyOS

On x86_64, add the DeepWork signing key and repository once. If you previously
installed using the tarball, run `/usr/local/lib/deepwork/uninstall.sh` first
without `--purge` so pacman can take over while keeping your settings and blocks.

Download the [DeepWork signing key](https://ichbinstudent.github.io/DeepWork/pacman/deepwork-pacman.asc)
and inspect its fingerprint:

```sh
gpg --show-keys --with-fingerprint deepwork-pacman.asc
```

The primary fingerprint is `5244 0006 1687 F7CD 643F 1712 20B5 E8AD 7F85 175C`.
Once it matches, add it to pacman's keyring and trust it:

```sh
sudo pacman-key --add deepwork-pacman.asc
sudo pacman-key --lsign-key 524400061687F7CD643F171220B5E8AD7F85175C
```

Add this section to the end of `/etc/pacman.conf`:

```ini
[deepwork]
SigLevel = Required TrustedOnly
Server = https://ichbinstudent.github.io/DeepWork/pacman/$arch
```

```sh
sudo pacman -Syu deepwork-bin
```

Pacman installs the app, command-line tool, and systemd service. The user who
runs the install through sudo can control DeepWork. For installs from a root
shell, use `sudo deepwork-daemon --allow-user <uid>` and then
`sudo systemctl restart deepwork` to grant access.

Run `sudo pacman -Syu` for updates. To uninstall, run
`sudo pacman -R deepwork-bin`. Removal stops the service and clears the system
rules, and waits for active locks or freezes to end before it can proceed.
Blocks, statistics, and configuration are kept under `/var/lib/deepwork` and
`/etc/deepwork`.

## Publishing

The **Pacman repository** workflow packages the Linux tarball from the latest
stable GitHub release. It tests install, upgrade, and removal on Arch before
signing the package and repository database. It runs after a release is
published and can be dispatched manually to rebuild the hosted repository.

GitHub Pages uses the Actions publishing source. Its `github-pages` environment
allows the default branch and release tags. It has a
`DEEPWORK_PACMAN_SIGNING_KEY` secret containing the OpenPGP signing subkey.
The primary key and revocation material should be backed up outside GitHub. Keep
the public key in `packaging/arch/deepwork-pacman.asc` in sync with the deployed
signing key.
