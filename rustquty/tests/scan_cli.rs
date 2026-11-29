use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const DISABLE_EXTERNAL: &str = "fmt,clippy,tests,coverage,deny,audit,hack,mutants";

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rustquty"))
        .current_dir(root)
        .args(["--disable-collector", DISABLE_EXTERNAL])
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

#[test]
fn list_files_resolves_config_and_output_override_without_writing_reports() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = root.join("workspace");
    write(
        &project,
        "rustquty.toml",
        "[scan]\ninclude = [\"src/**\", \"reports/**\", \"override/**\"]\nexclude = [\"**/generated_*.rs\"]\n[output]\ndir = \"reports\"\n",
    );
    for file in [
        "src/z.rs",
        "src/a.rs",
        "src/generated_1.rs",
        "reports/cached.rs",
        "override/cache.rs",
        "other.rs",
    ] {
        write(&project, file, "fn fixture() {}\n");
    }
    write(&project, "reports/baseline.json", "existing baseline");

    let configured = run(
        root,
        &["--project-dir", "workspace", "--list-files", "--json"],
    );
    assert_code(&configured, 0);
    let paths: Vec<PathBuf> = serde_json::from_slice(&configured.stdout).unwrap();
    assert_eq!(
        paths,
        ["override/cache.rs", "src/a.rs", "src/z.rs"].map(PathBuf::from)
    );

    let overridden = run(
        root,
        &[
            "--project-dir",
            "workspace",
            "--output-dir",
            "workspace/override",
            "--list-files",
        ],
    );
    assert_code(&overridden, 0);
    let text = String::from_utf8(overridden.stdout).unwrap();
    let report = PathBuf::from("reports").join("cached.rs");
    assert!(text.starts_with(&format!("{}\n", report.display())));
    assert!(text.ends_with("Discovered Rust source files: 3\n"));
    assert!(!project.join("quality").exists());
    assert!(!project.join("reports/metricsSummary.json").exists());
    assert!(!project.join("override/metricsSummary.json").exists());
    assert_eq!(
        fs::read_to_string(project.join("reports/baseline.json")).unwrap(),
        "existing baseline"
    );
}

#[test]
fn empty_scope_and_invalid_config_have_explicit_exit_codes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "src/main.rs", "fn main() {}\n");
    write(
        root,
        "rustquty.toml",
        "[scan]\ninclude = [\"missing/**\"]\n",
    );
    let list = run(root, &["--list-files", "--json"]);
    assert_code(&list, 0);
    assert_eq!(
        serde_json::from_slice::<Value>(&list.stdout).unwrap(),
        serde_json::json!([])
    );

    let qa = run(root, &["qa"]);
    assert_code(&qa, 2);
    assert!(String::from_utf8_lossy(&qa.stderr).contains("no Rust source files discovered"));
    assert!(!root.join("quality").exists());

    let fast = run(root, &["--profile", "fast", "collect"]);
    assert_code(&fast, 0);
    assert!(root.join("quality/metricsSummary.json").is_file());

    let metrics_path = root.join("quality/metricsSummary.json");
    let existing_metrics = fs::read(&metrics_path).unwrap();
    write(root, "rustquty.toml", "[scan]\ninclude = []\n");
    fs::write(root.join("src/unreadable.rs"), [0xff]).unwrap();
    let invalid_source = run(root, &["qa"]);
    assert_code(&invalid_source, 2);
    assert!(String::from_utf8_lossy(&invalid_source.stderr).contains("unreadable.rs"));
    assert_eq!(fs::read(metrics_path).unwrap(), existing_metrics);

    write(root, "rustquty.toml", "[scan]\nexclude = [\"[invalid\"]\n");
    let invalid = run(root, &["--list-files"]);
    assert_code(&invalid, 2);
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid scan.exclude glob"));

    let missing = run(root, &["--project-dir", "missing", "--list-files"]);
    assert_code(&missing, 2);
    assert!(String::from_utf8_lossy(&missing.stderr).contains("cannot resolve project directory"));
}
