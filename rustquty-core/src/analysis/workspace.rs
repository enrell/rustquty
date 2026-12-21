//! Maps source files to packages and modules, and resolves a referenced path to its target.

use super::manifest::{Package, load_package, workspace_dependencies};
use super::refs::Reference;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const BUILTIN_CRATES: [&str; 5] = ["std", "core", "alloc", "proc_macro", "test"];
const TARGET_DIRS: [&str; 3] = ["tests", "examples", "benches"];

/// What a referenced path points at.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Target {
    /// A scanned source file, in this crate or in another package of the workspace.
    Internal(PathBuf),
    /// A dependency that is not part of the scanned tree.
    External { ident: String, package: String },
    /// `std`, `core`, `alloc` and the other crates that ship with the compiler.
    Builtin,
}

/// Where a file sits in its crate.
#[derive(Debug, Clone)]
struct FileInfo {
    package: Option<usize>,
    /// Directory the crate's modules resolve from, relative to the workspace root.
    base: PathBuf,
    module: Vec<String>,
    /// The crate root file, where a path that names no module file ends up.
    root: PathBuf,
    /// Compiled only for tests: under `tests/` or `benches/`.
    test_target: bool,
}

pub(crate) struct Workspace {
    root: PathBuf,
    pub packages: Vec<Package>,
    sources: BTreeSet<PathBuf>,
    files: BTreeMap<PathBuf, FileInfo>,
}

impl Workspace {
    /// Find the packages that own `sources` and place every file in its crate.
    pub(crate) fn load(root: &Path, sources: &[PathBuf]) -> Result<Self, String> {
        let source_set: BTreeSet<PathBuf> = sources.iter().cloned().collect();
        let mut dirs = BTreeSet::new();
        for source in sources {
            dirs.extend(source.ancestors().skip(1).map(Path::to_path_buf));
        }
        let shared = workspace_dependencies(root);
        let mut packages = Vec::new();
        for dir in &dirs {
            if root.join(dir).join("Cargo.toml").is_file()
                && let Some(package) = load_package(root, dir, &shared)?
            {
                packages.push(package);
            }
        }

        let mut workspace = Self {
            root: root.to_path_buf(),
            packages,
            sources: source_set,
            files: BTreeMap::new(),
        };
        for source in sources {
            let info = workspace.place(source);
            workspace.files.insert(source.clone(), info);
        }
        Ok(workspace)
    }

    /// Index of the package that owns `file`: the one with the deepest directory above it.
    pub(crate) fn owner(&self, file: &Path) -> Option<usize> {
        self.packages
            .iter()
            .enumerate()
            .filter(|(_, package)| file.starts_with(&package.dir))
            .max_by_key(|(_, package)| package.dir.components().count())
            .map(|(index, _)| index)
    }

    pub(crate) fn is_test_target(&self, file: &Path) -> bool {
        self.files.get(file).is_some_and(|info| info.test_target)
    }

    /// The file behind `#[cfg(test)] mod name;` declared in `file`, if it was scanned.
    pub(crate) fn child_module_file(
        &self,
        file: &Path,
        inline_mods: &[String],
        name: &str,
    ) -> Option<PathBuf> {
        let info = self.files.get(file)?;
        let mut module = info.module.clone();
        module.extend(inline_mods.iter().cloned());
        self.module_file(&module_dir(&info.base, &module), name)
    }

    fn exists(&self, path: &Path) -> bool {
        self.sources.contains(path) || self.root.join(path).is_file()
    }

    fn module_file(&self, dir: &Path, name: &str) -> Option<PathBuf> {
        [
            dir.join(format!("{name}.rs")),
            dir.join(name).join("mod.rs"),
        ]
        .into_iter()
        .find(|candidate| self.exists(candidate))
    }

