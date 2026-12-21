//! Source discovery shared by the native collectors and the CLI.

use crate::config::ConfigScan;
use crate::context::Context;
use anyhow::{Context as _, Result, bail};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use ignore::WalkBuilder;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

/// Discover regular Rust files under the project root, returned as sorted relative paths.
/// An empty scope is valid for inspection. Source analysis requires at least one file.
pub fn discover_rust_sources(ctx: &Context, config: &ConfigScan) -> Result<Vec<PathBuf>> {
    let root = ctx.workspace_root.canonicalize().with_context(|| {
        format!(
            "cannot resolve project directory {}",
            ctx.workspace_root.display()
        )
    })?;
    if !root.is_dir() {
        bail!("project path {} is not a directory", root.display());
    }

    let include = compile_globs("include", &config.include)?;
    let exclude = compile_globs("exclude", &config.exclude)?;
    let excluded_dirs = compile_excluded_dirs(&config.exclude)?;
    let output = resolve_output_dir(&root.join(&ctx.output_dir))?;
    let output = output
        .strip_prefix(&root)
        .ok()
        .filter(|path| !path.as_os_str().is_empty())
        .map(Path::to_path_buf);

    let walker = build_walker(&root, config, include, exclude, excluded_dirs, output);
    let mut sources = Vec::new();
    for entry in walker.build() {
        let entry =
            entry.with_context(|| format!("source discovery failed in {}", root.display()))?;
        if let Some(error) = entry.error() {
            bail!(
                "source discovery failed in {}: {error}",
                entry.path().display()
            );
        }
        if entry.file_type().is_some_and(|kind| kind.is_file()) {
            sources.push(entry.path().strip_prefix(&root)?.to_path_buf());
        }
    }
    sources.sort_unstable_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    sources.dedup();
    Ok(sources)
}

fn compile_excluded_dirs(patterns: &[String]) -> Result<GlobSet> {
    // `dir/**` matches descendants. Match `dir` itself to prune the subtree.
    let mut excluded_dirs = GlobSetBuilder::new();
    for pattern in patterns {
        if let Some(dir) = pattern.strip_suffix("/**")
            && let Ok(glob) = build_glob(dir)
        {
            excluded_dirs.add(glob);
        }
    }
    Ok(excluded_dirs.build()?)
}

fn build_walker(
    root: &Path,
    config: &ConfigScan,
    include: GlobSet,
    exclude: GlobSet,
    excluded_dirs: GlobSet,
    output: Option<PathBuf>,
) -> WalkBuilder {
    let in_git_repo =
        config.respect_gitignore && root.ancestors().any(|dir| dir.join(".git").exists());

    let mut walker = WalkBuilder::new(root);
    walker
        .standard_filters(false)
        .git_ignore(config.respect_gitignore)
        .git_exclude(in_git_repo)
        .parents(in_git_repo)
        .require_git(in_git_repo)
        .follow_links(false);

    let scan_root = root.to_path_buf();
    walker.filter_entry(move |entry| {
        let path = entry
            .path()
            .strip_prefix(&scan_root)
            .expect("entry is below scan root");
        let Some(file_type) = entry.file_type() else {
            return false;
        };
        if file_type.is_dir() {
            return !matches!(
                entry.file_name().to_str(),
                Some("target" | ".git" | "quality")
            ) && output.as_deref() != Some(path)
                && !excluded_dirs.is_match(path)
                && !exclude.is_match(path);
        }
        file_type.is_file()
            && path.extension().is_some_and(|ext| ext == "rs")
            && !exclude.is_match(path)
            && (include.is_empty() || include.is_match(path))
    });
    walker
}

pub(crate) fn validate_scan_config(config: &ConfigScan) -> Result<()> {
    compile_globs("include", &config.include)?;
    compile_globs("exclude", &config.exclude)?;
    Ok(())
}

fn compile_globs(field: &str, patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        if pattern.is_empty()
            || pattern.starts_with('/')
            || pattern.split('/').any(|part| part == "..")
        {
            bail!("invalid scan.{field} glob {pattern:?}: use a nonempty project-relative pattern");
        }
        builder.add(
            build_glob(pattern)
                .with_context(|| format!("invalid scan.{field} glob {pattern:?}"))?,
        );
    }
    builder
        .build()
        .with_context(|| format!("could not compile scan.{field} globs"))
}

