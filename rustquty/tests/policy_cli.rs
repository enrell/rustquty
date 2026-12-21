mod common;

use common::{assert_code, write};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Output;

const DISABLE_EXTERNAL: &str = "fmt,clippy,tests,coverage,deny,audit,hack,mutants";

fn run(root: &Path, args: &[&str]) -> Output {
    common::command(root)
        .args(["--disable-collector", DISABLE_EXTERNAL])
        .args(args)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn report(root: &Path) -> Value {
    serde_json::from_slice(&fs::read(root.join("quality/qualityReport.json")).unwrap()).unwrap()
}

fn failed_collectors(report: &Value) -> Vec<&str> {
    report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|violation| violation["collector"].as_str().unwrap())
        .collect()
}

const HEXAGONAL: &str = r#"
[architecture]
forbidden-imports = ["std::process"]

[[architecture.layers]]
name = "domain"
paths = ["src/domain/**"]
may-use = []
allowed-crates = ["serde"]

[[architecture.layers]]
name = "application"
paths = ["src/application/**"]
may-use = ["domain"]

[[architecture.layers]]
name = "adapters"
paths = ["src/adapters/**"]
may-use = ["domain", "application"]

[deps]
allowed = ["serde", "sqlx"]
deny-unused = true
"#;

const SHOP_MANIFEST: &str =
    "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n";

fn hexagonal_project(root: &Path) {
    write(root, "rustquty.toml", HEXAGONAL);
    write(
        root,
        "Cargo.toml",
        &format!("{SHOP_MANIFEST}serde = \"1\"\nsqlx = \"0.8\"\n"),
    );
    write(
        root,
        "src/lib.rs",
        "pub mod adapters;\npub mod application;\npub mod domain;\n",
    );
    write(
        root,
        "src/domain/mod.rs",
        "use serde::Serialize;\n\n#[derive(Serialize)]\npub struct Order {\n    pub id: u64,\n}\n",
    );
    write(
        root,
        "src/application/mod.rs",
        "use crate::domain::Order;\n\npub fn place(id: u64) -> Order {\n    Order { id }\n}\n",
    );
    write(
        root,
        "src/adapters/mod.rs",
        concat!(
            "use crate::application::place;\n\n",
            "pub fn handle(pool: &sqlx::PgPool, id: u64) -> u64 {\n",
            "    let _ = pool;\n    place(id).id\n}\n",
        ),
    );
}

#[test]
fn architecture_and_dependency_rules_gate_a_hexagonal_project() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    hexagonal_project(root);

    let clean = run(root, &["--verbose", "qa"]);
    assert_code(&clean, 0);
    let human = stdout(&clean);
    assert!(human.contains("Layer dependencies: 2"));
    assert!(human.contains("  adapters -> application (1 references, allowed)"));
    assert!(human.contains("  domain -> serde (1 references, allowed)"));
    assert!(!human.contains("Architecture violations"));

    // The domain reaches into an adapter, pulls a crate it may not use, and the manifest gains
    // one dependency nobody approved and nobody uses.
    write(
        root,
        "src/domain/mod.rs",
        concat!(
            "use crate::adapters::handle;\n",
            "use serde::Serialize;\n\n",
            "#[derive(Serialize)]\npub struct Order {\n    pub id: u64,\n}\n\n",
            "pub fn load(pool: &sqlx::PgPool) -> u64 {\n",
            "    let _ = std::process::id();\n",
            "    handle(pool, 1)\n}\n",
        ),
    );
    write(
        root,
        "Cargo.toml",
        &format!("{SHOP_MANIFEST}serde = \"1\"\nsqlx = \"0.8\"\nleft-pad = \"1\"\n"),
    );

    let broken = run(root, &["--verbose", "qa"]);
    assert_code(&broken, 1);
    let rows = stdout(&run(root, &["collect"]));
    assert!(rows.contains("architecture ✗ FAIL      (4 files, 3 violations)"));
    assert!(rows.contains("deps         ✗ FAIL      (3 dependencies, 2 violations)"));
    let human = stdout(&broken);
    assert!(human.contains("  domain -> adapters (1 references, NOT ALLOWED)"));
    assert!(human.contains("Architecture violations: 3"));
    assert!(human.contains(
        "src/domain/mod.rs:1 architecture:layer-dependency: layer `domain` must not depend on layer `adapters`"
    ));
    assert!(human.contains("src/domain/mod.rs:9 architecture:crate-not-allowed"));
    assert!(human.contains("src/domain/mod.rs:10 architecture:forbidden-import"));
    assert!(human.contains("Cargo.toml:9 deps:not-allowed"));
    assert!(human.contains("Cargo.toml:9 deps:unused"));
    assert!(human.contains("3 architecture violation(s) exceed max allowed (0)"));
    assert_eq!(failed_collectors(&report(root)), ["architecture", "deps"]);

    // Updating the baseline does not relax a rule written in rustquty.toml.
    assert_code(&run(root, &["update-baseline"]), 0);
    assert_code(&run(root, &["gate"]), 1);

    // Accepted debt is declared next to the rules.
    let tolerant = HEXAGONAL
        .replace("[architecture]\n", "[architecture]\nmax-violations = 3\n")
        .replace("[deps]\n", "[deps]\nmax-violations = 2\n");
    write(root, "rustquty.toml", &tolerant);
    assert_code(&run(root, &["qa"]), 0);
}