    fn place(&self, file: &Path) -> FileInfo {
        let Some(index) = self.owner(file) else {
            // A loose file outside any package is its own crate root.
            return FileInfo {
                package: None,
                base: file.parent().unwrap_or(Path::new("")).to_path_buf(),
                module: Vec::new(),
                root: file.to_path_buf(),
                test_target: false,
            };
        };
        let package = &self.packages[index];
        let relative = file.strip_prefix(&package.dir).unwrap_or(file);
        let (crate_dir, module) = self.classify(package, relative);
        let test_target = ["tests", "benches"]
            .iter()
            .any(|dir| crate_dir.starts_with(dir));
        let base = package.dir.join(crate_dir);
        let root = [package.dir.join(&package.lib_root), base.join("main.rs")]
            .into_iter()
            .find(|root| root.parent() == Some(base.as_path()) && self.exists(root))
            .unwrap_or_else(|| file.to_path_buf());
        FileInfo {
            package: Some(index),
            base,
            module,
            root,
            test_target,
        }
    }

    /// Split a package-relative path into the crate's source directory and the module path.
    fn classify(&self, package: &Package, relative: &Path) -> (PathBuf, Vec<String>) {
        let parts: Vec<&str> = relative
            .components()
            .filter_map(|component| component.as_os_str().to_str())
            .collect();
        let lib_dir = package.lib_root.parent().unwrap_or(Path::new(""));
        if relative == package.lib_root {
            return (lib_dir.to_path_buf(), Vec::new());
        }
        match parts.as_slice() {
            ["build.rs"] => (PathBuf::new(), Vec::new()),
            ["src", "main.rs"] => ("src".into(), Vec::new()),
            ["src", "bin", _file] => ("src/bin".into(), Vec::new()),
            ["src", "bin", name, rest @ ..] => (Path::new("src/bin").join(name), module_path(rest)),
            [top, rest @ ..] if TARGET_DIRS.contains(top) => {
                self.classify_target(package, top, rest)
            }
            ["src", rest @ ..] => ("src".into(), module_path(rest)),
            _ => {
                let depth = lib_dir.components().count();
                if depth > 0 && relative.starts_with(lib_dir) {
                    (lib_dir.to_path_buf(), module_path(&parts[depth..]))
                } else {
                    (PathBuf::new(), module_path(&parts))
                }
            }
        }
    }

    /// A file under `tests/`, `examples/` or `benches/`: `rest` is its path inside that directory.
    fn classify_target(
        &self,
        package: &Package,
        top: &str,
        rest: &[&str],
    ) -> (PathBuf, Vec<String>) {
        match rest {
            [name, inner @ ..] if !inner.is_empty() => {
                let dir = Path::new(top).join(name);
                if self.exists(&package.dir.join(&dir).join("main.rs")) {
                    (dir, module_path(inner))
                } else {
                    // A helper shared by the targets in this directory, like `tests/common`.
                    (top.into(), module_path(rest))
                }
            }
            _ => (top.into(), Vec::new()),
        }
    }

    /// Resolve a reference written in `file`. `None` for names that are not a module or crate,
    /// such as `Vec::new` or an enum variant.
    pub(crate) fn resolve(
        &self,
        file: &Path,
        reference: &Reference,
        local_mods: &BTreeSet<String>,
    ) -> Option<Target> {
        let info = self.files.get(file)?;
        let segments = &reference.segments;
        let first = segments.first()?.as_str();
        let mut current = info.module.clone();
        current.extend(reference.inline_mods.iter().cloned());

        if !reference.global {
            if first == "crate" {
                return Some(self.internal(&info.base, &segments[1..], &info.root));
            }
            if first == "self" || first == "super" {
                let module = relative_module(current, segments)?;
                return Some(self.internal(&info.base, &module, &info.root));
            }
            let declared_here = local_mods.contains(first);
            if declared_here
                || self
                    .module_file(&module_dir(&info.base, &current), first)
                    .is_some()
            {
                current.extend(segments.iter().cloned());
                return Some(self.internal(&info.base, &current, &info.root));
            }
        }
        if BUILTIN_CRATES.contains(&first) {
            return Some(Target::Builtin);
        }
        self.resolve_crate(info, first, &segments[1..])
    }

    fn resolve_crate(&self, info: &FileInfo, first: &str, rest: &[String]) -> Option<Target> {
        let package = &self.packages[info.package?];
        if let Some(dep) = package.deps.iter().find(|dep| dep.ident == first) {
            let member = dep
                .path
                .as_ref()
                .and_then(|dir| self.packages.iter().find(|package| &package.dir == dir));
            return Some(match member {
                Some(member) => self.library_target(member, rest),
                None => Target::External {
                    ident: first.to_string(),
                    package: dep.package.clone(),
                },
            });
        }
        // A binary, test or example naming the library of its own package.
        (first == package.lib_ident && self.exists(&package.dir.join(&package.lib_root)))
            .then(|| self.library_target(package, rest))
    }

