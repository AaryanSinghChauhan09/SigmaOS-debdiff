# SigmaOS-debdiff — Current Working & Connection Status

## Component

- **Name:** SigmaOS-debdiff
- **Description:** debdiff-compatible comparison of .deb/.udeb/.changes/.dsc package sets (file lists, moved files, control files via wdiff)
- **Manifest:** `COMPONENT.toml`
- **Agent rules:** `AGENTS.md`

## Working status

- Implementation: Rust crate (`src/lib.rs` + `src/main.rs`), real working code — no stubs.
- Verification gates: `cargo build`, `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`.
- Tests: 7 integration tests building real `.deb` fixtures via `dpkg-deb` — identical/differing file lists, `-q` suppression, fatal error paths.
- Delegates to `dpkg-deb`, `dpkg`, `wdiff`, `diff`, `interdiff`, `dpkg-source` like the reference tool.
- Differential verification: 27+ cases byte-identical (stdout/stderr/exit code) vs devscripts 2.23.7ubuntu0.2 `debdiff` — .deb pairs, .changes, --from/--to, --move/--renamed/--exclude/--show-moved/--controlfiles, --diffstat, -w, .dsc native/non-native (interdiff + dpkg-source manual)/quilt (3.0) paths, --auto-ver-sort, --no-unpack-tarballs, --apply-patches, --wdiff-source-control, and perl die/warn semantics including errno-propagated exit codes and undef-variable warnings under --no-conf.

## Connections

- Contract `provides`: `debdiff`, `sigmaos-debdiff`.
- Sibling components: `SigmaOS-debc`, `SigmaOS-debsums`, `SigmaOS-dpkg-deb`, `SigmaOS-dpkg-split`, `SigmaOS-dpkg-checkbuilddeps`.

## Debian-track readiness (agent guide)

This component ships as a `sigmaos-*` `.deb` in the `trixie-sigmaos` apt
overlay: `scripts/build-deb.sh` builds it, `tests/build-deb.sh` verifies
control fields/payload, and the `deb-lintian` CI job gates on lintian
errors. Open release gates before it is "ready to use" on installed
systems:

1. **Signed publish** — the `.deb` must be ingested into the
   `trixie-sigmaos` reprepro suite by `SigmaOS-pkgs-deb`
   (`publish-deb.sh`) with a maintainer-held GPG signing key
   (`SIGMAOS_DEB_SIGN_KEY` from CI secrets, never committed).
2. **Repo hosting** — the suite must be served over HTTPS and referenced
   via `SIGMAOS_DEB_REPO_URL` when building the Debian live image.
3. **Installed-system verification** — `apt install sigmaos-*` on a
   clean trixie system; `piuparts` install/upgrade and `autopkgtest`
   smoke (`--help`, exit codes) are still TODO in CI.
4. **Parity upkeep** — keep differential tests vs the reference tool
   current as Debian point releases land; bump `COMPONENT.toml`
   `next_milestone` when a gate flips.

<!-- sigmaos-whats-next:begin -->

## What's next

- **Declared maturity:** `Implemented`
- **Next milestone:** --multi multiarch .changes resolution edge cases
- **Test evidence:** cargo test; tests/build-deb.sh PASS
- Declared next milestone: --multi multiarch .changes resolution edge cases
- Harden edge cases, extend differential tests against the reference behavior, and wire the component into the ISO image / dependent suites.
- Agent entry points: `AGENTS.md` (rules), `STATUS.md` (current state + fleet connections), `COMPONENT.toml` (contract), `wiki/` (full docs).

<!-- sigmaos-whats-next:end -->
