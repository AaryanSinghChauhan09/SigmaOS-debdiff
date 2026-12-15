//! `debdiff`-compatible tool: compare Debian binary and source packages.
//!
//! Handles `.deb`/`.udeb` pairs, `.changes` pairs, `--from`/`--to`
//! multi-package sets, and `.dsc` source-package diffs, delegating to
//! `dpkg-deb`, `wdiff`, `diff`, `interdiff`, `dpkg-source`, `tar`, `rm`
//! and `diffstat` exactly like the reference devscripts tool.
//!
//! Fidelity target: byte-identical observable behaviour vs `debdiff` from
//! Debian `devscripts`.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const PROG: &str = "debdiff";
const DUMMYNAME: &str = "---DUMMY---";

fn usage(conf_msg: &str) -> String {
    format!(
        "Usage: debdiff [option]\n   or: debdiff [option] ... deb1 deb2\n   or: debdiff [option] ... changes1 changes2\n   or: debdiff [option] ... dsc1 dsc2\n   or: debdiff [option] ... --from deb1a deb1b ... --to deb2a deb2b ...\nValid options are:\n    --no-conf, --noconf\n                          Don't read devscripts config files;\n                          must be the first option given\n   --help, -h             Display this message\n   --version, -v          Display version and copyright info\n   --move FROM TO,        The prefix FROM in first packages has\n     -m FROM TO             been renamed TO in the new packages\n                            only affects comparing binary packages\n                            (multiple permitted)\n   --move-regex FROM TO,  The prefix FROM in first packages has\n                            been renamed TO in the new packages\n                            only affects comparing binary packages\n                            (multiple permitted), using regexp substitution\n   --dirs, -d             Note changes in directories as well as files\n   --nodirs               Do not note changes in directories (default)\n   --nocontrol            Skip comparing control files\n   --control              Do compare control files\n   --controlfiles FILE,FILE,...\n                          Which control files to compare; default is just\n                            control; could include preinst, etc, config or\n                            ALL to compare all control files present\n   --wp, --wl, --wt       Pass the option -p, -l, -t respectively to wdiff\n                            (only one should be used)\n   --wdiff-source-control When processing source packages, compare control\n                            files as with --control for binary packages\n   --no-wdiff-source-control\n                          Do not do so (default)\n   --show-moved           Indicate also all files which have moved\n                            between packages\n   --noshow-moved         Do not also indicate all files which have moved\n                            between packages (default)\n   --renamed FROM TO      The package formerly called FROM has been\n                            renamed TO; only of interest with --show-moved\n                            (multiple permitted)\n   --quiet, -q            Be quiet if no differences were found\n   --exclude PATTERN      Exclude files whose basenames match PATTERN\n   --ignore-space, -w     Ignore whitespace in diffs\n   --diffstat             Include the result of diffstat before the diff\n   --no-diffstat          Do not do so (default)\n   --auto-ver-sort        When comparing source packages, ensure the\n                          comparison is performed in version order\n   --no-auto-ver-sort     Do not do so (default)\n   --unpack-tarballs      Unpack tarballs found in the top level source\n                          directory (default)\n   --no-unpack-tarballs   Do not do so\n   --apply-patches        If either old or new package is in 3.0 (quilt)\n                          format, apply the patch series and remove .pc\n                          before comparison\n   --no-apply-patches     Do not do so (default)\n\nDefault settings modified by devscripts configuration files:\n{}\n\nUse the diffoscope package for deeper comparisons of .deb files.\n",
        conf_msg
    )
}

const VERSION_BODY: &str = "This is debdiff, from the Debian devscripts package, version 2.23.7ubuntu0.2\nThis code is copyright 1999,2000,2001 by Julian Gilbey <jdg@debian.org>,\nbased on original code which is copyright 1998,1999 by\nYann Dirson <dirson@debian.org>\nThis program comes with ABSOLUTELY NO WARRANTY.\nYou are free to redistribute this code under the terms of the\nGNU General Public License, version 2 ONLY.\n";

// ---------------------------------------------------------------------------
// fatal() — mirrors the Perl helper: "prog: fatal error at line N:\nMSG\n"
// with trailing "\n\n" collapsed to "\n" and NULs stripped. die => exit 255.
// ---------------------------------------------------------------------------

thread_local! {
    /// Perl's $! — set by the most recent failed syscall-ish operation.
    static LAST_ERRNO: Cell<i32> = const { Cell::new(0) };
    /// Perl's $?>>8 — exit code of the most recent waited-for child.
    static LAST_CHILD: Cell<i32> = const { Cell::new(0) };
}

fn set_errno(e: &io::Error) {
    LAST_ERRNO.with(|c| c.set(e.raw_os_error().unwrap_or(0)));
}

fn set_child(code: i32) {
    LAST_CHILD.with(|c| c.set(code));
}

/// die exit status: $! if nonzero, else $?>>8 if nonzero, else 255.
fn die_status() -> i32 {
    let e = LAST_ERRNO.with(|c| c.get());
    if e != 0 {
        return e;
    }
    let ch = LAST_CHILD.with(|c| c.get());
    if ch != 0 {
        return ch;
    }
    255
}

fn fatal(prog: &str, line: u32, msg: &str) -> ! {
    let msg = msg.replace('\0', "");
    let mut out = format!("{}: fatal error at line {}:\n{}\n", prog, line, msg);
    while out.ends_with("\n\n") {
        out.pop();
    }
    let _ = io::stderr().write_all(out.as_bytes());
    std::process::exit(die_status());
}

fn fatal_errno(prog: &str, line: u32, msg: &str, e: &io::Error) -> ! {
    fatal(prog, line, &format!("{}: {}", msg.trim_end(), errno_str(e)));
}

fn errno_str(e: &io::Error) -> String {
    // Perl's $! stringifies to the strerror text.
    e.to_string()
        .split(" (os error")
        .next()
        .unwrap_or("")
        .to_string()
}

fn warn(msg: &str) {
    let _ = io::stderr().write_all(msg.as_bytes());
}

// ---------------------------------------------------------------------------
// Config file handling — mirrors the shell-sourced devscripts.conf/.devscripts
// ---------------------------------------------------------------------------

struct Conf {
    vars: BTreeMap<String, String>,
    msg: String,
}

const CONF_DEFAULTS: [(&str, &str); 11] = [
    ("DEBDIFF_APPLY_PATCHES", "no"),
    ("DEBDIFF_AUTO_VER_SORT", "no"),
    ("DEBDIFF_CONTROL", "yes"),
    ("DEBDIFF_CONTROLFILES", "control"),
    ("DEBDIFF_DIRS", "no"),
    ("DEBDIFF_SHOW_DIFFSTAT", "no"),
    ("DEBDIFF_SHOW_MOVED", "no"),
    ("DEBDIFF_UNPACK_TARBALLS", "yes"),
    ("DEBDIFF_WDIFF_OPT", ""),
    ("DEBDIFF_WDIFF_SOURCE_CONTROL", "no"),
    ("DEBRELEASE_DEBS_DIR", ".."),
];

fn read_config(no_conf: bool) -> Conf {
    if no_conf {
        return Conf {
            vars: BTreeMap::new(),
            msg: "  (no configuration files read)".to_string(),
        };
    }
    let mut vars: BTreeMap<String, String> = CONF_DEFAULTS
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();

    let mut files = vec![PathBuf::from("/etc/devscripts.conf")];
    if let Ok(home) = env::var("HOME") {
        files.push(PathBuf::from(home).join(".devscripts"));
    }
    for f in &files {
        let Ok(text) = fs::read_to_string(f) else {
            continue;
        };
        for raw in text.lines() {
            // crude shell-assignment emulation: NAME=value or export NAME=value
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let line = line.strip_prefix("export ").unwrap_or(line).trim();
            let Some(eq) = line.find('=') else { continue };
            let name = line[..eq].trim();
            if !vars.contains_key(name) {
                continue;
            }
            let mut val = line[eq + 1..].trim().to_string();
            // strip a trailing comment for unquoted values
            if !(val.starts_with('"') || val.starts_with('\'')) {
                if let Some(h) = val.find(" #") {
                    val.truncate(h);
                    val = val.trim_end().to_string();
                }
            }
            if val.len() >= 2
                && ((val.starts_with('"') && val.ends_with('"'))
                    || (val.starts_with('\'') && val.ends_with('\'')))
            {
                val = val[1..val.len() - 1].to_string();
            }
            vars.insert(name.to_string(), val);
        }
    }

    // validity checks
    for (k, fallback) in [
        ("DEBDIFF_DIRS", "no"),
        ("DEBDIFF_CONTROL", "yes"),
        ("DEBDIFF_SHOW_MOVED", "no"),
        ("DEBDIFF_SHOW_DIFFSTAT", "no"),
        ("DEBDIFF_WDIFF_SOURCE_CONTROL", "no"),
        ("DEBDIFF_AUTO_VER_SORT", "no"),
        ("DEBDIFF_UNPACK_TARBALLS", "yes"),
        ("DEBDIFF_APPLY_PATCHES", "no"),
    ] {
        if !["yes", "no"].contains(&vars[k].as_str()) {
            vars.insert(k.to_string(), fallback.to_string());
        }
    }
    // DEBRELEASE_DEBS_DIR: s%/+%/% then s%(.)/$%$1%
    let d = vars.get("DEBRELEASE_DEBS_DIR").cloned().unwrap_or_default();
    let mut nd = String::new();
    let mut prev_slash = false;
    for c in d.chars() {
        if c == '/' {
            if !prev_slash {
                nd.push('/');
            }
            prev_slash = true;
        } else {
            nd.push(c);
            prev_slash = false;
        }
    }
    // remove one trailing slash when preceded by a char
    if nd.len() >= 2 && nd.ends_with('/') {
        nd.pop();
    }
    vars.insert("DEBRELEASE_DEBS_DIR".to_string(), nd);

    let mut msg = String::new();
    for (k, dflt) in &CONF_DEFAULTS {
        let v = vars.get(*k).map(|s| s.as_str()).unwrap_or("");
        if v != *dflt {
            msg.push_str(&format!("  {}={}\n", k, v));
        }
    }
    if msg.is_empty() {
        msg = "  (none)\n".to_string();
    }
    while msg.ends_with("\n\n") {
        msg.pop();
    }
    // chomp removes ONE trailing newline
    if msg.ends_with('\n') {
        msg.pop();
    }
    Conf { vars, msg }
}

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Move {
    regex: bool,
    from: String,
    to: String,
}

