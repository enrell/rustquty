use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rustquty"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

fn assert_code(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

fn write(root: &Path, path: &str, content: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn workflow_path(root: &Path) -> std::path::PathBuf {
    root.join(".github").join("workflows").join("rustquty.yml")
}

#[test]
fn ci_creates_workflow_with_default_profile() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let output = run(root, &["ci"]);
    assert_code(&output, 0);

    let path = workflow_path(root);
    assert!(path.is_file());
    let content = fs::read_to_string(&path).unwrap();
    assert!(content.contains("name: rustquty"));
    assert!(content.contains("pull_request:"));
    assert!(content.contains("branches: [main]"));
    assert!(content.contains("rustquty --profile full --verbose qa"));
    assert!(content.contains("cargo-llvm-cov"));
    assert!(!content.contains("cargo-mutants"));

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("branch protection"));
}

#[test]
fn ci_refuses_overwrite_unless_forced() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    assert_code(&run(root, &["ci"]), 0);
    let original = fs::read_to_string(workflow_path(root)).unwrap();

    let second = run(root, &["ci"]);
    assert_code(&second, 2);
    assert!(String::from_utf8_lossy(&second.stderr).contains("--force"));
    assert_eq!(fs::read_to_string(workflow_path(root)).unwrap(), original);

    let forced = run(root, &["--profile", "fast", "ci", "--force"]);
    assert_code(&forced, 0);
    let rewritten = fs::read_to_string(workflow_path(root)).unwrap();
    assert!(rewritten.contains("rustquty --profile fast --verbose qa"));
    assert!(!rewritten.contains("cargo-llvm-cov"));
}

#[test]
fn ci_respects_project_dir_and_deep_profile() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(&root.join("workspace"), "src/main.rs", "fn main() {}\n");

    let output = run(
        root,
        &["--project-dir", "workspace", "--profile", "deep", "ci"],
    );
    assert_code(&output, 0);

    let path = workflow_path(&root.join("workspace"));
    assert!(path.is_file());
    assert!(!workflow_path(root).exists());
    let content = fs::read_to_string(path).unwrap();
    assert!(content.contains("cargo-mutants"));
    assert!(content.contains("rustquty --profile deep --verbose qa"));
}

#[test]
fn ci_honors_configured_default_profile() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "rustquty.toml", "[profile]\ndefault = \"fast\"\n");

    assert_code(&run(root, &["ci"]), 0);
    let content = fs::read_to_string(workflow_path(root)).unwrap();
    assert!(content.contains("rustquty --profile fast --verbose qa"));
    assert!(!content.contains("install-action"));
}

#[test]
fn ci_uses_configured_output_dir_in_workflow() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "rustquty.toml",
        "[output]\ndir = \"reports/metrics\"\n",
    );

    assert_code(&run(root, &["ci"]), 0);
    let content = fs::read_to_string(workflow_path(root)).unwrap();
    assert!(content.contains("if [ ! -f reports/metrics/baseline.json ]"));
    assert!(content.contains("path: reports/metrics/"));
    assert!(!content.contains("path: quality/"));
}
