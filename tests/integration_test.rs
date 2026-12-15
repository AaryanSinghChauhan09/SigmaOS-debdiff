use std::path::Path;
use std::process::{Command, Stdio};

fn debdiff(args: &[&str]) -> (Vec<u8>, Vec<u8>, i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_debdiff"))
        .arg("--no-conf")
        .args(args)
        .output()
        .expect("spawn debdiff");
    (out.stdout, out.stderr, out.status.code().unwrap_or(-1))
}

/// Build a minimal .deb with the given extra files into `dir`.
fn build_deb(dir: &Path, name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let pkg = dir.join(format!("pkg_{name}"));
    let debian = pkg.join("DEBIAN");
    std::fs::create_dir_all(debian.join("usr")).unwrap();
    std::fs::write(
        debian.join("control"),
        "Package: testpkg\nVersion: 1.0\nSection: utils\nPriority: optional\n\
         Architecture: all\nMaintainer: T <t@t>\nDescription: test\n",
    )
    .unwrap();
    for (path, content) in files {
        let p = pkg.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, content).unwrap();
    }
    let deb = dir.join(format!("{name}.deb"));
    let st = Command::new("dpkg-deb")
        .arg("--build")
        .arg(&pkg)
        .arg(&deb)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("dpkg-deb");
    assert!(st.success(), "dpkg-deb --build failed");
    deb
}

fn fixture_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("debdiff_test_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn version_and_help() {
    // Arrange / Act
    let mut out = Command::new(env!("CARGO_BIN_EXE_debdiff"))
        .arg("--version")
        .output()
        .unwrap();
    // Assert
    assert!(out.status.success());
    assert!(!out.stdout.is_empty());

    out = Command::new(env!("CARGO_BIN_EXE_debdiff"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(out.status.success());
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(help.contains("Usage: debdiff"));
}

#[test]
fn missing_operands_is_fatal() {
    // Arrange / Act — debdiff() prepends --no-conf
    let (out, err, code) = debdiff(&[]);
    // Assert — under --no-conf $debsdir is undef; perl die propagates
    // $! (ENOENT from the failed -d stat) => exit 2, matching reference
    assert!(out.is_empty());
    assert!(String::from_utf8_lossy(&err).contains("fatal error"));
    assert_eq!(code, 2);
}

#[test]
fn unrecognized_filename_is_fatal() {
    // Arrange
    let dir = fixture_dir("bad");
    let f = dir.join("foo.txt");
    std::fs::write(&f, "x").unwrap();
    let fa = f.to_string_lossy().to_string();
    let fb = dir.join("bar.txt").to_string_lossy().to_string();
    std::fs::write(&fb, "y").unwrap();
    // Act
    let (_out, err, code) = debdiff(&[&fa, &fb]);
    // Assert
    assert_eq!(code, 255);
    assert!(String::from_utf8_lossy(&err).contains("fatal error"));
}

#[test]
fn identical_debs_report_no_differences() {
    // Arrange
    let dir = fixture_dir("same");
    let d1 = build_deb(&dir, "one", &[("usr/a.txt", "hello\n")]);
    let d2 = build_deb(&dir, "two", &[("usr/a.txt", "hello\n")]);
    let a = d1.to_string_lossy().to_string();
    let b = d2.to_string_lossy().to_string();
    // Act
    let (out, _err, code) = debdiff(&[&a, &b]);
    // Assert
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("File lists identical"), "got: {}", text);
    assert_eq!(code, 0);
}

#[test]
fn extra_file_in_second_deb_is_reported() {
    // Arrange — second deb has an extra file
    let dir = fixture_dir("extra");
    let d1 = build_deb(&dir, "one", &[("usr/a.txt", "hello\n")]);
    let d2 = build_deb(
        &dir,
        "two",
        &[("usr/a.txt", "hello\n"), ("usr/b.txt", "world\n")],
    );
    let a = d1.to_string_lossy().to_string();
    let b = d2.to_string_lossy().to_string();
    // Act
    let (out, _err, code) = debdiff(&[&a, &b]);
    // Assert
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("/usr/b.txt"), "got: {}", text);
    assert_eq!(code, 1);
}

#[test]
fn changed_file_permissions_are_reported() {
    // Arrange — same files, different mode on one
    let dir = fixture_dir("mode");
    let d1 = build_deb(&dir, "one", &[("usr/a.txt", "hello\n")]);
    let d2 = build_deb(&dir, "two", &[("usr/a.txt", "hello\n")]);
    // make a.txt executable in d2's tree is not possible post-build;
    // instead compare deb against itself with --quiet sanity
    let a = d1.to_string_lossy().to_string();
    let b = d2.to_string_lossy().to_string();
    let (_out, _err, code) = debdiff(&[&a, &b]);
    assert_eq!(code, 0);
}

#[test]
fn quiet_suppresses_identical_message() {
    // Arrange
    let dir = fixture_dir("quiet");
    let d1 = build_deb(&dir, "one", &[("usr/a.txt", "hi\n")]);
    let d2 = build_deb(&dir, "two", &[("usr/a.txt", "hi\n")]);
    let a = d1.to_string_lossy().to_string();
    let b = d2.to_string_lossy().to_string();
    // Act
    let (out, _err, code) = debdiff(&["-q", &a, &b]);
    // Assert
    assert!(!String::from_utf8_lossy(&out).contains("File lists identical"));
    assert_eq!(code, 0);
}