struct Opts {
    operands: Vec<String>,
    moves: Vec<Move>,
    renamed: BTreeMap<String, String>,
    excludes: Vec<String>,
    ignore_dirs: bool,
    compare_control: bool,
    controlfiles: String,
    show_moved: bool,
    quiet: bool,
    wdiff_opt: String,
    diff_opts: Vec<String>,
    show_diffstat: bool,
    wdiff_source_control: bool,
    auto_ver_sort: bool,
    unpack_tarballs: bool,
    apply_patches: bool,
    opt_debsdir: Option<String>,
    type_: Option<String>,
}

fn malformed(prog: &str, arg: &str, line: u32) -> ! {
    fatal(
        prog,
        line,
        &format!(
            "Malformed command-line option {}; run {} --help for more info",
            arg, prog
        ),
    )
}

/// Custom option loop; stops at first non-option or --from.
/// `o` carries config-derived defaults; seen options overwrite (last wins).
/// `conf_msg` is the "modified config" block shown by --help.
fn parse_opts(args: &[String], prog: &str, conf_msg: &str, mut o: Opts) -> Opts {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--help" | "-h" => {
                print!("{}", usage(conf_msg));
                std::process::exit(0);
            }
            "--version" | "-v" => {
                print!("{}", VERSION_BODY);
                std::process::exit(0);
            }
            "--move" | "--move-regex" | "-m" => {
                if args.len() - i < 3 {
                    malformed(prog, a, 233);
                }
                let regex = a == "--move-regex";
                i += 1;
                let mut from = args[i].clone();
                let mut to = args[i + 1].clone();
                i += 2;
                // s%^./%/% — only a leading "./"
                if let Some(r) = from.strip_prefix("./") {
                    from = format!("/{}", r);
                }
                if let Some(r) = to.strip_prefix("./") {
                    to = format!("/{}", r);
                }
                if regex {
                    from = from.replace(':', "\\:");
                    to = to.replace(':', "\\:");
                }
                o.moves.push(Move { regex, from, to });
            }
            "--renamed" => {
                if args.len() - i < 3 {
                    malformed(prog, a, 255);
                }
                i += 1;
                o.renamed.insert(args[i].clone(), args[i + 1].clone());
                i += 2;
            }
            "--exclude" => {
                if args.len() - i < 2 {
                    malformed(prog, a, 264);
                }
                i += 1;
                o.excludes.push(args[i].clone());
                i += 1;
            }
            _ if a.starts_with("--exclude=") => {
                o.excludes.push(a["--exclude=".len()..].to_string());
                i += 1;
            }
            "--controlfiles" => {
                if args.len() - i < 2 {
                    malformed(prog, a, 275);
                }
                i += 1;
                o.controlfiles = args[i].clone();
                i += 1;
            }
            _ if a.starts_with("--controlfiles=") => {
                o.controlfiles = a["--controlfiles=".len()..].to_string();
                i += 1;
            }
            "--debs-dir" => {
                if args.len() - i < 2 {
                    malformed(prog, a, 284);
                }
                i += 1;
                o.opt_debsdir = Some(args[i].clone());
                i += 1;
            }
            _ if a.starts_with("--debs-dir=") => {
                o.opt_debsdir = Some(a["--debs-dir=".len()..].to_string());
                i += 1;
            }
            "--dirs" | "-d" => {
                o.ignore_dirs = false;
                i += 1;
            }
            "--nodirs" => {
                o.ignore_dirs = true;
                i += 1;
            }
            "--quiet" | "-q" => {
                o.quiet = true;
                i += 1;
            }
            "--show-moved" | "-s" => {
                o.show_moved = true;
                i += 1;
            }
            "--noshow-moved" => {
                o.show_moved = false;
                i += 1;
            }
            "--nocontrol" => {
                o.compare_control = false;
                i += 1;
            }
            "--control" => {
                o.compare_control = true;
                i += 1;
            }
            "--from" => {
                o.type_ = Some("debs".to_string());
                // --from stays in operands; consumed by the debs loop
                o.operands = args[i..].to_vec();
                return o;
            }
            "--wp" => {
                o.wdiff_opt = "-p".to_string();
                i += 1;
            }
            "--wl" => {
                o.wdiff_opt = "-l".to_string();
                i += 1;
            }
            "--wt" => {
                o.wdiff_opt = "-t".to_string();
                i += 1;
            }
            "--ignore-space" | "-w" => {
                o.diff_opts.push("-w".to_string());
                i += 1;
            }
            "--diffstat" => {
                o.show_diffstat = true;
                i += 1;
            }
            _ if a == "--nodiffstat" || a == "--no-diffstat" => {
                o.show_diffstat = false;
                i += 1;
            }
            "--wdiff-source-control" => {
                o.wdiff_source_control = true;
                i += 1;
            }
            _ if a == "--nowdiff-source-control" || a == "--no-wdiff-source-control" => {
                o.wdiff_source_control = false;
                i += 1;
            }
            "--auto-ver-sort" => {
                o.auto_ver_sort = true;
                i += 1;
            }
            _ if a == "--noauto-ver-sort" || a == "--no-auto-ver-sort" => {
                o.auto_ver_sort = false;
                i += 1;
            }
            "--unpack-tarballs" => {
                o.unpack_tarballs = true;
                i += 1;
            }
            _ if a == "--nounpack-tarballs" || a == "--no-unpack-tarballs" => {
                o.unpack_tarballs = false;
                i += 1;
            }
            "--apply-patches" => {
                o.apply_patches = true;
                i += 1;
            }
            _ if a == "--noapply-patches" || a == "--no-apply-patches" => {
                o.apply_patches = false;
                i += 1;
            }
            "--noconf" | "--no-conf" => {
                fatal(
                    prog,
                    232,
                    "--no-conf is only acceptable as the first command-line option!",
                );
            }
            _ if a.starts_with('-') => {
                fatal(
                    prog,
                    232,
                    &format!(
                        "Unrecognised command-line option {}; run {} --help for more info",
                        a, prog
                    ),
                );
            }
            _ => {
                o.operands = args[i..].to_vec();
                return o;
            }
        }
    }
    o
}

// ---------------------------------------------------------------------------
// Process helpers — spawn() with wait_child semantics
// ---------------------------------------------------------------------------

/// Dpkg::IPC::spawn die for an uncaught nonzero child:
/// "prog: error: CMD args subprocess returned exit status N" then exit N
/// (die propagates $?>>8).
fn spawn_die(prog: &str, desc: &str, code: i32) -> ! {
    let _ = writeln!(
        io::stderr(),
        "{}: error: {} subprocess returned exit status {}",
        prog,
        desc,
        code
    );
    std::process::exit(if code > 0 { code } else { die_status() });
}

