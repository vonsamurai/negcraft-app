//! NegCraft fork (NC48, engine D87): the product stays pure Rust. tract-linalg (under the engine's
//! ONNX models) compiles C SVE kernels on Linux aarch64 when taken from crates.io; the engine
//! vendors a copy without them, and a `[patch]` only applies at the workspace root, so the fork
//! carries the same entry. This fails when tract-linalg resolves from a registry again, when the
//! patch no longer points at the engine's vendored copy, or when that copy holds C.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn files(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 32 {
        return;
    }
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, out, depth + 1);
        } else {
            out.push(p);
        }
    }
}

/// The `[patch.crates-io]` path of tract-linalg in the fork's root manifest.
fn patched_path() -> PathBuf {
    let manifest = std::fs::read_to_string(root().join("Cargo.toml")).unwrap();
    let section = manifest.split("[patch.crates-io]").nth(1).expect("a [patch.crates-io] section in the root Cargo.toml");
    let line = section.lines().find(|l| l.trim_start().starts_with("tract-linalg")).expect("tract-linalg in [patch.crates-io]");
    let path = line.split("path = \"").nth(1).and_then(|r| r.split('"').next()).expect("a path for tract-linalg");
    root().join(path)
}

#[test]
fn tract_linalg_is_the_engines_vendored_copy() {
    let lock = std::fs::read_to_string(root().join("Cargo.lock")).unwrap();
    let entries: Vec<&str> = lock.split("[[package]]").filter(|p| p.contains("name = \"tract-linalg\"")).collect();
    assert_eq!(entries.len(), 1, "one tract-linalg in Cargo.lock: {entries:?}");
    assert!(
        !entries[0].contains("source =") && !entries[0].contains("checksum ="),
        "tract-linalg comes from a registry, not the vendored copy: {}",
        entries[0]
    );
    let vendored = patched_path().canonicalize().expect("the patched tract-linalg folder exists");
    assert!(vendored.ends_with("negcraft/vendor/tract-linalg"), "the patch points at the engine's vendor folder: {}", vendored.display());
}

#[test]
fn the_vendored_tract_linalg_holds_no_c() {
    let v = patched_path();
    let mut all = vec![];
    files(&v, &mut all, 0);
    assert!(all.len() > 100, "vendored copy missing: {}", v.display());
    let c: Vec<_> =
        all.iter().filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e, "c" | "cc" | "cpp" | "cxx" | "m" | "mm"))).collect();
    assert!(c.is_empty(), "C sources in the vendored tract-linalg: {c:?}");
    let b = std::fs::read_to_string(v.join("build.rs")).unwrap();
    for cfg in ["rustc-cfg=tract_sve", "arm_sve.h"] {
        assert!(!b.contains(cfg), "the vendored build.rs builds the SVE kernels again ({cfg})");
    }
}
