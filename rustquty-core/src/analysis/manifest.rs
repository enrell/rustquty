//! `Cargo.toml` reading: the package and the dependencies it declares.

use crate::layers::crate_ident;
use std::path::{Component, Path, PathBuf};
use toml::{Table, Value};

const DEPENDENCY_TABLES: [(&str, DepKind); 3] = [
    ("dependencies", DepKind::Normal),
    ("dev-dependencies", DepKind::Dev),
    ("build-dependencies", DepKind::Build),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DepKind {
    Normal,
    Dev,
    Build,
}

impl DepKind {
    pub(crate) fn table(self) -> &'static str {
        match self {
            DepKind::Normal => "dependencies",
            DepKind::Dev => "dev-dependencies",
            DepKind::Build => "build-dependencies",
        }
    }
}

/// A dependency as one `Cargo.toml` declares it.
#[derive(Debug, Clone)]
pub(crate) struct Dependency {
    /// The key in the manifest.
    pub key: String,
    /// The name the code uses: the key with `-` written as `_`.
    pub ident: String,
    /// The package behind the key, which differs from it when `package = "..."` renames it.
    pub package: String,
    pub kind: DepKind,
    /// Directory of a path dependency, relative to the workspace root.
    pub path: Option<PathBuf>,
    pub line: u32,
}

/// A package found in the scanned tree.
#[derive(Debug, Clone)]
pub(crate) struct Package {
    /// Relative to the workspace root, empty for a package at the root.
    pub dir: PathBuf,
    pub manifest: PathBuf,
    pub name: String,
    /// The name other crates use to reference this package's library.
    pub lib_ident: String,
    /// Library root file, relative to `dir`.
    pub lib_root: PathBuf,
    pub deps: Vec<Dependency>,
}

/// `[workspace.dependencies]` of the manifest at the workspace root, if there is one.
pub(crate) fn workspace_dependencies(root: &Path) -> Table {
    std::fs::read_to_string(root.join("Cargo.toml"))
        .ok()
        .and_then(|text| text.parse::<Table>().ok())
        .and_then(|doc| {
            doc.get("workspace")?
                .get("dependencies")?
                .as_table()
                .cloned()
        })
        .unwrap_or_default()
}

/// Read the package in `dir`. A manifest without `[package]` is a virtual workspace: `None`.
pub(crate) fn load_package(
    root: &Path,
    dir: &Path,
    workspace_deps: &Table,
) -> Result<Option<Package>, String> {
    let manifest = dir.join("Cargo.toml");
    let path = root.join(&manifest);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let doc: Table = text
        .parse()
        .map_err(|error| format!("cannot parse {}: {error}", path.display()))?;
    let Some(name) = doc
        .get("package")
        .and_then(|package| package.get("name"))
        .and_then(Value::as_str)
    else {
        return Ok(None);
    };

    let lib = doc.get("lib");
    let lib_ident = lib
        .and_then(|lib| lib.get("name"))
        .and_then(Value::as_str)
        .map_or_else(|| crate_ident(name), str::to_string);
    let lib_root = lib
        .and_then(|lib| lib.get("path"))
        .and_then(Value::as_str)
        .map_or_else(|| PathBuf::from("src/lib.rs"), PathBuf::from);

    let mut deps = Vec::new();
    for tables in dependency_scopes(&doc) {
        for (table, kind) in DEPENDENCY_TABLES {
            let Some(entries) = tables.get(table).and_then(Value::as_table) else {
                continue;
            };
            for (key, value) in entries {
                deps.push(dependency(key, value, kind, dir, workspace_deps, &text));
            }
        }
    }

    Ok(Some(Package {
        dir: dir.to_path_buf(),
        manifest,
        name: name.to_string(),
        lib_ident,
        lib_root,
        deps,
    }))
}

/// The manifest itself plus every `[target.<cfg>]` table: each can hold dependency tables.
fn dependency_scopes(doc: &Table) -> Vec<&Table> {
    let mut scopes = vec![doc];
    if let Some(targets) = doc.get("target").and_then(Value::as_table) {
        scopes.extend(targets.values().filter_map(Value::as_table));
    }
    scopes
}