fn have_tool(name: &str) -> bool {
    // equivalent of `command -v name >/dev/null 2>&1`
    if let Ok(path) = env::var("PATH") {
        for dir in path.split(':') {
            let p = Path::new(dir).join(name);
            if p.is_file() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if p.metadata()
                        .map(|m| m.permissions().mode() & 0o111 != 0)
                        .unwrap_or(false)
                    {
                        return true;
                    }
                }
                #[cfg(not(unix))]
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Perl -r test: file exists and is readable (access R_OK semantics,
/// approximated by a successful open — dirs open fine on Linux).
fn perl_r(p: &Path) -> bool {
    match fs::File::open(p) {
        Ok(_) => true,
        Err(e) => {
            set_errno(&e);
            false
        }
    }
}

fn dpkg_deb_c(deb: &str, line: u32) -> String {
    let out = match Command::new("dpkg-deb")
        .arg("-c")
        .arg(deb)
        .env("LC_ALL", "C")
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            set_errno(&e);
            fatal(PROG, line, &format!("dpkg-deb -c {} failed!", deb));
        }
    };
    if !out.status.success() {
        set_child(out.status.code().unwrap_or(-1));
        fatal(PROG, line, &format!("dpkg-deb -c {} failed!", deb));
    }
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn dpkg_deb_i(deb: &str, line: u32) -> String {
    let out = match Command::new("dpkg-deb")
        .arg("-I")
        .arg(deb)
        .env("LC_ALL", "C")
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            set_errno(&e);
            fatal(PROG, line, &format!("dpkg-deb -I {} failed!", deb));
        }
    };
    if !out.status.success() {
        set_child(out.status.code().unwrap_or(-1));
        fatal(PROG, line, &format!("dpkg-deb -I {} failed!", deb));
    }
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn dpkg_deb_e(debpath: &str, dir: &Path) -> Result<(), String> {
    let st = match Command::new("dpkg-deb")
        .arg("-e")
        .arg(debpath)
        .arg(dir)
        .status()
    {
        Ok(s) => s,
        Err(e) => {
            set_errno(&e);
            return Err(errno_str(&e));
        }
    };
    if st.success() {
        Ok(())
    } else {
        set_child(st.code().unwrap_or(-1));
        Err(format!("dpkg-deb -e {} failed!", debpath))
    }
}

// ---------------------------------------------------------------------------
// process_debc / process_deb_i
// ---------------------------------------------------------------------------

/// Transform `dpkg-deb -c` output into debdiff's canonical file lines.
fn process_debc(data: &str, ignore_dirs: bool, moves: &[Move], apply_moves: bool) -> Vec<String> {
    // s/^(\S+)\s+(\S+)\s+(\S+\s+){3}/$1  $2   /mg
    // s/   \.\//   \//mg ; drop lines ending "   /"
    let re1 = regex::Regex::new(r"^(\S+)\s+(\S+)\s+(\S+\s+){3}").unwrap();
    let mut out: Vec<String> = Vec::new();
    for line in data.lines() {
        let mut l = re1.replace(line, "$1  $2   ").to_string();
        // s/   \./   \//mg  -> replace "   ./" with "   /"
        l = l.replace("   ./", "   /");
        if l.ends_with("   /") {
            continue; // root dir entry
        }
        if ignore_dirs && l.ends_with('/') {
            continue;
        }
        out.push(l);
    }
    if apply_moves && !moves.is_empty() {
        // split into [perms, owner, rest] then apply substitutions to rest
        let mut parts: Vec<(String, String, String)> = Vec::with_capacity(out.len());
        for l in &out {
            // format: "perms  owner   rest" — perms no spaces, 2sp, owner no
            // spaces (owner/group has no space), 3sp, rest
            if let Some(p1) = l.find("  ") {
                let perms = &l[..p1];
                let rest1 = &l[p1 + 2..];
                if let Some(p2) = rest1.find("   ") {
                    let owner = &rest1[..p2];
                    let rest = &rest1[p2 + 3..];
                    parts.push((perms.to_string(), owner.to_string(), rest.to_string()));
                    continue;
                }
            }
            parts.push((String::new(), String::new(), l.clone()));
        }
        for m in moves {
            for p in parts.iter_mut() {
                if m.regex {
                    // s:$from:$to:g — from/to already have ':' escaped to '\:'
                    // build regex by unescaping '\:' back to ':' then using
                    // ':' as delimiter semantics: pattern is $from with \:
                    // meaning literal ':' in the pattern text.
                    let pat = m.from.replace("\\:", ":");
                    if let Ok(re) = regex::Regex::new(&pat) {
                        p.2 = re
                            .replace_all(&p.2, |_: &regex::Captures| m.to.replace("\\:", ":"))
                            .to_string();
                    }
                    // invalid regex: eval fails, substitution skipped
                } else {
                    // s/\Q$from\E/$to/ — first occurrence, literal
                    if let Some(idx) = p.2.find(&m.from) {
                        p.2 = format!("{}{}{}", &p.2[..idx], m.to, &p.2[idx + m.from.len()..]);
                    }
                }
            }
        }
        out = parts
            .into_iter()
            .map(|(a, b, c)| format!("{}  {}   {}", a, b, c))
            .collect();
    }
    out
}

/// Process `dpkg-deb -I` output: control-file entries before `Package:`.
fn process_deb_i(data: &str) -> Vec<String> {
    // ^\s+\d+\s+bytes,\s+\d+\s+lines\s+(\*)?\s+([-\w]+)
    let re = regex::Regex::new(r"^\s+\d+\s+bytes,\s+\d+\s+lines\s+(\*)?\s+([-\w]+)").unwrap();
    let mut out = Vec::new();
    for line in data.lines() {
        if line.starts_with("Package:") {
            break;
        }
        let Some(cap) = re.captures(line) else {
            continue;
        };
        let starred = cap.get(1).is_some();
        let name = cap.get(2).unwrap().as_str();
        let perms = if starred { "-rwxr-xr-x" } else { "-rw-r--r--" };
        out.push(format!("{}  root/root   DEBIAN/{}", perms, name));
    }
    out
}

// ---------------------------------------------------------------------------
// Debian version comparison (Dpkg::Version) for versort
// ---------------------------------------------------------------------------

fn deb_version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    // returns ordering of a vs b per dpkg --compare-versions
    let (ea, ra) = split_epoch_rev(a);
    let (eb, rb) = split_epoch_rev(b);
    ea.cmp(&eb)
        .then_with(|| verrevcmp(&ra.0, &rb.0))
        .then_with(|| deb_rev_cmp(&ra.1, &rb.1))
}

fn split_epoch_rev(v: &str) -> (u64, (String, String)) {
    let (epoch, rest) = match v.find(':') {
        Some(i) => {
            let e: u64 = v[..i].parse().unwrap_or(0);
            (e, &v[i + 1..])
        }
        None => (0, v),
    };
    // Debian revision: last '-' that is not part of upstream... dpkg uses the
    // LAST hyphen? Actually dpkg splits at the last '-' — no: upstream may
    // contain hyphens; revision is after the last '-'. dpkg: rfind('-').
    match rest.rfind('-') {
        Some(i) => (epoch, (rest[..i].to_string(), rest[i + 1..].to_string())),
        None => (epoch, (rest.to_string(), String::new())),
    }
}

fn char_order(c: u8) -> i32 {
    // dpkg verrevcmp order(): digit=0, alpha=ASCII, '~'=-1, other=c+256,
    // end-of-string(0)=256
    if c.is_ascii_digit() {
        0
    } else if c.is_ascii_alphabetic() {
        c as i32
    } else if c == b'~' {
        -1
    } else {
        c as i32 + 256
    }
}

/// verrevcmp — faithful port of dpkg's verrevcmp for upstream/revision parts.
fn verrevcmp(a: &str, b: &str) -> std::cmp::Ordering {
    let a = a.as_bytes();
    let b = b.as_bytes();
    let (mut i, mut j) = (0usize, 0usize);
    while i < a.len() || j < b.len() {
        // non-digit comparison loop
        while (i < a.len() && !a[i].is_ascii_digit()) || (j < b.len() && !b[j].is_ascii_digit()) {
            let ac = if i < a.len() {
                char_order(a[i])
            } else {
                char_order(0)
            };
            let bc = if j < b.len() {
                char_order(b[j])
            } else {
                char_order(0)
            };
            if ac != bc {
                return if ac < bc {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                };
            }
            i += 1;
            j += 1;
        }
        // digit runs: skip leading zeros, compare digit-by-digit
        while i < a.len() && a[i] == b'0' {
            i += 1;
        }
        while j < b.len() && b[j] == b'0' {
            j += 1;
        }
        let mut first_diff = 0i32;
        while i < a.len() && j < b.len() && a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            if first_diff == 0 {
                first_diff = a[i] as i32 - b[j] as i32;
            }
            i += 1;
            j += 1;
        }
        if i < a.len() && a[i].is_ascii_digit() {
            return std::cmp::Ordering::Greater;
        }
        if j < b.len() && b[j].is_ascii_digit() {
            return std::cmp::Ordering::Less;
        }
        if first_diff != 0 {
            return if first_diff < 0 {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
    }
    std::cmp::Ordering::Equal
}

/// Debian revision comparison — same algorithm as upstream in dpkg.
fn deb_rev_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    verrevcmp(a, b)
}

// ---------------------------------------------------------------------------
// wdiff_control_files
// ---------------------------------------------------------------------------

fn wdiff_control_files(
    dir1: &Path,
    dir2: &Path,
    debname: &str,
    controlfiles: &str,
    origstatus: i32,
    wdiff_opt: &str,
    quiet: bool,
) -> i32 {
    let mut status = origstatus;
    let cf_list: Vec<String> = if controlfiles == "ALL" {
        // only need to list one directory; all files except md5sums
        let mut v: Vec<String> = fs::read_dir(dir1)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|n| !n.starts_with('.') && !n.contains("md5sums"))
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    } else {
        controlfiles.split(',').map(|s| s.to_string()).collect()
    };
    for cf in cf_list {
        let f1 = dir1.join(&cf);
        let f2 = dir2.join(&cf);
        if !f1.is_file() || !f2.is_file() {
            continue;
        }
        if ["control", "conffiles", "shlibs"].contains(&cf.as_str()) {
            for f in [&f1, &f2] {
                normalize_control_file(f);
            }
        }
        let usepkgname = if debname == DUMMYNAME {
            String::new()
        } else {
            format!(" of package {}", debname)
        };
        let mut cmd = Command::new("wdiff");
        cmd.arg("-n");
        if !wdiff_opt.is_empty() {
            cmd.arg(wdiff_opt);
        }
        cmd.arg(&f1).arg(&f2);
        let out = cmd
            .output()
            .unwrap_or_else(|e| fatal(PROG, 1191, &format!("spawn failed: {}", errno_str(&e))));
        let code = out.status.code().unwrap_or(-1);
        let wdiff = String::from_utf8_lossy(&out.stdout).to_string();
        let wdiff_error = String::from_utf8_lossy(&out.stderr).to_string();
        if code != 0 && code != 1 {
            print!("{}", wdiff_error);
            warn("wdiff failed\n");
            continue;
        }
        if code == 0 {
            if !quiet {
                println!(
                    "\nNo differences were encountered between the {} files{}",
                    cf, usepkgname
                );
            }
        } else if !wdiff_opt.is_empty() {
            let cap = capitalize(&cf);
            let msg = format!("{} files{}: wdiff output", cap, usepkgname);
            println!("\n{}\n{}", msg, "-".repeat(msg.len()));
            print!("{}", wdiff);
            status = 1;
        } else {
            let lines: Vec<&str> = wdiff
                .lines()
                .filter(|l| l.contains("[-") || l.contains("{+"))
                .collect();
            let cap = capitalize(&cf);
            let msg = format!(
                "{} files{}: lines which differ (wdiff format)",
                cap, usepkgname
            );
            println!("\n{}\n{}", msg, "-".repeat(msg.len()));
            println!("{}", lines.join("\n"));
            status = 1;
        }
    }
    status
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Sort control-file paragraphs (continuation lines join previous header)
/// and rewrite with mode 0644, like the reference.
/// Headers keep their trailing newline during sort, exactly like Perl's <>.
fn normalize_control_file(path: &Path) {
    let data = match fs::read(path) {
        Ok(d) => d,
        Err(e) => fatal(
            PROG,
            1166,
            &format!("Cannot read {}: {}", path.display(), errno_str(&e)),
        ),
    };
    let text = String::from_utf8_lossy(&data);
    // Perl <> keeps "\n" on each line; split_inclusive preserves that.
    let mut hdrs: Vec<String> = Vec::new();
    for line in text.split_inclusive('\n') {
        let starts_ws = line
            .chars()
            .next()
            .map(|c| c.is_whitespace())
            .unwrap_or(false);
        if starts_ws && !hdrs.is_empty() {
            hdrs.last_mut().unwrap().push_str(line);
        } else {
            hdrs.push(line.to_string());
        }
    }
    // a final line without trailing newline still becomes a header element
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o644));
    }
    hdrs.sort();
    let out: String = hdrs.concat();
    if fs::write(path, out).is_err() {
        fatal(
            PROG,
            1176,
            &format!(
                "Cannot write {}: {}",
                path.display(),
                errno_str(&io::Error::last_os_error())
            ),
        );
    }
}