pub(crate) fn build_glob(pattern: &str) -> Result<globset::Glob, globset::Error> {
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .backslash_escape(true)
        .build()
}

// A report directory may not exist yet. Resolve existing ancestors so the exclusion also
// works through a symlink or `..`, including when the last component is still missing.
fn resolve_output_dir(path: &Path) -> Result<PathBuf> {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(_) => {
                resolved.push(component);
                match resolved.canonicalize() {
                    Ok(path) => resolved = path,
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(error).with_context(|| {
                            format!("cannot resolve report directory {}", path.display())
                        });
                    }
                }
            }
            _ => resolved.push(component),
        }
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::{
        Collector, complexity::ComplexityCollector, duplicates::DuplicatesCollector,
        execute_collectors_with_scan, loc::LocCollector, size::SizeCollector,
    };
    use crate::config::{ComplexityConfig, SizeConfig};
    use std::fs;

    fn write(root: &Path, path: &str, content: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn ignored_cargo_cache_does_not_change_native_metrics_in_either_execution_mode() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join(".git")).unwrap();
        write(root, ".gitignore", "/.cache/\n");
        write(
            root,
            "Cargo.toml",
            "[workspace]\nmembers = [\"app\", \"lib\"]\n",
        );
        for member in ["app", "lib"] {
            write(
                root,
                &format!("{member}/Cargo.toml"),
                &format!(
                    "[package]\nname = \"{member}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"
                ),
            );
        }
        let source = format!(
            "pub fn sample(x: bool) {{\nif x {{\n{}}}\n}}\n",
            "let _ = [1, 2, 3, 4, 5];\n".repeat(12)
        );
        write(root, "app/src/lib.rs", &source);
        write(root, "lib/src/lib.rs", &source);

        let ctx = Context::new(root.into());
        let collectors: Vec<Box<dyn Collector>> = vec![
            Box::new(LocCollector::new()),
            Box::new(SizeCollector::with_config(SizeConfig {
                max_lines_per_file: Some(4),
                ..SizeConfig::default()
            })),
            Box::new(ComplexityCollector::with_config(ComplexityConfig {
                max_cyclomatic_per_function: Some(1),
                ..ComplexityConfig::default()
            })),
            Box::new(DuplicatesCollector::new()),
        ];
        let collect = |parallel, scan: &ConfigScan| {
            execute_collectors_with_scan(&collectors, &ctx, parallel, scan)
                .unwrap()
                .into_iter()
                .map(|(name, out)| {
                    (
                        name,
                        serde_json::from_str::<serde_json::Value>(&out.stdout).unwrap(),
                    )
                })
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let default = ConfigScan::default();
        let before = collect(false, &default);
        assert_eq!(before["loc"]["files"], 2);
        assert_eq!(
            before["size"]["violations"][0]["file"],
            Path::new("app")
                .join("src")
                .join("lib.rs")
                .to_str()
                .unwrap()
        );
        assert_eq!(before["complexity"]["violations"][0]["line"], 1);
        assert_eq!(before["duplicates"]["filesWithDuplicates"], 2);

        write(
            root,
            ".cache/cargo/docker/registry/src/example-dependency/src/lib.rs",
            &source,
        );
        assert_eq!(before, collect(false, &default));
        assert_eq!(before, collect(true, &default));
        let unfiltered = ConfigScan {
            respect_gitignore: false,
            ..default
        };
        assert_eq!(collect(true, &unfiltered)["loc"]["files"], 3);
    }

    #[test]
    fn git_rules_keep_eligible_untracked_and_hidden_sources() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, ".git/info/exclude", "local.rs\n");
        write(root, ".gitignore", "/.cache/\n/crates/tool/from-root.rs\n");
        write(root, ".ignore", ".hidden/\n");
        write(
            root,
            "crates/tool/.gitignore",
            "generated*.rs\n!generated-kept.rs\n",
        );
        for file in [
            "crates/tool/lib.rs",
            "crates/tool/from-root.rs",
            "crates/tool/generated.rs",
            "crates/tool/generated-kept.rs",
            ".cache/cargo/docker/registry/src/example-dependency/src/lib.rs",
            ".hidden/module.rs",
            "local.rs",
            "z.rs",
        ] {
            write(root, file, "fn source() {}\n");
        }
        let ctx = Context::new(root.into());
        let expected = [
            ".hidden/module.rs",
            "crates/tool/generated-kept.rs",
            "crates/tool/lib.rs",
            "z.rs",
        ]
        .map(PathBuf::from);
        assert_eq!(
            discover_rust_sources(&ctx, &ConfigScan::default()).unwrap(),
            expected
        );
        assert_eq!(
            discover_rust_sources(&ctx, &ConfigScan::default()).unwrap(),
            expected
        );

        let scan = ConfigScan {
            respect_gitignore: false,
            ..ConfigScan::default()
        };
        assert_eq!(discover_rust_sources(&ctx, &scan).unwrap().len(), 8);
        let nested = Context::new(root.join("crates/tool"));
        assert_eq!(
            discover_rust_sources(&nested, &ConfigScan::default()).unwrap(),
            ["generated-kept.rs", "lib.rs"].map(PathBuf::from)
        );
    }

    #[test]
    fn globs_and_builtin_exclusions_apply_in_non_git_projects() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, ".gitignore", "ignored.rs\n");
        for file in [
            "crates/main.rs",
            "crates/ignored.rs",
            "crates/generated_1.rs",
            "crates/vendor/lib.rs",
            "crates/target/lib.rs",
            "crates/quality/lib.rs",
            "reports/lib.rs",
            "other/lib.rs",
            "crates/notes.txt",
        ] {
            write(root, file, "");
        }
        let ctx = Context::new(root.into()).with_output_dir("absent/../reports".into());
        let scan = ConfigScan {
            include: vec!["crates/**/*.rs".into(), "reports/**".into()],
            exclude: vec!["**/vendor/**".into(), "**/generated_*.rs".into()],
            ..ConfigScan::default()
        };
        assert_eq!(
            discover_rust_sources(&ctx, &scan).unwrap(),
            [PathBuf::from("crates/main.rs")]
        );

        let scan = ConfigScan {
            include: vec!["missing/**".into()],
            ..ConfigScan::default()
        };
        assert!(discover_rust_sources(&ctx, &scan).unwrap().is_empty());

        let scan = ConfigScan {
            exclude: vec!["[invalid".into()],
            ..ConfigScan::default()
        };
        let error = discover_rust_sources(&ctx, &scan).unwrap_err();
        assert!(error.to_string().contains("scan.exclude glob \"[invalid\""));
    }

    #[cfg(unix)]
    #[test]
    fn skips_file_and_directory_symlinks_and_resolves_output_aliases() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(outside.path(), "outside.rs", "");
        write(root, "reports/lib.rs", "");
        write(root, "src/lib.rs", "");
        symlink(outside.path(), root.join("linked-dir")).unwrap();
        symlink(outside.path().join("outside.rs"), root.join("linked.rs")).unwrap();
        symlink(root.join("reports"), root.join("report-alias")).unwrap();
        let ctx = Context::new(root.into()).with_output_dir("report-alias".into());
        assert_eq!(
            discover_rust_sources(&ctx, &ConfigScan::default()).unwrap(),
            [PathBuf::from("src/lib.rs")]
        );
    }

    #[cfg(unix)]
    #[test]
    fn reports_unreadable_directories_and_prunes_excluded_ones() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "src/lib.rs", "");
        write(root, "blocked/lib.rs", "");
        let blocked = root.join("blocked");
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();
        let readable = fs::read_dir(&blocked).is_ok();
        let ctx = Context::new(root.into());
        let full = discover_rust_sources(&ctx, &ConfigScan::default());
        let scan = ConfigScan {
            exclude: vec!["blocked/**".into()],
            ..ConfigScan::default()
        };
        let scoped = discover_rust_sources(&ctx, &scan);
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700)).unwrap();

        if !readable {
            assert!(format!("{:#}", full.unwrap_err()).contains("blocked"));
        }
        assert_eq!(scoped.unwrap(), [PathBuf::from("src/lib.rs")]);
    }
}