    fn library_target(&self, package: &Package, module: &[String]) -> Target {
        let root_file = package.dir.join(&package.lib_root);
        let base = root_file.parent().unwrap_or(Path::new("")).to_path_buf();
        self.internal(&base, module, &root_file)
    }

    /// Follow `module` down from `base` for as long as each segment is a module file.
    /// What remains is an item inside the last file found, or inside the crate root.
    fn internal(&self, base: &Path, module: &[String], crate_root: &Path) -> Target {
        let mut dir = base.to_path_buf();
        let mut file = crate_root.to_path_buf();
        for segment in module {
            let Some(found) = self.module_file(&dir, segment) else {
                break;
            };
            file = found;
            dir.push(segment);
        }
        Target::Internal(file)
    }
}

/// The module a `self::` or `super::` path names, starting from the module `current`.
/// `None` when `super` climbs above the crate root.
fn relative_module(mut current: Vec<String>, segments: &[String]) -> Option<Vec<String>> {
    let mut rest = segments;
    while let Some((head, tail)) = rest.split_first() {
        match head.as_str() {
            "self" => {}
            "super" => {
                current.pop()?;
            }
            _ => break,
        }
        rest = tail;
    }
    current.extend(rest.iter().cloned());
    Some(current)
}

fn module_dir(base: &Path, module: &[String]) -> PathBuf {
    module
        .iter()
        .fold(base.to_path_buf(), |dir, part| dir.join(part))
}