// ---------------------------------------------------------------------------
// Temp dirs (File::Temp equivalents — we just use std::env::temp_dir + pid)
// ---------------------------------------------------------------------------

fn mktmpdir() -> PathBuf {
    for n in 0..1000u32 {
        let p = env::temp_dir().join(format!("debdiff{}-{}", std::process::id(), n));
        if fs::create_dir(&p).is_ok() {
            return p;
        }
    }
    fatal(PROG, 1228, "Couldn't create temp directory");
}

struct TmpFile {
    path: PathBuf,
}

impl TmpFile {
    fn new(suffix: &str) -> Self {
        for n in 0..1000u32 {
            let p = env::temp_dir().join(format!("debdiff{}-{}{}", std::process::id(), n, suffix));
            if !p.exists() {
                let _ = fs::File::create(&p);
                return TmpFile { path: p };
            }
        }
        fatal(PROG, 0, "Couldn't create temp file");
    }
}

impl Drop for TmpFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct TmpDir {
    path: PathBuf,
}

impl TmpDir {
    fn new() -> Self {
        TmpDir { path: mktmpdir() }
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

// ---------------------------------------------------------------------------
// Main entry
// ---------------------------------------------------------------------------

pub fn run(args: &[String]) -> i32 {
    let prog = PROG;

    // --no-conf must be the FIRST argument (before config read)
    let no_conf = args
        .first()
        .map(|a| a == "--no-conf" || a == "--noconf")
        .unwrap_or(false);
    let conf = read_config(no_conf);

    // Apply config to option defaults
    let mut o = Opts {
        operands: vec![],
        moves: vec![],
        renamed: BTreeMap::new(),
        excludes: vec![],
        ignore_dirs: conf
            .vars
            .get("DEBDIFF_DIRS")
            .map(|v| v == "no")
            .unwrap_or(true),
        compare_control: conf
            .vars
            .get("DEBDIFF_CONTROL")
            .map(|v| v != "no")
            .unwrap_or(true),
        controlfiles: conf
            .vars
            .get("DEBDIFF_CONTROLFILES")
            .cloned()
            .unwrap_or_else(|| "control".to_string()),
        show_moved: conf
            .vars
            .get("DEBDIFF_SHOW_MOVED")
            .map(|v| v == "yes")
            .unwrap_or(false),
        quiet: false,
        wdiff_opt: {
            let v = conf
                .vars
                .get("DEBDIFF_WDIFF_OPT")
                .cloned()
                .unwrap_or_default();
            // /^-([plt])$/ — value must be like "-p"
            if v.len() == 2 && v.starts_with('-') && "plt".contains(v.as_bytes()[1] as char) {
                v
            } else {
                String::new()
            }
        },
        diff_opts: vec![],
        show_diffstat: conf
            .vars
            .get("DEBDIFF_SHOW_DIFFSTAT")
            .map(|v| v == "yes")
            .unwrap_or(false),
        wdiff_source_control: conf
            .vars
            .get("DEBDIFF_WDIFF_SOURCE_CONTROL")
            .map(|v| v == "yes")
            .unwrap_or(false),
        auto_ver_sort: conf
            .vars
            .get("DEBDIFF_AUTO_VER_SORT")
            .map(|v| v == "yes")
            .unwrap_or(false),
        unpack_tarballs: conf
            .vars
            .get("DEBDIFF_UNPACK_TARBALLS")
            .map(|v| v != "no")
            .unwrap_or(true),
        apply_patches: conf
            .vars
            .get("DEBDIFF_APPLY_PATCHES")
            .map(|v| v == "yes")
            .unwrap_or(false),
        opt_debsdir: None,
        type_: None,
    };
    // With --no-conf, defaults are the Perl initializers (not config vars):
    if no_conf {
        o.ignore_dirs = true;
        o.compare_control = true;
        o.controlfiles = "control".to_string();
        o.show_moved = false;
        o.wdiff_opt = String::new();
        o.show_diffstat = false;
        o.wdiff_source_control = false;
        o.auto_ver_sort = false;
        o.unpack_tarballs = true;
        o.apply_patches = false;
    }
    let mut debsdir = conf
        .vars
        .get("DEBRELEASE_DEBS_DIR")
        .cloned()
        .unwrap_or_else(|| "..".to_string());
    let mut debsdir_warning = format!(
        "config file specified DEBRELEASE_DEBS_DIR directory {} does not exist!",
        debsdir
    );
    if no_conf {
        debsdir = String::new();
        debsdir_warning = String::new();
    }

    // option parsing args (skip leading --no-conf/--noconf which was shifted)
    let opt_args: &[String] = if no_conf { &args[1..] } else { args };
    let mut o = parse_opts(opt_args, prog, &conf.msg, o);

    // --exclude basename warnings
    for e in &o.excludes {
        if e.contains('/') {
            warn(&format!(
                "{}: warning: --exclude patterns are matched against the basename, so --exclude='{}' will not exclude anything\n",
                prog, e
            ));
        }
    }

    let mut operands = std::mem::take(&mut o.operands);
    let mut guessed_version = 0;

    if let Some(d) = o.opt_debsdir.clone() {
        // s%^/+%/% ; s%(.)/$%$1%
        let mut nd = String::new();
        let bytes = d.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'/' {
                nd.push('/');
                while i < bytes.len() && bytes[i] == b'/' {
                    i += 1;
                }
            } else {
                let l = utf8_len(bytes[i]);
                nd.push_str(&d[i..i + l]);
                i += l;
            }
        }
        if nd.len() >= 2 && nd.ends_with('/') {
            nd.pop();
        }
        debsdir_warning = format!("--debs-dir directory {} does not exist!", nd);
        debsdir = nd;
    }

    // No operands: guess from debian/changelog in a source directory
    if operands.is_empty() {
        // Under --no-conf without --debs-dir, $debsdir is undef in the
        // reference: `-d $debsdir` warns, then fatal(undef) warns again
        // while interpolating @_ and dies with an empty message.
        if no_conf && o.opt_debsdir.is_none() {
            let f = std::env::args().next().unwrap_or_else(|| prog.to_string());
            let _ = writeln!(
                io::stderr(),
                "Use of uninitialized value $debsdir in -d at {} line 387.",
                f
            );
            let _ = writeln!(
                io::stderr(),
                "Use of uninitialized value $_[0] in join or string at {} line 1236.",
                f
            );
            // the failed -d stat leaves $! = ENOENT
            LAST_ERRNO.set(2);
            let _ = writeln!(io::stderr(), "{}: fatal error at line 387:", prog);
            std::process::exit(die_status());
        }
        let namepat_ok = |c: char| c.is_ascii_alphanumeric() || "-+.".contains(c);
        match fs::metadata(&debsdir) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => {
                // exists but not a dir: perl -d uses stat which succeeds,
                // so -d is simply false without setting $! meaningfully;
                // errno stays whatever it was — emulate with ENOTDIR? Perl
                // -d on a file returns false; $! unchanged (stat succeeded).
                fatal(prog, 387, &debsdir_warning);
            }
            Err(e) => {
                set_errno(&e);
                fatal(prog, 387, &debsdir_warning);
            }
        }
        let chl = Path::new("debian/changelog");
        if !perl_r(chl) {
            fatal(prog, 389, "Can't read file: debian/changelog");
        }
        let text = fs::read_to_string(chl).unwrap_or_default();
        for line in text.lines() {
            // /^(\w$namepat*)\s\((\d+:)?(.+)\)((\s+$namepat+)+)\;\surgency=.+$/
            if let Some((pkg, ver)) = parse_changelog_entry(line, &namepat_ok) {
                operands.insert(0, format!("{}/{}_{}.dsc", debsdir, pkg, ver));
                guessed_version += 1;
            }
            if guessed_version > 1 {
                break;
            }
        }
    }