fn dependency(
    key: &str,
    value: &Value,
    kind: DepKind,
    package_dir: &Path,
    workspace_deps: &Table,
    manifest_text: &str,
) -> Dependency {
    let inherited = value.get("workspace").and_then(Value::as_bool) == Some(true);
    // An inherited dependency takes its package and path from the workspace root.
    let (source, base) = match workspace_deps.get(key) {
        Some(shared) if inherited => (shared, Path::new("")),
        _ => (value, package_dir),
    };
    let package = source
        .get("package")
        .and_then(Value::as_str)
        .unwrap_or(key)
        .to_string();
    let path = source
        .get("path")
        .and_then(Value::as_str)
        .and_then(|path| normalize(&base.join(path)));

    Dependency {
        key: key.to_string(),
        ident: crate_ident(key),
        package,
        kind,
        path,
        line: key_line(manifest_text, key),
    }
}

/// Resolve `.` and `..` without touching the filesystem. `None` when the path leaves the root.
fn normalize(path: &Path) -> Option<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            Component::Normal(part) => normalized.push(part),
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(normalized)
}

/// First manifest line that declares `key`, for diagnostics. Falls back to line 1.
fn key_line(text: &str, key: &str) -> u32 {
    let table_suffix = format!(".{key}]");
    text.lines()
        .position(|line| {
            let line = line.trim();
            line.strip_prefix(key).is_some_and(|rest| {
                rest.starts_with(|c: char| c.is_whitespace() || c == '=' || c == '.')
            }) || (line.starts_with('[') && line.ends_with(&table_suffix))
        })
        .map_or(1, |index| index as u32 + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(manifest: &str, workspace: &str) -> Package {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("app")).unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), workspace).unwrap();
        std::fs::write(dir.path().join("app/Cargo.toml"), manifest).unwrap();
        let shared = workspace_dependencies(dir.path());
        load_package(dir.path(), Path::new("app"), &shared)
            .unwrap()
            .unwrap()
    }

    #[test]
    fn reads_every_dependency_table_with_renames_and_paths() {
        let pkg = package(
            concat!(
                "[package]\nname = \"my-app\"\n",
                "[dependencies]\nserde-json = \"1\"\n",
                "tk = { package = \"tokio\", version = \"1\" }\n",
                "core-lib = { path = \"../core\" }\n",
                "[dev-dependencies]\ntempfile = \"3\"\n",
                "[build-dependencies.cc]\nversion = \"1\"\n",
                "[target.'cfg(unix)'.dependencies]\nlibc = \"0.2\"\n",
            ),
            "[workspace]\nmembers = [\"app\"]\n",
        );
        assert_eq!(pkg.lib_ident, "my_app");
        let by_key = |key: &str| pkg.deps.iter().find(|dep| dep.key == key).unwrap();
        assert_eq!(by_key("serde-json").ident, "serde_json");
        assert_eq!(by_key("serde-json").line, 4);
        assert_eq!(by_key("tk").package, "tokio");
        assert_eq!(by_key("core-lib").path.as_deref(), Some(Path::new("core")));
        assert_eq!(by_key("tempfile").kind, DepKind::Dev);
        assert_eq!(by_key("cc").kind, DepKind::Build);
        assert_eq!(by_key("cc").line, 9);
        assert_eq!(by_key("libc").kind, DepKind::Normal);
    }

    #[test]
    fn inherited_dependency_takes_package_and_path_from_the_workspace() {
        let pkg = package(
            concat!(
                "[package]\nname = \"app\"\n[lib]\nname = \"applib\"\npath = \"lib/root.rs\"\n",
                "[dependencies]\nshared = { workspace = true }\nlocal.workspace = true\n",
            ),
            concat!(
                "[workspace]\nmembers = [\"app\"]\n[workspace.dependencies]\n",
                "shared = { package = \"real-name\", version = \"1\" }\n",
                "local = { path = \"crates/local\" }\n",
            ),
        );
        assert_eq!(pkg.lib_ident, "applib");
        assert_eq!(pkg.lib_root, Path::new("lib/root.rs"));
        let by_key = |key: &str| pkg.deps.iter().find(|dep| dep.key == key).unwrap();
        assert_eq!(by_key("shared").package, "real-name");
        assert_eq!(
            by_key("local").path.as_deref(),
            Some(Path::new("crates/local"))
        );
    }

    #[test]
    fn virtual_manifest_is_not_a_package_and_escaping_paths_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        let loaded = load_package(dir.path(), Path::new(""), &Table::new()).unwrap();
        assert!(loaded.is_none());
        assert_eq!(normalize(Path::new("a/../../b")), None);
        assert_eq!(normalize(Path::new("a/./b/../c")), Some("a/c".into()));
    }
}
