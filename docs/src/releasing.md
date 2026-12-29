# Releasing

How a version of sbircia gets from a tag to the packages in [Install](install.md). The files
are in `packaging/`, `.copr/` and `.github/workflows/`.

| Channel | Built by | From |
|---|---|---|
| GitHub release | `release.yml` workflow, on a `v*` tag | the tag |
| `.deb` (Ubuntu 26.04 LTS, Debian 13; amd64, arm64) | `release.yml`, with [cargo-deb](https://github.com/kornelski/cargo-deb) | the tag |
| AUR `sbircia` | the user's machine, from `packaging/arch/PKGBUILD` | the tag's source archive |
| AUR `sbircia-git` | the user's machine, from `packaging/arch/PKGBUILD-git` | main |
| Copr | Copr, from `packaging/fedora/sbircia.spec` via `.copr/Makefile` | the latest tag, started by `release.yml` |

All of them install the same files with `./install.sh --prefix /usr --destdir … --no-build`,
and none ships a D-Bus service file: users opt in with `sbircia --enable`.

## Every release

1. Update the version in `Cargo.toml` (then `cargo build` to update `Cargo.lock`),
   `packaging/fedora/sbircia.spec` (`Version` and a `%changelog` entry),
   `packaging/arch/PKGBUILD` (`pkgver`, `pkgrel=1`) and the `<releases>` list in
   `data/io.github.g100g.Sbircia.metainfo.xml`.
2. Move the *Unreleased* notes in `CHANGELOG.md` under a heading `## [X.Y.Z] - YYYY-MM-DD`:
   that section becomes the release notes.
3. Run `po/update.sh` and translate what is new.
4. Commit, wait for CI to pass on main, then tag and push:

   ```sh
   git tag -a vX.Y.Z -m "sbircia X.Y.Z"
   git push origin vX.Y.Z
   ```

5. The *Release* workflow checks that the tag matches `Cargo.toml`, builds the vendored source
   tarball and the four `.deb` files, installs each one in a clean container, and opens a
   **draft** release with them and `SHA256SUMS`. Read the draft, then publish it.
6. The workflow then calls Copr's custom webhook, and Copr builds the latest tag with that
   tag's spec. Check the build on the
   [project page](https://copr.fedorainfracloud.org/coprs/g100g/sbircia/builds/); *Rebuild*
   there does the same by hand.
7. AUR: in a clone of `ssh://aur@aur.archlinux.org/sbircia.git`, copy `PKGBUILD` and
   `sbircia.install` from `packaging/arch/`, then:

   ```sh
   updpkgsums                         # replaces SKIP with the checksum of the tag's archive
   makepkg -si                        # build and install it once, as a test
   makepkg --printsrcinfo > .SRCINFO
   git commit -am "Update to X.Y.Z" && git push
   ```

   Copy the checksum back into `packaging/arch/PKGBUILD`. `sbircia-git` needs no update: its
   version comes from `git describe`.

## Trying the packages

The workflows build every package in containers, but before a release it is worth opening a
preview in a real session. From CachyOS, [distrobox](https://distrobox.it) runs Fedora and
Ubuntu in containers that share your home folder and session bus:

```sh
distrobox create -n ubuntu -i ubuntu:26.04
distrobox enter ubuntu -- sudo apt install ./sbircia_ubuntu26.04_amd64.deb
distrobox enter ubuntu -- sbircia path/to/file
```

## Building locally

```sh
packaging/make-dist.sh                 # target/dist/sbircia-X.Y.Z.tar.gz, crates vendored
./install.sh --prefix /usr --destdir target/stage --no-build
cargo deb --no-build                   # target/debian/sbircia_X.Y.Z-1_amd64.deb
```

`make-dist.sh` packs the last commit, not uncommitted changes. On Arch, `cargo deb` cannot
compute the package's dependencies (that needs `dpkg-shlibdeps`): use the CI packages for
anything but a look at the contents.

## One-time setup

- **AUR**: an account on [aur.archlinux.org](https://aur.archlinux.org) with an SSH key; the
  first `git push` to `aur@aur.archlinux.org:sbircia.git` creates the package. The same for
  `sbircia-git`.
- **Copr**: a [Fedora account](https://accounts.fedoraproject.org), then on
  [Copr](https://copr.fedorainfracloud.org) a project named `sbircia` with the Fedora releases
  to build for (and their `x86_64` and `aarch64` chroots), and in it a package named `sbircia`
  with source type *SCM*: clone URL `https://github.com/G100g/sbircia.git`, spec file
  `packaging/fedora/sbircia.spec`, build method *make srpm*. Leave Copr's GitHub webhook out:
  it would rebuild on every commit. Instead, take the project's custom webhook URL from
  Settings → Integrations, add `sbircia/` to it, and save it in the GitHub repository as the
  Actions secret `COPR_WEBHOOK_URL` (Settings → Secrets and variables → Actions).