/// Module path of a file below its crate directory: `a/b.rs` and `a/b/mod.rs` are `a::b`.
fn module_path(parts: &[&str]) -> Vec<String> {
    let Some((file, dirs)) = parts.split_last() else {
        return Vec::new();
    };
    let mut module: Vec<String> = dirs.iter().map(|part| part.to_string()).collect();
    let stem = file.strip_suffix(".rs").unwrap_or(file);
    let is_root = dirs.is_empty() && matches!(stem, "main" | "lib");
    if stem != "mod" && !is_root {
        module.push(stem.to_string());
    }
    module
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::refs::extract_references;

    fn workspace(files: &[(&str, &str)]) -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        let mut sources = Vec::new();
        for (path, content) in files {
            let full = dir.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, content).unwrap();
            if path.ends_with(".rs") {
                sources.push(PathBuf::from(path));
            }
        }
        sources.sort();
        let workspace = Workspace::load(dir.path(), &sources).unwrap();
        (dir, workspace)
    }

    fn resolve(workspace: &Workspace, file: &str, source: &str) -> Vec<Option<Target>> {
        let refs = extract_references(source).unwrap();
        refs.references
            .iter()
            .map(|reference| workspace.resolve(Path::new(file), reference, &refs.local_mods))
            .collect()
    }

    fn internal(path: &str) -> Option<Target> {
        Some(Target::Internal(PathBuf::from(path)))
    }

    const MANIFEST: &str = concat!(
        "[package]\nname = \"shop\"\n",
        "[dependencies]\nserde = \"1\"\nshop-core = { path = \"core\" }\n",
        "db = { package = \"sqlx\", version = \"0.8\" }\n",
    );

    fn shop() -> (tempfile::TempDir, Workspace) {
        workspace(&[
            ("Cargo.toml", MANIFEST),
            ("src/lib.rs", ""),
            ("src/main.rs", ""),
            ("src/domain/mod.rs", ""),
            ("src/domain/order.rs", ""),
            ("src/adapters.rs", ""),
            ("src/adapters/db.rs", ""),
            ("tests/api.rs", ""),
            ("tests/common/mod.rs", ""),
            ("core/Cargo.toml", "[package]\nname = \"shop-core\"\n"),
            ("core/src/lib.rs", ""),
            ("core/src/money.rs", ""),
        ])
    }

    #[test]
    fn resolves_crate_self_and_super_paths_to_module_files() {
        let (_dir, ws) = shop();
        let targets = resolve(
            &ws,
            "src/domain/order.rs",
            concat!(
                "use crate::adapters::db::Pool;\nuse super::Missing;\nuse super::super::adapters;\n",
                "use self::inner::Thing;\nuse crate::Root;\nmod inner { use super::super::order; }\n",
            ),
        );
        assert_eq!(
            targets,
            [
                internal("src/adapters/db.rs"),
                internal("src/domain/mod.rs"),
                internal("src/adapters.rs"),
                internal("src/domain/order.rs"),
                internal("src/lib.rs"),
                internal("src/domain/order.rs"),
            ]
        );
    }

    #[test]
    fn resolves_child_modules_dependencies_builtins_and_unknown_names() {
        let (_dir, ws) = shop();
        let targets = resolve(
            &ws,
            "src/domain/mod.rs",
            concat!(
                "use order::Order;\nuse serde::Serialize;\nuse db::query;\nuse std::fs;\n",
                "use shop_core::money::Money;\nuse shop_core::Thing;\nuse ::serde;\n",
                "fn f() { Vec::new(); Status::Ok; unknown_crate::call(); }\n",
            ),
        );
        let external = |ident: &str, package: &str| {
            Some(Target::External {
                ident: ident.to_string(),
                package: package.to_string(),
            })
        };
        assert_eq!(
            targets,
            [
                internal("src/domain/order.rs"),
                external("serde", "serde"),
                external("db", "sqlx"),
                Some(Target::Builtin),
                internal("core/src/money.rs"),
                internal("core/src/lib.rs"),
                external("serde", "serde"),
                None,
                None,
                None,
            ]
        );
    }

    #[test]
    fn test_targets_resolve_their_own_library_and_shared_helpers() {
        let (_dir, ws) = shop();
        let targets = resolve(
            &ws,
            "tests/api.rs",
            "mod common;\nuse shop::domain::order::Order;\nuse common::setup;\nuse crate::common;\n",
        );
        assert_eq!(
            targets,
            [
                internal("src/domain/order.rs"),
                internal("tests/common/mod.rs"),
                internal("tests/common/mod.rs"),
            ]
        );
        assert!(ws.is_test_target(Path::new("tests/api.rs")));
        assert!(ws.is_test_target(Path::new("tests/common/mod.rs")));
        assert!(!ws.is_test_target(Path::new("src/lib.rs")));
        assert_eq!(ws.owner(Path::new("core/src/money.rs")), Some(1));
        assert_eq!(ws.packages[1].name, "shop-core");
    }

    #[test]
    fn places_binary_directories_custom_library_roots_and_loose_files() {
        let (_dir, ws) = workspace(&[
            (
                "Cargo.toml",
                "[package]\nname = \"tool\"\n[lib]\npath = \"lib/root.rs\"\n",
            ),
            ("lib/root.rs", ""),
            ("lib/parse.rs", ""),
            ("src/bin/cli/main.rs", ""),
            ("src/bin/cli/args.rs", ""),
            ("build.rs", ""),
            ("loose/script.rs", ""),
        ]);
        assert_eq!(
            resolve(
                &ws,
                "src/bin/cli/main.rs",
                "use crate::args::Args;\nuse tool::parse::run;\n"
            ),
            [internal("src/bin/cli/args.rs"), internal("lib/parse.rs")]
        );
        assert_eq!(
            resolve(&ws, "lib/parse.rs", "use crate::parse::x;\nuse super::y;\n"),
            [internal("lib/parse.rs"), internal("lib/root.rs")]
        );
        assert_eq!(
            ws.child_module_file(Path::new("lib/root.rs"), &[], "parse"),
            Some(PathBuf::from("lib/parse.rs"))
        );
        assert_eq!(
            ws.child_module_file(Path::new("lib/root.rs"), &[], "nope"),
            None
        );

        let (_dir, loose) = workspace(&[("notes/a.rs", ""), ("notes/b.rs", "")]);
        assert_eq!(loose.owner(Path::new("notes/a.rs")), None);
        assert_eq!(
            resolve(
                &loose,
                "notes/a.rs",
                "use b::Thing;\nuse serde::Serialize;\n"
            ),
            [internal("notes/b.rs"), None]
        );
    }
}