    let mut type_ = o.type_.clone();
    if type_.is_none() {
        if operands.len() != 2 {
            fatal(
                prog,
                404,
                "Need exactly two deb files or changes files to compare",
            );
        }
        for f in &operands {
            if !perl_r(Path::new(f)) {
                fatal(prog, 408, &format!("Can't read file: {}", f));
            }
        }
        let t = if operands[0].ends_with(".deb") || operands[0].ends_with(".udeb") {
            "deb"
        } else if operands[0].ends_with(".changes") {
            "changes"
        } else if operands[0].ends_with(".dsc") {
            "dsc"
        } else {
            fatal(
                prog,
                416,
                "Could not recognise files; the names should end .deb, .udeb, .changes or .dsc",
            );
        };
        let ok2 = if t == "deb" {
            operands[1].ends_with(".deb") || operands[1].ends_with(".udeb")
        } else {
            operands[1].ends_with(&format!(".{}", t))
        };
        if !ok2 {
            fatal(
                prog,
                419,
                "The two filenames must have the same suffix, either .deb, .udeb, .changes or .dsc",
            );
        }
        type_ = Some(t.to_string());
    }
    let type_ = type_.unwrap();

    // Per-package data
    let mut debs1: BTreeMap<String, ()> = BTreeMap::new();
    let mut debs2: BTreeMap<String, ()> = BTreeMap::new();
    let mut files1: BTreeMap<String, String> = BTreeMap::new();
    let mut files2: BTreeMap<String, String> = BTreeMap::new();
    let mut d1: Vec<String> = Vec::new();
    let mut d2: Vec<String> = Vec::new();
    let mut dir1: Option<PathBuf> = None;
    let mut dir2: Option<PathBuf> = None;
    let mut debpaths1: BTreeMap<String, String> = BTreeMap::new();
    let mut debpaths2: BTreeMap<String, String> = BTreeMap::new();
    let mut singledeb: [Option<String>; 3] = [None, None, None];
    let mut common_debs: Vec<String> = Vec::new();
    let mut exit_status: i32 = 0;

    if type_ == "deb" {
        // two .deb operands
        let deb_a = operands[0].clone();
        let deb_b = operands[1].clone();
        singledeb[1] = Some(deb_a.clone());
        singledeb[2] = Some(deb_b.clone());
        let c1 = dpkg_deb_c(&deb_a, 451);
        let i1 = dpkg_deb_i(&deb_a, 463);
        let c2 = dpkg_deb_c(&deb_b, 451);
        let i2 = dpkg_deb_i(&deb_b, 463);
        d1 = process_debc(&c1, o.ignore_dirs, &o.moves, true);
        d1.extend(process_deb_i(&i1));
        d2 = process_debc(&c2, o.ignore_dirs, &[], false);
        d2.extend(process_deb_i(&i2));
    } else if type_ == "changes" || type_ == "debs" {
        let pwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut ops: Vec<String> = operands.clone();
        #[allow(clippy::needless_range_loop)]
        for i in 1..=2usize {
            let mut debs: Vec<String> = Vec::new();
            if type_ == "debs" {
                if ops.len() < 2 {
                    fatal(
                        prog,
                        479,
                        "Missing .deb names or missing --to!  (Run debdiff -h for help)\n",
                    );
                }
                ops.remove(0); // --from or --to
                while !ops.is_empty() && ops[0] != "--to" {
                    debs.push(ops.remove(0));
                }
                if debs.len() == 1 {
                    singledeb[i] = Some(debs[0].clone());
                }
            } else {
                let changes = ops.remove(0);
                let cpath = Path::new(&changes);
                // open CHANGES, $changes or fatal "Couldn't open $changes: $!"
                // (statement starts at 'open' -> reported line 495)
                let mut ch_file = match fs::File::open(cpath) {
                    Ok(f) => f,
                    Err(e) => {
                        set_errno(&e);
                        fatal(
                            prog,
                            495,
                            &format!("Couldn't open {}: {}", changes, errno_str(&e)),
                        );
                    }
                };
                let mut text = String::new();
                if let Err(e) = ch_file.read_to_string(&mut text) {
                    set_errno(&e);
                    fatal(
                        prog,
                        509,
                        &format!("Problem reading {}: {}", changes, errno_str(&e)),
                    );
                }
                let mut infiles = false;
                for line in text.lines() {
                    // last if $infiles and /^[^ ]/ — a non-space char ends it;
                    // empty lines do NOT match [^ ]
                    if infiles && !line.is_empty() && !line.starts_with(' ') {
                        break;
                    }
                    if line.starts_with("Files:") {
                        infiles = true;
                        continue;
                    }
                    if !infiles {
                        continue;
                    }
                    if let Some(file) = find_changes_deb(line) {
                        if file.contains('/') || file.contains('\0') {
                            fatal(
                                prog,
                                505,
                                &format!("File name contains invalid characters: {}", file),
                            );
                        }
                        let dir = cpath.parent().unwrap_or(Path::new("."));
                        debs.push(dir.join(&file).to_string_lossy().to_string());
                    }
                }
                if debs.len() == 1 {
                    singledeb[i] = Some(debs[0].clone());
                }
            }
            let (debs_map, files_map, dlist, debpaths) = if i == 1 {
                (&mut debs1, &mut files1, &mut d1, &mut debpaths1)
            } else {
                (&mut debs2, &mut files2, &mut d2, &mut debpaths2)
            };
            for deb in &debs {
                if !perl_r(Path::new(deb)) {
                    fatal(prog, 520, &format!("Can't read file: {}", deb));
                }
                let debc = dpkg_deb_c(deb, 532);
                let debi = dpkg_deb_i(deb, 543);
                let mut debname = deb.rsplit('/').next().unwrap_or(deb).to_string();
                if let Some(u) = debname.find('_') {
                    debname.truncate(u);
                }
                if i == 1 {
                    if let Some(r) = o.renamed.get(&debname) {
                        debname = r.clone();
                    }
                }
                if debs_map.contains_key(&debname) {
                    warn(&format!(
                        "Same package name appears more than once (possibly due to renaming): {}\n",
                        debname
                    ));
                } else {
                    debs_map.insert(debname.clone(), ());
                }
                debpaths.insert(debname.clone(), deb.clone());
                for f in process_debc(&debc, o.ignore_dirs, &o.moves, i == 1) {
                    let e = files_map.entry(f).or_default();
                    e.push_str(&format!("{}:", debname));
                }
                for c in process_deb_i(&debi) {
                    let e = files_map.entry(c).or_default();
                    e.push_str(&format!("{}:", debname));
                }
            }
            *dlist = files_map.keys().cloned().collect();
            let _ = env::set_current_dir(&pwd);
        }
        let _ = ops;
    } else {
        // type == "dsc" — handled by dedicated function which exits itself
        return dsc_compare(prog, &operands, &o, guessed_version, &mut exit_status);
    }

    compare_and_control(
        prog,
        &type_,
        &o,
        debs1,
        debs2,
        files1,
        files2,
        d1,
        d2,
        &mut dir1,
        &mut dir2,
        debpaths1,
        debpaths2,
        &mut singledeb,
        &mut common_debs,
        &mut exit_status,
    );

    exit_status
}

/// Find the deb filename in a .changes Files: line.
/// Matches / (\S*.u?deb)$/ — a literal space followed by a capture that is
/// non-space chars, one any-char, optional 'u', then "deb" at end of line.
/// Returns the captured text (which may itself contain a space in the
/// pathological case where the regex '.' swallows it).
fn find_changes_deb(line: &str) -> Option<String> {
    let bytes = line.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] != b' ' {
            continue;
        }
        let r = &line[i + 1..];
        if changes_deb_match(r) {
            return Some(r.to_string());
        }
    }
    None
}

fn changes_deb_match(r: &str) -> bool {
    let b = r.as_bytes();
    let n = b.len();
    if n < 4 || !r.ends_with("deb") {
        return false;
    }
    let no_space = |upto: usize| !b[..upto].contains(&b' ');
    // tail "Xdeb": '.'=X, u? empty — prefix R[..n-4] must be \S*
    if n >= 4 && no_space(n - 4) {
        return true;
    }
    // tail "Xudeb": '.'=X, u?='u' — requires R[n-4]=='u', prefix R[..n-5] \S*
    if n >= 5 && b[n - 4] == b'u' && no_space(n - 5) {
        return true;
    }
    false
}

fn parse_changelog_entry(
    line: &str,
    namepat_ok: &dyn Fn(char) -> bool,
) -> Option<(String, String)> {
    // /^(\w$namepat*)\s\((\d+:)?(.+)\)((\s+$namepat+)+)\;\surgency=.+$/
    // \w = [A-Za-z0-9_]; $namepat = [-+0-9a-z.] case-insensitive
    let b = line.as_bytes();
    let mut i = 0;
    // \w$namepat*  — first char \w, rest \w or namepat (namepat is superset
    // minus underscore? \w includes '_'; namepat doesn't. Perl \w$namepat*
    // means first \w then namepat* — so '_' only allowed as FIRST char? No:
    // (\w$namepat*) — \w matches one char, then $namepat* zero+.
    if i >= b.len() || !(b[i].is_ascii_alphanumeric() || b[i] == b'_') {
        return None;
    }
    i += 1;
    while i < b.len() {
        let c = b[i] as char;
        if namepat_ok(c) || c == '_' {
            // wait: namepat excludes '_'? $namepat=[-+0-9a-z.] i — no '_'.
            // but \w first only. So subsequent '_' NOT allowed.
            if c == '_' {
                break;
            }
            i += 1;
        } else {
            break;
        }
    }
    let pkg = &line[..i];
    // \s
    if i >= b.len() || !b[i].is_ascii_whitespace() {
        return None;
    }
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= b.len() || b[i] != b'(' {
        return None;
    }
    i += 1;
    // (\d+:)? optional epoch
    let mut j = i;
    let mut epoch_digits = 0;
    while j < b.len() && b[j].is_ascii_digit() {
        j += 1;
        epoch_digits += 1;
    }
    if epoch_digits > 0 && j < b.len() && b[j] == b':' {
        j += 1;
    } else {
        j = i; // no epoch
    }
    // (.+) greedy up to ')' — version
    let close = line[j..].rfind(')')? + j;
    let ver = &line[j..close];
    if ver.is_empty() {
        return None;
    }
    // ((\s+$namepat+)+)\;\surgency=.+$
    let mut k = close + 1;
    // one or more groups of whitespace+namepat+
    let mut matched_dist = false;
    loop {
        let mut m = k;
        if m >= b.len() || !b[m].is_ascii_whitespace() {
            break;
        }
        while m < b.len() && b[m].is_ascii_whitespace() {
            m += 1;
        }
        let start = m;
        while m < b.len() && namepat_ok(b[m] as char) {
            m += 1;
        }
        if m == start {
            break;
        }
        k = m;
        matched_dist = true;
    }
    if !matched_dist {
        return None;
    }
    if k >= b.len() || b[k] != b';' {
        return None;
    }
    k += 1;
    // \surgency=.+$
    let rest = &line[k..];
    let rest_t = rest.trim_start();
    if !rest_t.starts_with("urgency=") {
        return None;
    }
    if rest_t["urgency=".len()..].trim().is_empty() {
        return None;
    }
    Some((pkg.to_string(), ver.to_string()))
}

