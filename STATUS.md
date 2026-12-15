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
- Reference `debdiff` (devscripts) is not installed on this host; fidelity is by faithful port of the reference Perl implementation.

## Connections

- Contract `provides`: `debdiff`, `sigmaos-debdiff`.
- Sibling components: `SigmaOS-debc`, `SigmaOS-debsums`, `SigmaOS-dpkg-deb`, `SigmaOS-dpkg-split`, `SigmaOS-dpkg-checkbuilddeps`.