#[test]
fn required_collectors_fail_when_skipped_and_follow_the_profile() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "src/lib.rs", "pub fn ok() {}\n");
    write(
        root,
        "rustquty.toml",
        "[gate]\nrequire = [\"coverage\", \"loc\", \"architecture\"]\n",
    );

    let qa = run(root, &["qa"]);
    assert_code(&qa, 1);
    assert_eq!(
        failed_collectors(&report(root)),
        ["architecture", "coverage"]
    );
    assert!(stdout(&qa).contains("coverage is required by [gate].require but did not run"));
    let rows = stdout(&run(root, &["collect"]));
    assert!(rows.contains("architecture ○ skip      (no [architecture] rules)"));

    // The fast profile runs fmt and clippy only, so it is not failed for the rest.
    assert_code(&run(root, &["--profile", "fast", "qa"]), 0);
}

#[test]
fn growth_rules_report_exponential_recursion_and_deep_loops() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "src/lib.rs",
        concat!(
            "pub fn fib(n: u64) -> u64 {\n    if n < 2 {\n        return n;\n    }\n",
            "    fib(n - 1) + fib(n - 2)\n}\n\n",
            "pub fn walk(depth: u32) -> u32 {\n    if depth == 0 {\n        return 1;\n    }\n",
            "    walk(depth - 1) + walk(depth - 1)\n}\n\n",
            "pub fn cube(v: &[u32]) -> u32 {\n    let mut total = 0;\n",
            "    for a in v {\n        for b in v {\n            for c in v {\n",
            "                total += a * b * c;\n            }\n        }\n    }\n    total\n}\n",
        ),
    );
    write(
        root,
        "rustquty.toml",
        concat!(
            "[gate.complexity]\nmax-loop-nesting = 2\ndeny-branching-recursion = true\n",
            "allow-branching-recursion = [\"src/lib.rs::walk\"]\n",
        ),
    );

    let qa = run(root, &["--verbose", "qa"]);
    assert_code(&qa, 1);
    let human = stdout(&qa);
    assert!(human.contains("Complexity violations: 2"));
    assert!(human.contains(
        "src/lib.rs:1 complexity:branching-recursion: Function `fib` can call itself 2 times per call"
    ));
    assert!(
        human.contains(
            "src/lib.rs:15 complexity:max-loop-nesting: Function `cube` nests loops 3 deep"
        )
    );
    assert!(!human.contains("`walk`"));
    assert_eq!(failed_collectors(&report(root)), ["complexity"]);
}

#[test]
fn policy_config_mistakes_exit_with_a_configuration_error() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "src/lib.rs", "pub fn ok() {}\n");
    for (config, expected) in [
        ("[deps]\ndeny-unusued = true\n", "unknown field"),
        ("[gate]\nrequire = [\"covrage\"]\n", "unknown collector"),
        (
            "[[architecture.layers]]\nname = \"a\"\npaths = [\"src/**\"]\nmay-use = [\"b\"]\n",
            "unknown layer \"b\"",
        ),
    ] {
        write(root, "rustquty.toml", config);
        let qa = run(root, &["qa"]);
        assert_code(&qa, 2);
        let stderr = String::from_utf8_lossy(&qa.stderr);
        assert!(stderr.contains(expected), "{config:?} gave: {stderr}");
    }
    assert!(!root.join("quality").exists());
}

/// Runs the real test runner on a fixture crate, so it needs cargo and a few seconds.
#[cfg(unix)]
#[test]
fn a_test_run_past_its_time_limit_is_stopped_and_fails_the_gate() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "Cargo.toml",
        "[package]\nname = \"slowpoke\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    );
    write(
        root,
        "src/lib.rs",
        concat!(
            "#[test]\nfn quick() {}\n\n",
            "#[test]\nfn never_ends() {\n",
            "    std::thread::sleep(std::time::Duration::from_secs(600));\n}\n",
        ),
    );
    write(root, "rustquty.toml", "[gate.tests]\ntimeout-seconds = 2\n");

    let started = std::time::Instant::now();
    let qa = common::command(root)
        .args([
            "--disable-collector",
            "fmt,clippy,coverage,deny,audit,hack,mutants",
        ])
        .arg("qa")
        .output()
        .unwrap();
    assert_code(&qa, 1);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(300),
        "the run was not stopped at its limit"
    );
    assert!(stdout(&qa).contains("test run was stopped at its time limit"));

    let report = report(root);
    let tests = &report["violations"][0];
    assert_eq!(tests["collector"], "tests");
    assert_eq!(tests["metric"], "timed_out");
    let summary: Value =
        serde_json::from_slice(&fs::read(root.join("quality/metricsSummary.json")).unwrap())
            .unwrap();
    let collected = &summary["collectors"]["tests"];
    assert_eq!(collected["timedOut"], true);
    assert_eq!(collected["status"], "fail");
    if collected["runner"] == "test" {
        // cargo test prints a test only when it ends: the stuck one is found by listing.
        assert_eq!(collected["slowTests"][0]["name"], "never_ends");
        assert_eq!(collected["slowTests"].as_array().unwrap().len(), 1);
        assert!(tests["message"].as_str().unwrap().ends_with(": never_ends"));
    }
}
