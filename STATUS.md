# SigmaOS-debdiff — Current Working & Connection Status

## Component

- **Name:** SigmaOS-debdiff
- **Description:** debdiff-compatible comparison of Debian binary and source packages (.deb/.udeb/.changes/.dsc sets)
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
