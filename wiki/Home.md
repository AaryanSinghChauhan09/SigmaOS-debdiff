# SigmaOS-debdiff

debdiff-compatible comparison of .deb/.udeb/.changes/.dsc package sets (file lists, moved files, control files via wdiff)

**Status:** Implemented · stability `beta` · rust · GPL-3.0-or-later

## Component Contract

- **Provides:** `debdiff`, `sigmaos-debdiff`
- **Depends on:** none declared
- **Test evidence:** `cargo test; tests/build-deb.sh PASS`
- **Next milestone:** --multi multiarch .changes resolution edge cases

## Overview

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

## Packaging

`scripts/build-deb.sh` builds the binary with cargo and packs it as
`sigmaos-debdiff_<ver>_<arch>.deb` via `dpkg-deb` for the SigmaOS Debian overlay
(`SigmaOS-pkgs-deb`, suite `trixie-sigmaos`). The binary
installs as `/usr/bin/sigmaos-debdiff` — never the upstream archive name — so
it cannot collide with the corresponding Debian package.
`tests/build-deb.sh` verifies the package. Flags: `--debug`,
`--output=DIR`, `--version=VER` (default `0.1.0-1` from `Cargo.toml`).

## What's next

- Declared next milestone: --multi multiarch .changes resolution edge cases
- Harden edge cases, extend differential tests against the reference behavior, and wire the component into the ISO image / dependent suites.
- Agent entry points: `AGENTS.md` (rules), `STATUS.md` (current state + fleet connections), `COMPONENT.toml` (contract), `wiki/` (full docs).

## See Also

## Links

- [Repository](https://github.com/AaryanSinghChauhan09/SigmaOS-debdiff)
- [README](../README.md) · [AGENTS](../AGENTS.md) · [COMPONENT.toml](../COMPONENT.toml)
- [SigmaOS Fleet Registry](https://github.com/AaryanSinghChauhan09/SigmaOS)
- [SigmaOS Documentation](https://github.com/AaryanSinghChauhan09/SigmaOS/wiki)