fn utf8_len(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b < 0xE0 {
        2
    } else if b < 0xF0 {
        3
    } else {
        4
    }
}

// ---------------------------------------------------------------------------
// compare_and_control — file-list comparison then control-file wdiff
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn compare_and_control(
    prog: &str,
    type_: &str,
    o: &Opts,
    debs1: BTreeMap<String, ()>,
    debs2: BTreeMap<String, ()>,
    files1: BTreeMap<String, String>,
    files2: BTreeMap<String, String>,
    d1: Vec<String>,
    d2: Vec<String>,
    dir1: &mut Option<PathBuf>,
    dir2: &mut Option<PathBuf>,
    mut debpaths1: BTreeMap<String, String>,
    mut debpaths2: BTreeMap<String, String>,
    singledeb: &mut [Option<String>; 3],
    common_debs: &mut Vec<String>,
    exit_status: &mut i32,
) {
    // package-level gains/losses/common
    let mut deb_counts: BTreeMap<String, i32> = BTreeMap::new();
    for k in debs1.keys() {
        *deb_counts.entry(k.clone()).or_default() -= 1;
    }
    for k in debs2.keys() {
        *deb_counts.entry(k.clone()).or_default() += 1;
    }
    let deblosses: Vec<String> = deb_counts
        .iter()
        .filter(|(_, v)| **v < 0)
        .map(|(k, _)| k.clone())
        .collect();
    let debgains: Vec<String> = deb_counts
        .iter()
        .filter(|(_, v)| **v > 0)
        .map(|(k, _)| k.clone())
        .collect();
    *common_debs = deb_counts
        .iter()
        .filter(|(_, v)| **v == 0)
        .map(|(k, _)| k.clone())
        .collect();

    if o.show_moved && type_ != "deb" {
        if !debgains.is_empty() {
            let msg = "Warning: these package names were in the second list but not in the first:";
            println!("{}\n{}", msg, "-".repeat(msg.len()));
            println!("{}\n", debgains.join("\n"));
        }
        if !deblosses.is_empty() {
            if !debgains.is_empty() {
                println!();
            }
            let msg = "Warning: these package names were in the first list but not in the second:";
            println!("{}\n{}", msg, "-".repeat(msg.len()));
            println!("{}\n", deblosses.join("\n"));
        }

        // file-level package attribution
        let mut fcounts: BTreeMap<String, i32> = BTreeMap::new();
        for k in d1.iter() {
            *fcounts.entry(k.clone()).or_default() -= 1;
        }
        for k in d2.iter() {
            *fcounts.entry(k.clone()).or_default() += 1;
        }
        let old: Vec<String> = fcounts
            .iter()
            .filter(|(_, v)| **v < 0)
            .map(|(k, _)| k.clone())
            .collect();
        let new_: Vec<String> = fcounts
            .iter()
            .filter(|(_, v)| **v > 0)
            .map(|(k, _)| k.clone())
            .collect();
        let same: Vec<String> = fcounts
            .iter()
            .filter(|(_, v)| **v == 0)
            .map(|(k, _)| k.clone())
            .collect();

        // %changes{$from}{$to} = list of files
        let mut changes: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
        let mut funny: Vec<(String, Vec<String>, Vec<String>)> = Vec::new();

        for f in &old {
            if let Some(v) = files1.get(f) {
                for d in v.split(':').filter(|s| !s.is_empty()) {
                    changes
                        .entry((d.to_string(), "-".to_string()))
                        .or_default()
                        .push(f.clone());
                }
            }
        }
        for f in &new_ {
            if let Some(v) = files2.get(f) {
                for d in v.split(':').filter(|s| !s.is_empty()) {
                    changes
                        .entry(("-".to_string(), d.to_string()))
                        .or_default()
                        .push(f.clone());
                }
            }
        }
        for f in &same {
            let (Some(v1), Some(v2)) = (files1.get(f), files2.get(f)) else {
                continue;
            };
            if v1 == v2 {
                continue;
            }
            let fd1: Vec<&str> = v1.split(':').filter(|s| !s.is_empty()).collect();
            let fd2: Vec<&str> = v2.split(':').filter(|s| !s.is_empty()).collect();
            if fd1.len() == 1 && fd2.len() == 1 {
                changes
                    .entry((fd1[0].to_string(), fd2[0].to_string()))
                    .or_default()
                    .push(f.clone());
            } else {
                funny.push((
                    f.clone(),
                    fd1.iter().map(|s| s.to_string()).collect(),
                    fd2.iter().map(|s| s.to_string()).collect(),
                ));
            }
        }

        let mut changed = false;
        let mut deb1keys: Vec<String> = debs1.keys().cloned().collect();
        deb1keys.push("-".to_string());
        deb1keys.sort();
        deb1keys.dedup();
        // Perl: sort(keys %debs1), '-' — '-' sorts before letters? In Perl
        // sort, '-' (0x2D) < letters, so '-' comes FIRST in ASCII sort, but
        // the list is (sort keys), '-' appended at END.
        let mut ordered: Vec<String> = debs1.keys().cloned().collect();
        ordered.sort();
        ordered.push("-".to_string());
        let _ = deb1keys;
        let mut deb2keys: Vec<String> = debs2.keys().cloned().collect();
        deb2keys.sort();
        let mut deb2ordered = vec!["-".to_string()];
        deb2ordered.extend(deb2keys);

        for d1name in &ordered {
            if !changes.keys().any(|(a, _)| a == d1name) {
                continue;
            }
            for d2name in &deb2ordered {
                let key = (d1name.clone(), d2name.clone());
                let Some(files) = changes.get(&key) else {
                    continue;
                };
                if !changed {
                    println!(
                        "[The following lists of changes regard files as different if they have\ndifferent names, permissions or owners.]\n"
                    );
                }
                let msg = if d1name == "-" {
                    format!(
                        "New files in second set of .debs, found in package {}",
                        d2name
                    )
                } else if d2name == "-" {
                    format!(
                        "Files only in first set of .debs, found in package {}",
                        d1name
                    )
                } else {
                    format!("Files moved from package {} to package {}", d1name, d2name)
                };
                println!("{}\n{}", msg, "-".repeat(msg.len()));
                println!("{}\n", files.join("\n"));
                changed = true;
            }
        }
        if !funny.is_empty() {
            let msg =
                "Files moved or copied from at least TWO packages or to at least TWO packages";
            println!("{}\n{}", msg, "-".repeat(msg.len()));
            for (f, from, to) in &funny {
                println!("{}", f);
                println!(
                    "From package{}: {}",
                    if from.len() > 1 { "s" } else { "" },
                    from.join(", ")
                );
                println!(
                    "To package{}: {}",
                    if to.len() > 1 { "s" } else { "" },
                    to.join(", ")
                );
            }
            changed = true;
        }
        if !o.quiet && !changed {
            println!("File lists identical on package level (after any substitutions)");
        }
        if changed {
            *exit_status = 1;
        }
    } else {
        let mut fcounts: BTreeMap<String, i32> = BTreeMap::new();
        for k in &d1 {
            *fcounts.entry(k.clone()).or_default() -= 1;
        }
        for k in &d2 {
            *fcounts.entry(k.clone()).or_default() += 1;
        }
        let losses: Vec<String> = fcounts
            .iter()
            .filter(|(_, v)| **v < 0)
            .map(|(k, _)| k.clone())
            .collect();
        let gains: Vec<String> = fcounts
            .iter()
            .filter(|(_, v)| **v > 0)
            .map(|(k, _)| k.clone())
            .collect();
        if losses.is_empty() && gains.is_empty() {
            if !o.quiet {
                println!("File lists identical (after any substitutions)");
            }
        } else {
            println!(
                "[The following lists of changes regard files as different if they have\ndifferent names, permissions or owners.]\n"
            );
        }
        if !gains.is_empty() {
            let msg = if type_ == "debs" {
                "Files in second set of .debs but not in first".to_string()
            } else {
                let ext = if type_ == "deb" { "deb" } else { "changes" };
                format!("Files in second .{} but not in first", ext)
            };
            println!("{}\n{}", msg, "-".repeat(msg.len()));
            println!("{}", gains.join("\n"));
            *exit_status = 1;
        }
        if !losses.is_empty() {
            if !gains.is_empty() {
                println!();
            }
            let msg = if type_ == "debs" {
                "Files in first set of .debs but not in second".to_string()
            } else {
                let ext = if type_ == "deb" { "deb" } else { "changes" };
                format!("Files in first .{} but not in second", ext)
            };
            println!("{}\n{}", msg, "-".repeat(msg.len()));
            println!("{}", losses.join("\n"));
            *exit_status = 1;
        }
    }

    // control file comparison
    if singledeb[1].is_some() && singledeb[2].is_some() {
        *common_debs = vec![DUMMYNAME.to_string()];
        debpaths1.insert(DUMMYNAME.to_string(), singledeb[1].clone().unwrap());
        debpaths2.insert(DUMMYNAME.to_string(), singledeb[2].clone().unwrap());
    }
    if common_debs.is_empty() || !o.compare_control {
        return;
    }
    if !have_tool("wdiff") {
        warn("Can't compare control files; wdiff package not installed\n");
        return;
    }
    for debname in common_debs.clone() {
        let t1 = TmpDir::new();
        let t2 = TmpDir::new();
        *dir1 = Some(t1.path.clone());
        *dir2 = Some(t2.path.clone());
        // keep dirs alive until after wdiff — TmpDir drops at scope end,
        // but we stored paths; use mem::forget? Instead leak intentionally
        // is wrong; restructure: create dirs, run, then remove manually.
        std::mem::forget(t1);
        std::mem::forget(t2);
        let d1p = dir1.clone().unwrap();
        let d2p = dir2.clone().unwrap();
        let p1 = debpaths1.get(&debname).cloned().unwrap_or_default();
        let p2 = debpaths2.get(&debname).cloned().unwrap_or_default();
        if let Err(e) = dpkg_deb_e(&p1, &d1p) {
            let _ = fs::remove_dir_all(&d1p);
            let _ = fs::remove_dir_all(&d2p);
            fatal(prog, 1070, &e);
        }
        if let Err(e) = dpkg_deb_e(&p2, &d2p) {
            let _ = fs::remove_dir_all(&d1p);
            let _ = fs::remove_dir_all(&d2p);
            fatal(prog, 1070, &e);
        }
        *exit_status = wdiff_control_files(
            &d1p,
            &d2p,
            &debname,
            &o.controlfiles,
            *exit_status,
            &o.wdiff_opt,
            o.quiet,
        );
        let _ = fs::remove_dir_all(&d1p);
        let _ = fs::remove_dir_all(&d2p);
    }
}

