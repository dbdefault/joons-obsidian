//! The programs command must never execute an installed helper or reveal its location.
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

const BIN: &str = env!("CARGO_BIN_EXE_joons-obsidian");

fn report(bin: &Path, dir: &Path) -> Value {
    let out = Command::new(bin)
        .arg("programs")
        .env("PATH", dir)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["lookup_only"], true);
    assert_eq!(value["platform"], std::env::consts::OS);
    assert!(!value.to_string().contains("private-locator"));
    value["tools"].clone()
}

fn fixture(dir: &Path, name: &str) {
    let path = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    fs::write(&path, "#!/bin/sh\necho called >unexpected\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

#[test]
fn installed_programs_are_reported_without_running_them() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-locator with spaces");
    fs::create_dir(&dir).unwrap();
    fixture(&dir, "rg");

    let tools = report(Path::new(BIN), &dir);
    assert_eq!(tools["notes.search_rg"]["candidates"], json!(["rg"]));
    assert_eq!(tools["notes.search_rg"]["status"], "found");
    assert_eq!(tools["notes.search_rg"]["selected"], "rg");
    for key in ["notes.list", "notes.links", "wiki.sources"] {
        assert_eq!(tools[key], tools["notes.search_rg"]);
    }
    assert_eq!(
        tools["notes.search_omnisearch"]["candidates"],
        json!(["curl"])
    );
    assert_eq!(tools["notes.search_rest"]["candidates"], json!(["curl"]));
    assert!(tools.get("notes.read").is_none());
    assert!(!dir.join("unexpected").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn missing_and_non_executable_are_distinct() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let bin = Path::new(BIN);
    let missing = report(bin, dir);
    let name = "notes.search_rg";
    assert_eq!(missing[name]["status"], "missing");
    assert_eq!(missing[name]["reason_code"], "EXECUTABLE_NOT_FOUND");
    let out = Command::new(bin)
        .env("PATH", dir)
        .arg("list")
        .arg(dir)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not installed or not on PATH"));
    fs::write(dir.join("rg"), b"not executable").unwrap();
    assert_eq!(report(bin, dir)[name]["status"], "unusable");
    fs::remove_file(dir.join("rg")).unwrap();
    fs::create_dir(dir.join("rg")).unwrap();
    assert_eq!(report(bin, dir)[name]["status"], "unusable");
}
