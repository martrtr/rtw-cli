//! Black-box interoperability tests for the RTW packer.
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use rintawa_artifacts::{RtwArchive, RtwLimits};

fn build(dir: &Path, out: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rtw"))
        .arg("build")
        .arg(dir)
        .arg("--out")
        .arg(out)
        .output()
        .unwrap()
}

fn fixture(content: &str) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("source");
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("rtw.toml"),
        format!("format = 1\ncontent = {content:?}\nentry = 'descriptor.toml'\n"),
    )
    .unwrap();
    fs::write(dir.join("descriptor.toml"), "name = 'example'").unwrap();
    root
}

#[test]
fn arbitrary_types_are_reproducible_and_inert() {
    let root = fixture("example.artwork@3");
    let source = root.path().join("source");
    let one = root.path().join("one.rtw");
    let two = root.path().join("two.rtw");
    fs::write(source.join("build.sh"), "exit 1").unwrap();
    for output in [&one, &two] {
        let result = build(&source, output);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let archive = RtwArchive::open(&one, RtwLimits::default()).unwrap();
    assert_eq!(archive.manifest().content.to_string(), "example.artwork@3");
    fs::write(source.join("descriptor.toml"), "different").unwrap();
    assert!(!build(&source, &one).status.success());
    assert!(!build(&source, &source.join("cycle.rtw")).status.success());
    assert_eq!(fs::read(one).unwrap(), fs::read(two).unwrap());
}

#[test]
fn an_invalid_extension_never_reaches_its_destination() {
    let root = fixture("rintawa.extension@1");
    let source = root.path().join("source");
    let output = root.path().join("demo.rtw");
    fs::write(
        source.join("descriptor.toml"),
        r#"
id="example.preview"
name="Test"
version="1.0.0"
sdk="^0.0"
[[components]]
id="ui"
kind="ui"
target="rintawa.runtime.web-bundle@2"
entry="missing.toml"
"#,
    )
    .unwrap();
    let result = build(&source, &output);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("missing.toml"));
    assert!(!output.exists());

    fs::write(source.join("missing.toml"), "ui").unwrap();
    fs::write(source.join("contracts.json"), r#"{"requires":["bad"]}"#).unwrap();
    assert!(!build(&source, &output).status.success());
    assert!(!output.exists());
    fs::write(source.join("contracts.json"), r#"{"requires":["actor@2"]}"#).unwrap();
    assert!(build(&source, &output).status.success());
}

#[cfg(unix)]
#[test]
fn refuses_symlinks() {
    let root = fixture("example.artwork@3");
    let source = root.path().join("source");
    let output = root.path().join("demo.rtw");
    std::os::unix::fs::symlink(source.join("descriptor.toml"), source.join("alias")).unwrap();
    assert!(!build(&source, &output).status.success());
    assert!(!output.exists());
}
