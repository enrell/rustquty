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
        concat!(
            "[scan]\n",
            "include = [\"src/**\", \"reports/**\", \"override/**\"]\n",
            "exclude = [\"**/generated_*.rs\"]\n",
            "[output]\ndir = \"reports\"\n"
        ),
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

fn setup_diagnostics_fixture(root: &Path) {
    write(
        root,
        "rustquty.toml",
        concat!(
            "[output]\nmax-diagnostics = 2\n",
            "[gate.defaults]\nmax-lines-per-file = 1\nmax-line-length = 12\n"
        ),
    );
    let source = format!(
        "pub fn fixture() {{\n{}}}\n{}",
        "let _ = [1, 2, 3, 4, 5];\n".repeat(12),
        "// a line that exceeds the configured limit\n".repeat(230)
    );
    for path in ["src/z.rs", "src/a.rs", "src/m.rs"] {
        write(root, path, &source);
    }
}

#[test]
fn human_limits_preserve_complete_metrics_and_gate_exit_codes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup_diagnostics_fixture(root);

    let collect = run(root, &["--json", "--max-diagnostics", "1", "collect"]);
    assert_code(&collect, 0);
    let metrics: Value = serde_json::from_slice(&collect.stdout).unwrap();
    let loc = &metrics["collectors"]["loc"];
    let long_lines = loc["longLines"].as_u64().unwrap();
    assert!(long_lines > 200);
    assert_eq!(
        loc["longLineDetails"].as_array().unwrap().len() as u64,
        long_lines
    );
    assert_eq!(loc["longLineDetailsOmitted"], 0);
    assert_eq!(
        metrics["collectors"]["size"]["violations"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    assert_code(&run(root, &["init-baseline"]), 0);
    let baseline_path = root.join("quality/baseline.json");
    let baseline = fs::read(&baseline_path).unwrap();
    assert_code(&run(root, &["init-baseline"]), 2);

    let limited = run(root, &["qa", "--verbose"]);
    assert_code(&limited, 1);
    assert_eq!(fs::read(&baseline_path).unwrap(), baseline);
    let human = String::from_utf8(limited.stdout).unwrap();
    assert!(human.contains("Size violations: 3"));
    assert!(human.contains("Displayed: 2, omitted: 1"));
    assert!(human.contains(&format!("Displayed: 2, omitted: {}", long_lines - 2)));
    assert!(human.contains("Duplicate block occurrences: 3"));
    assert!(human.contains("Full metrics report:"));
    let sorted = PathBuf::from("src").join("a.rs");
    assert!(human.contains(&format!("{}:1 size:max-lines-per-file", sorted.display())));

    let override_limit = run(root, &["qa", "--verbose", "--max-diagnostics", "1"]);
    assert_code(&override_limit, 1);
    let overridden = String::from_utf8(override_limit.stdout).unwrap();
    assert!(overridden.contains("Displayed: 1, omitted: 2"));
    assert!(overridden.contains(&format!("Displayed: 1, omitted: {}", long_lines - 1)));
    let repeated = run(root, &["qa", "--verbose", "--max-diagnostics", "1"]);
    assert_eq!(String::from_utf8(repeated.stdout).unwrap(), overridden);

    let unlimited = run(root, &["gate", "--verbose", "--max-diagnostics", "0"]);
    assert_code(&unlimited, 1);
    assert!(
        String::from_utf8_lossy(&unlimited.stdout)
            .contains(&format!("Displayed: {long_lines}, omitted: 0"))
    );

    let json = run(
        root,
        &["qa", "--json", "--verbose", "--max-diagnostics", "1"],
    );
    assert_code(&json, 1);
    let report: Value = serde_json::from_slice(&json.stdout).unwrap();
    let on_disk: Value =
        serde_json::from_slice(&fs::read(root.join("quality/qualityReport.json")).unwrap())
            .unwrap();
    assert_eq!(report, on_disk);
    let summary: Value =
        serde_json::from_slice(&fs::read(root.join("quality/metricsSummary.json")).unwrap())
            .unwrap();
    assert_eq!(summary["collectors"], metrics["collectors"]);
}

#[test]
fn init_profile_collectors_and_section_gates_from_toml_take_effect() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "src/lib.rs",
        "pub fn a() {\n    let x = 1;\n    let _ = x;\n}\n",
    );

    // `rustquty init` must actually write a valid baseline.json
    let init = run(root, &["init"]);
    assert_code(&init, 0);
    let baseline_path = root.join("quality/baseline.json");
    assert!(baseline_path.is_file());
    let baseline: Value =
        serde_json::from_str(&fs::read_to_string(&baseline_path).unwrap()).unwrap();
    assert_eq!(baseline["schemaVersion"], "1");

    // `[profile].default = "fast"` is honored when `--profile` is omitted
    write(root, "rustquty.toml", "[profile]\ndefault = \"fast\"\n");
    let fast_collect = run(root, &["--json", "collect"]);
    assert_code(&fast_collect, 0);
    let fast_metrics: Value = serde_json::from_slice(&fast_collect.stdout).unwrap();
    assert_eq!(fast_metrics["collectors"]["loc"]["status"], "skipped");

    // `[collectors]` disables collectors and `[gate.size]` fails the gate without `[gate.defaults]`
    write(
        root,
        "rustquty.toml",
        "[collectors]\nduplicates = false\n[gate.size]\nmax-lines-per-file = 2\n",
    );
    let collect = run(root, &["--json", "collect"]);
    assert_code(&collect, 0);
    let metrics: Value = serde_json::from_slice(&collect.stdout).unwrap();
    assert_eq!(metrics["collectors"]["duplicates"]["status"], "skipped");
    assert_eq!(metrics["collectors"]["size"]["status"], "fail");

    let gate = run(root, &["--json", "gate"]);
    assert_code(&gate, 1);
    let report: Value = serde_json::from_slice(&gate.stdout).unwrap();
    assert!(
        report["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["collector"] == "size")
    );
}
