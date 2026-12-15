# SigmaOS-debdiff

debdiff-compatible comparison of Debian binary and source packages —
`.deb`/`.udeb` pairs, `.changes` pairs, `--from`/`--to` multi-package
sets, and `.dsc` source-package diffs.

- **Category:** system / package tooling
- **Language:** Rust
- **Provides:** `debdiff`, `sigmaos-debdiff`

Part of the [SigmaOS](https://github.com/AaryanSinghChauhan09/SigmaOS)
multi-repository component ecosystem.

## Behaviour

Mirrors the reference devscripts `debdiff` tool:

- Compares file lists of two `.deb`/`.udeb` packages via `dpkg-deb -c`
  / `dpkg-deb -I`, reporting files only in the first set, only in the
  second set, or moved/copied between packages.
- Compares `.changes`/`.dsc` source-package sets, including version
  ordering via `dpkg --compare-versions` (`--auto-ver-sort`).
- Delegates control-file and content diffs to `wdiff`/`diff`/
  `interdiff`/`dpkg-source` where the reference tool does.
- Supports `--move`/`--move-regex` path renames, `--renamed` packages,
  `--exclude` basename patterns, `--dirs`/`--nodirs`, `--control`/
  `--nocontrol`/`--controlfiles`, `--wp`/`--wl`/`--wt`, `--show-moved`,
  `--diffstat`, `--ignore-space`, `--debs-dir`, `--quiet`,
  `--unpack-tarballs`, `--apply-patches`, and `--no-conf`/`--noconf`.
- Reads `/etc/devscripts.conf` and `~/.devscripts` configuration.

## Verification

- `cargo build && cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
- Integration tests build real `.deb` fixtures with `dpkg-deb` and
  verify identical/differing file-list reporting, `-q` suppression, and
  fatal error paths.

## Usage

```sh
debdiff [options] deb1.deb deb2.deb
debdiff [options] old.changes new.changes
debdiff [options] --from deb1a deb1b ... --to deb2a deb2b ...
```