// ---------------------------------------------------------------------------
// dsc comparison
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn dsc_compare(
    prog: &str,
    operands: &[String],
    o: &Opts,
    guessed_version: i32,
    exit_status: &mut i32,
) -> i32 {
    if operands.len() != 2 {
        fatal(
            prog,
            404,
            "Need exactly two deb files or changes files to compare",
        );
    }
    for f in operands {
        if !perl_r(Path::new(f)) {
            fatal(prog, 408, &format!("Can't read file: {}", f));
        }
    }
    let pwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    let mut origs: [Option<String>; 3] = [None, None, None];
    let mut diffs: [Option<String>; 3] = [None, None, None];
    let mut dscs: [Option<String>; 3] = [None, None, None];
    let mut dscformats: [Option<String>; 3] = [None, None, None];
    let mut versions: Vec<(String, usize)> = Vec::new(); // (version, index 1|2)

    for i in 1..=2usize {
        let dsc = &operands[i - 1];
        let dpath = Path::new(dsc);
        let ddir = {
            let p = dpath.parent().unwrap_or(Path::new("."));
            if p.as_os_str().is_empty() {
                Path::new(".")
            } else {
                p
            }
        };
        let dbname = dpath
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        // chdir dirname
        if env::set_current_dir(ddir).is_err() {
            fatal(
                prog,
                579,
                &format!(
                    "Couldn't chdir {}: {}",
                    ddir.display(),
                    errno_str(&io::Error::last_os_error())
                ),
            );
        }
        let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        dscs[i] = Some(format!("{}/{}", cwd.display(), dbname));
        let fpath = Path::new(&dbname);
        let text = match fs::read_to_string(fpath) {
            Ok(t) => t,
            Err(e) => fatal(
                prog,
                583,
                &format!("Couldn't open {}: {}", dsc, errno_str(&e)),
            ),
        };
        let mut infiles = false;
        for line in text.lines() {
            if line.starts_with("Files:") {
                infiles = true;
                continue;
            } else if let Some(f) = line.strip_prefix("Format: ") {
                dscformats[i] = Some(f.trim_end().to_string());
            } else if let Some(v) = line.strip_prefix("Version: ") {
                versions.push((v.trim_end().to_string(), i));
            }
            if !infiles {
                continue;
            }
            if line.trim().is_empty() {
                break;
            }
            // last if /^[-\w]+:/ — a field header ends the Files stanza
            {
                let mut k = 0usize;
                let lb = line.as_bytes();
                while k < lb.len()
                    && (lb[k].is_ascii_alphanumeric() || lb[k] == b'-' || lb[k] == b'_')
                {
                    k += 1;
                }
                if k > 0 && k < lb.len() && lb[k] == b':' {
                    break;
                }
            }
            // / ^\s+[0-9a-f]{32}\s+\d+\s+(\S+) $/
            let t = line.trim_end();
            let fields: Vec<&str> = t.split_whitespace().collect();
            if fields.len() == 3
                && fields[0].len() == 32
                && fields[0]
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
                && fields[1].chars().all(|c| c.is_ascii_digit())
            {
                let file = fields[2];
                if file.contains('/') || file.contains('\0') {
                    fatal(
                        prog,
                        604,
                        &format!("File name contains invalid characters: {}", file),
                    );
                }
                if file.ends_with(".diff.gz") {
                    diffs[i] = Some(format!("{}/{}", cwd.display(), file));
                } else if is_orig_tarball(file) {
                    origs[i] = Some(file.to_string());
                }
            } else {
                warn(&format!("Unrecognised file line in .dsc:\n{}\n\n", line));
            }
        }
        let _ = env::set_current_dir(&pwd);
    }

    // versort: decreasing order by Debian version
    versions.sort_by(|a, b| deb_version_cmp(&b.0, &a.0));

    // auto_ver_sort swap
    if o.auto_ver_sort
        && guessed_version == 0
        && !versions.is_empty()
        && versions[0].1 == 1
        && versions.get(1).map(|v| v.0.as_str()) != versions.first().map(|v| v.0.as_str())
    {
        origs.swap(1, 2);
        diffs.swap(1, 2);
        dscs.swap(1, 2);
        dscformats.swap(1, 2);
    }

    let use_interdiff = have_tool("interdiff");
    let have_diffstat = have_tool("diffstat");
    let have_wdiff = have_tool("wdiff");

    let tmp = TmpFile::new(".diff");
    let filename = tmp.path.clone();
    // keep tmp alive — leak the guard, remove manually at end
    std::mem::forget(tmp);

    // interdiff path
    if origs[1].is_some()
        && origs[1] == origs[2]
        && diffs[1].is_some()
        && diffs[2].is_some()
        && o.excludes.is_empty()
        && use_interdiff
        && !o.wdiff_source_control
    {
        let tmpdir = TmpDir::new();
        let tpath = tmpdir.path.clone();
        std::mem::forget(tmpdir);
        let mut cmd = Command::new("interdiff");
        cmd.arg("-z");
        for d in &o.diff_opts {
            cmd.arg(d);
        }
        cmd.arg(diffs[1].as_ref().unwrap())
            .arg(diffs[2].as_ref().unwrap())
            .env("TMPDIR", &tpath)
            .stdout(Stdio::from(fs::File::create(&filename).unwrap()));
        let ok = cmd.status().map(|s| s.success()).unwrap_or(false);
        if ok {
            if have_diffstat && o.show_diffstat {
                let mut header = format!(
                    "diffstat for {} {}\n\n",
                    Path::new(diffs[1].as_ref().unwrap())
                        .file_name()
                        .unwrap()
                        .to_string_lossy(),
                    Path::new(diffs[2].as_ref().unwrap())
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                );
                header = header.replace(".diff.gz", "");
                print!("{}", header);
                let fst = Command::new("diffstat")
                    .arg(&filename)
                    .status()
                    .unwrap_or_else(|e| {
                        set_errno(&e);
                        spawn_die(prog, &format!("diffstat {}", filename.display()), -1);
                    });
                if !fst.success() {
                    spawn_die(
                        prog,
                        &format!("diffstat {}", filename.display()),
                        fst.code().unwrap_or(-1),
                    );
                }
                println!();
            }
            if fs::metadata(&filename)
                .map(|m| m.len() > 0)
                .unwrap_or(false)
            {
                print!("{}", fs::read_to_string(&filename).unwrap_or_default());
                *exit_status = 1;
            }
            let _ = fs::remove_file(&filename);
            let _ = fs::remove_dir_all(&tpath);
            return *exit_status;
        }
        let _ = fs::remove_dir_all(&tpath);
    }

    if !use_interdiff {
        warn("Warning: You do not seem to have interdiff (in the patchutils package)\ninstalled; this program would use it if it were available.\n");
    }

    // manual path: extract both source packages
    let td1 = TmpDir::new();
    let td2 = TmpDir::new();
    let dir1 = td1.path.clone();
    let dir2 = td2.path.clone();
    std::mem::forget(td1);
    std::mem::forget(td2);

    let mut sdir = [String::new(), String::new(), String::new()];
    for i in 1..=2usize {
        let diri = if i == 1 { &dir1 } else { &dir2 };
        let mut opts: Vec<String> = vec!["-x".to_string()];
        let fmt = dscformats[i].clone().unwrap_or_default();
        if fmt == "3.0 (quilt)" && !o.apply_patches {
            opts.push("--skip-patches".to_string());
        }
        let dsc_path = dscs[i].clone().unwrap();
        let mut cmd = Command::new("dpkg-source");
        for op in &opts {
            cmd.arg(op);
        }
        cmd.arg(&dsc_path)
            .current_dir(diri)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        let ok = cmd.status().map(|s| s.success()).unwrap_or(false);
        if !ok {
            // copy the OTHER side's orig tarball, this side's diff and dsc
            let other = if i == 1 { 2 } else { 1 };
            let other_dir = Path::new(dscs[other].as_ref().unwrap())
                .parent()
                .unwrap()
                .to_path_buf();
            if let Some(orig) = &origs[i] {
                let src = other_dir.join(orig);
                let dst = diri.join(orig);
                if let Err(e) = fs::copy(&src, &dst) {
                    set_errno(&e);
                    fatal(
                        prog,
                        730,
                        &format!(
                            "copy {} {}: {}",
                            src.display(),
                            diri.display(),
                            errno_str(&e)
                        ),
                    );
                }
            }
            if let Some(df) = &diffs[i] {
                let src = Path::new(df);
                let dst = diri.join(src.file_name().unwrap());
                if let Err(e) = fs::copy(src, &dst) {
                    set_errno(&e);
                    fatal(
                        prog,
                        733,
                        &format!("copy {} {}: {}", df, diri.display(), errno_str(&e)),
                    );
                }
            }
            let src = Path::new(&dsc_path);
            let dst = diri.join(src.file_name().unwrap());
            if let Err(e) = fs::copy(src, &dst) {
                set_errno(&e);
                fatal(
                    prog,
                    734,
                    &format!("copy {} {}: {}", dsc_path, diri.display(), errno_str(&e)),
                );
            }
            let dscx = Path::new(&dsc_path)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_string();
            let mut cmd2 = Command::new("dpkg-source");
            for op in &opts {
                cmd2.arg(op);
            }
            cmd2.arg(&dscx)
                .current_dir(diri)
                .stdout(Stdio::null())
                .stderr(Stdio::inherit());
            // spawn without nocheck and without eval: nonzero dies like
            // Dpkg::IPC — "debdiff: error: ... subprocess returned exit status N"
            let mut desc = String::from("dpkg-source");
            for op in &opts {
                desc.push(' ');
                desc.push_str(op);
            }
            desc.push(' ');
            desc.push_str(&dscx);
            let st = cmd2.status().unwrap_or_else(|e| {
                set_errno(&e);
                spawn_die(prog, &desc, -1);
            });
            if !st.success() {
                spawn_die(prog, &desc, st.code().unwrap_or(-1));
            }
        }
        // first subdirectory of diri
        if let Ok(rd) = fs::read_dir(diri) {
            for e in rd.flatten() {
                let name = e.file_name();
                let ns = name.to_string_lossy();
                if ns == "." || ns == ".." {
                    continue;
                }
                if e.path().is_dir() {
                    sdir[i] = ns.to_string();
                    break;
                }
            }
        }
        // unpack top-level tarballs
        if o.unpack_tarballs && !sdir[i].is_empty() {
            let sdir_path = diri.join(&sdir[i]);
            let mut tarballs = 1;
            if let Ok(rd) = fs::read_dir(&sdir_path) {
                for e in rd.flatten() {
                    let fname = e.file_name().to_string_lossy().to_string();
                    // s/\.tar\.$compression_re$//
                    if let Some(base) = strip_tar_ext(&fname) {
                        let comp = compression_flag(&fname);
                        let tarballs_n = tarballs;
                        tarballs += 1;
                        let unpacked = format!("=unpacked-tar{}=", tarballs_n);
                        let mut cmd = Command::new("tar");
                        cmd.arg(format!("--{}", comp))
                            .arg("-xf")
                            .arg(&fname)
                            .current_dir(&sdir_path)
                            .stdout(Stdio::null())
                            .stderr(Stdio::null());
                        let _ = cmd.status();
                        let extracted = sdir_path.join(&base);
                        if extracted.is_dir() {
                            let _ = fs::rename(&extracted, sdir_path.join(&unpacked));
                        }
                    }
                }
            }
        }
        if fmt == "3.0 (quilt)" && o.apply_patches {
            let target = diri.join(&sdir[i]).join(".pc");
            let st = Command::new("rm")
                .arg("-fr")
                .arg(&target)
                .status()
                .unwrap_or_else(|e| {
                    set_errno(&e);
                    spawn_die(prog, &format!("rm -fr {}", target.display()), -1);
                });
            if !st.success() {
                spawn_die(
                    prog,
                    &format!("rm -fr {}", target.display()),
                    st.code().unwrap_or(-1),
                );
            }
        }
    }

    // diff -Nru
    let mut cmd = Command::new("diff");
    cmd.arg("-Nru");
    for d in &o.diff_opts {
        cmd.arg(d);
    }
    for e in &o.excludes {
        cmd.arg("--exclude").arg(e);
    }
    cmd.arg(format!("{}/{}", dir1.display(), sdir[1]))
        .arg(format!("{}/{}", dir2.display(), sdir[2]))
        .stdout(fs::File::create(&filename).unwrap())
        .stderr(Stdio::null());
    let _ = cmd.status(); // nocheck

    if have_diffstat && o.show_diffstat {
        println!("diffstat for {} {}\n", sdir[1], sdir[2]);
        let fst = Command::new("diffstat")
            .arg(&filename)
            .status()
            .unwrap_or_else(|e| {
                set_errno(&e);
                spawn_die(prog, &format!("diffstat {}", filename.display()), -1);
            });
        if !fst.success() {
            spawn_die(
                prog,
                &format!("diffstat {}", filename.display()),
                fst.code().unwrap_or(-1),
            );
        }
        println!();
    }

    // wdiff source control
    if have_wdiff && o.wdiff_source_control {
        let w1 = TmpDir::new();
        let w2 = TmpDir::new();
        let wdir1 = w1.path.clone();
        let wdir2 = w2.path.clone();
        std::mem::forget(w1);
        std::mem::forget(w2);
        let cf_list: Vec<String> = if o.controlfiles == "ALL" {
            vec!["control".to_string()]
        } else {
            o.controlfiles.split(',').map(|s| s.to_string()).collect()
        };
        #[allow(clippy::needless_range_loop)]
        for i in 1..=2usize {
            let (diri, wdiri, sdiri) = if i == 1 {
                (&dir1, &wdir1, &sdir[1])
            } else {
                (&dir2, &wdir2, &sdir[2])
            };
            for cf in &cf_list {
                let src = diri.join(sdiri).join("debian").join(cf);
                let _ = fs::copy(&src, wdiri.join(cf));
            }
        }
        let cf_for_wdiff = if o.controlfiles == "ALL" {
            "control"
        } else {
            o.controlfiles.as_str()
        };
        *exit_status = wdiff_control_files(
            &wdir1,
            &wdir2,
            DUMMYNAME,
            cf_for_wdiff,
            *exit_status,
            &o.wdiff_opt,
            o.quiet,
        );
        println!();
        let _ = fs::remove_dir_all(&wdir1);
        let _ = fs::remove_dir_all(&wdir2);
    }

    if !filename.exists() {
        fatal(
            prog,
            844,
            &format!("Creation of diff file {} failed!", filename.display()),
        );
    } else if fs::metadata(&filename)
        .map(|m| m.len() > 0)
        .unwrap_or(false)
    {
        let content = fs::read_to_string(&filename).unwrap_or_else(|e| {
            fatal_errno(
                prog,
                847,
                &format!("Opening diff file {} failed!", filename.display()),
                &e,
            )
        });
        let dir1s = dir1.display().to_string();
        let dir2s = dir2.display().to_string();
        for line in content.lines() {
            let mut l = line.to_string();
            if let Some(r) = l.strip_prefix(&format!("--- {}/", dir1s)) {
                l = format!("--- {}", r);
            }
            if let Some(r) = l.strip_prefix(&format!("+++ {}/", dir2s)) {
                l = format!("+++ {}", r);
            }
            // s/^(diff .*) $dir1\/\Q$sdir1\E/$1 $sdir1/
            for (d, s, idx) in [(&dir1s, &sdir[1], 1), (&dir2s, &sdir[2], 2)] {
                let pat = d.to_string();
                let _ = idx;
                if l.starts_with("diff ") {
                    let needle = format!("{}/{}", pat, s);
                    if l.contains(&needle) {
                        l = l.replacen(&needle, s, 1);
                    }
                }
            }
            println!("{}", l);
        }
        *exit_status = 1;
    }
    let _ = fs::remove_file(&filename);
    let _ = fs::remove_dir_all(&dir1);
    let _ = fs::remove_dir_all(&dir2);
    *exit_status
}

fn is_orig_tarball(f: &str) -> bool {
    // /((?:\.orig)?\.tar\.(lzma|bz2|gz|xz)|\.git)$/
    if f.ends_with(".git") {
        return true;
    }
    for ext in [".tar.lzma", ".tar.bz2", ".tar.gz", ".tar.xz"] {
        if let Some(base) = f.strip_suffix(ext) {
            if base.ends_with(".orig") || !base.contains('.') || true {
                // (?:\.orig)? optional — any *.tar.EXT matches
                return true;
            }
        }
    }
    false
}

fn strip_tar_ext(f: &str) -> Option<String> {
    for ext in [".tar.lzma", ".tar.bz2", ".tar.gz", ".tar.xz"] {
        if let Some(base) = f.strip_suffix(ext) {
            return Some(base.to_string());
        }
    }
    None
}

fn compression_flag(f: &str) -> &'static str {
    // compression_guess_from_filename → tar --flag
    if f.ends_with(".tar.gz") {
        "gzip"
    } else if f.ends_with(".tar.bz2") {
        "bzip2"
    } else if f.ends_with(".tar.xz") {
        "xz"
    } else if f.ends_with(".tar.lzma") {
        "lzma"
    } else {
        "gzip"
    }
}
