//! Extracts the paths a Rust source file references: `use` trees, qualified paths, attributes
//! and the token streams of macro calls.

use proc_macro2::{Spacing, TokenStream, TokenTree};
use std::collections::BTreeSet;
use syn::visit::Visit;

/// One path as written in the source, such as `crate::adapters::db::Pool`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Reference {
    pub segments: Vec<String>,
    pub line: u32,
    /// Written with a leading `::`, or an `extern crate`: the first segment is a crate.
    pub global: bool,
    /// Inside `#[cfg(test)]` or a `#[test]` function.
    pub in_test: bool,
    /// Inline modules around the reference, outermost first.
    pub inline_mods: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct FileRefs {
    pub references: Vec<Reference>,
    /// Modules this file declares, inline or not, at any depth.
    pub local_mods: BTreeSet<String>,
    /// Modules declared as `#[cfg(test)] mod name;`, with the inline modules around them.
    pub test_mods: Vec<(Vec<String>, String)>,
}

/// `None` when the file does not parse.
pub(crate) fn extract_references(content: &str) -> Option<FileRefs> {
    let file = syn::parse_file(content).ok()?;
    let mut visitor = RefVisitor::default();
    visitor.visit_file(&file);
    Some(visitor.out)
}

#[derive(Default)]
struct RefVisitor {
    out: FileRefs,
    inline: Vec<String>,
    test_depth: u32,
}

impl RefVisitor {
    fn push(&mut self, segments: Vec<String>, line: usize, global: bool) {
        if segments.is_empty() {
            return;
        }
        self.out.references.push(Reference {
            segments,
            line: line as u32,
            global,
            in_test: self.test_depth > 0,
            inline_mods: self.inline.clone(),
        });
    }

    fn use_tree(&mut self, tree: &syn::UseTree, prefix: &mut Vec<String>, global: bool) {
        match tree {
            syn::UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.use_tree(&path.tree, prefix, global);
                prefix.pop();
            }
            syn::UseTree::Name(name) => self.use_leaf(&name.ident, prefix, global),
            syn::UseTree::Rename(rename) => self.use_leaf(&rename.ident, prefix, global),
            syn::UseTree::Glob(glob) => {
                let line = glob.star_token.span.start().line;
                self.push(prefix.clone(), line, global);
            }
            syn::UseTree::Group(group) => {
                for item in &group.items {
                    self.use_tree(item, prefix, global);
                }
            }
        }
    }

    fn use_leaf(&mut self, ident: &syn::Ident, prefix: &[String], global: bool) {
        let mut segments = prefix.to_vec();
        // `use a::{self}` imports `a` itself.
        if ident != "self" || segments.is_empty() {
            segments.push(ident.to_string());
        }
        self.push(segments, ident.span().start().line, global);
    }

    /// Macro arguments are not parsed, so path-like token runs are read straight from them.
    fn scan_tokens(&mut self, tokens: TokenStream) {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        let mut i = 0;
        while i < trees.len() {
            if let TokenTree::Group(group) = &trees[i] {
                self.scan_tokens(group.stream());
                i += 1;
                continue;
            }
            let separator = is_path_separator(&trees, i);
            // After a name or `>` the separator continues a path (`a::<T>::b`): it starts none.
            let continues_path = i > 0 && ends_a_path_segment(&trees[i - 1]);
            let global = separator && !continues_path;
            let (segments, line, next) = read_path(&trees, if separator { i + 2 } else { i });
            if !continues_path && !segments.is_empty() && (segments.len() >= 2 || global) {
                self.push(segments, line, global);
            }
            i = next.max(i + 1);
        }
    }

    fn with_test_scope(&mut self, attrs: &[syn::Attribute], visit: impl FnOnce(&mut Self)) {
        let gated = is_test_gated(attrs);
        self.test_depth += u32::from(gated);
        visit(self);
        self.test_depth -= u32::from(gated);
    }
}

fn ends_a_path_segment(tree: &TokenTree) -> bool {
    match tree {
        TokenTree::Ident(_) => true,
        TokenTree::Punct(punct) => punct.as_char() == '>',
        _ => false,
    }
}

/// The run of `a::b::c` names starting at `start`: its segments, its line and the index after it.
fn read_path(trees: &[TokenTree], start: usize) -> (Vec<String>, usize, usize) {
    let mut next = start;
    let mut segments = Vec::new();
    let mut line = 0;
    while let Some(TokenTree::Ident(ident)) = trees.get(next) {
        if segments.is_empty() {
            line = ident.span().start().line;
        }
        segments.push(ident.to_string());
        let continues = is_path_separator(trees, next + 1)
            && matches!(trees.get(next + 3), Some(TokenTree::Ident(_)));
        if !continues {
            next += 1;
            break;
        }
        next += 3;
    }
    (segments, line, next)
}

fn is_path_separator(trees: &[TokenTree], index: usize) -> bool {
    matches!(
        (trees.get(index), trees.get(index + 1)),
        (Some(TokenTree::Punct(first)), Some(TokenTree::Punct(second)))
            if first.as_char() == ':' && first.spacing() == Spacing::Joint && second.as_char() == ':'
    )
}

/// `#[test]`, `#[tokio::test]`, `#[bench]` and `#[cfg(test)]`, including `cfg(all(test, ..))`.
fn is_test_gated(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        let path = attr.path();
        if path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "test" || segment.ident == "bench")
        {
            return true;
        }
        let syn::Meta::List(list) = &attr.meta else {
            return false;
        };
        if !path.is_ident("cfg") {
            return false;
        }
        let idents = flat_idents(list.tokens.clone());
        idents.iter().any(|ident| ident == "test") && !idents.iter().any(|ident| ident == "not")
    })
}

fn flat_idents(tokens: TokenStream) -> Vec<String> {
    let mut idents = Vec::new();
    for tree in tokens {
        match tree {
            TokenTree::Ident(ident) => idents.push(ident.to_string()),
            TokenTree::Group(group) => idents.extend(flat_idents(group.stream())),
            _ => {}
        }
    }
    idents
}

fn item_attrs(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Const(item) => &item.attrs,
        syn::Item::Enum(item) => &item.attrs,
        syn::Item::ExternCrate(item) => &item.attrs,
        syn::Item::Fn(item) => &item.attrs,
        syn::Item::Impl(item) => &item.attrs,
        syn::Item::Macro(item) => &item.attrs,
        syn::Item::Mod(item) => &item.attrs,
        syn::Item::Static(item) => &item.attrs,
        syn::Item::Struct(item) => &item.attrs,
        syn::Item::Trait(item) => &item.attrs,
        syn::Item::Type(item) => &item.attrs,
        syn::Item::Use(item) => &item.attrs,
        _ => &[],
    }
}

impl<'ast> Visit<'ast> for RefVisitor {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        self.with_test_scope(item_attrs(item), |visitor| {
            syn::visit::visit_item(visitor, item);
        });
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.with_test_scope(&item.attrs, |visitor| {
            syn::visit::visit_impl_item_fn(visitor, item);
        });
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        let name = item.ident.to_string();
        self.out.local_mods.insert(name.clone());
        if item.content.is_none() && self.test_depth > 0 {
            self.out.test_mods.push((self.inline.clone(), name.clone()));
        }
        self.inline.push(name);
        syn::visit::visit_item_mod(self, item);
        self.inline.pop();
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        for attr in &item.attrs {
            self.visit_attribute(attr);
        }
        self.use_tree(&item.tree, &mut Vec::new(), item.leading_colon.is_some());
    }

    fn visit_item_extern_crate(&mut self, item: &'ast syn::ItemExternCrate) {
        if item.ident != "self" {
            let line = item.ident.span().start().line;
            self.push(vec![item.ident.to_string()], line, true);
        }
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        let global = path.leading_colon.is_some();
        if (path.segments.len() >= 2 || global)
            && let Some(first) = path.segments.first()
        {
            let segments = path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect();
            self.push(segments, first.ident.span().start().line, global);
        }
        syn::visit::visit_path(self, path);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.visit_path(&mac.path);
        self.scan_tokens(mac.tokens.clone());
    }

    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        match &attr.meta {
            syn::Meta::List(list) => {
                self.visit_path(&list.path);
                self.scan_tokens(list.tokens.clone());
            }
            meta => syn::visit::visit_meta(self, meta),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(content: &str) -> Vec<String> {
        extract_references(content)
            .unwrap()
            .references
            .iter()
            .map(|reference| {
                let prefix = if reference.global { "::" } else { "" };
                format!("{prefix}{}", reference.segments.join("::"))
            })
            .collect()
    }

    #[test]
    fn flattens_use_trees_with_groups_globs_renames_and_self() {
        let found = paths(concat!(
            "use std::{fs, io::{self, Read as R}, collections::*};\n",
            "use ::serde::Serialize;\nuse tokio;\nextern crate alloc;\n",
        ));
        assert_eq!(
            found,
            [
                "std::fs",
                "std::io",
                "std::io::Read",
                "std::collections",
                "::serde::Serialize",
                "tokio",
                "::alloc"
            ]
        );
    }

    #[test]
    fn records_qualified_paths_in_code_types_and_attributes_with_lines() {
        let refs = extract_references(concat!(
            "#[derive(serde::Serialize)]\n",
            "struct S { field: crate::domain::Id }\n",
            "#[tokio::main]\n",
            "fn f(x: Local) -> std::io::Result<()> {\n",
            "    let v = Vec::new();\n",
            "    super::adapters::run(x)\n",
            "}\n",
        ))
        .unwrap();
        let found: Vec<(String, u32)> = refs
            .references
            .iter()
            .map(|reference| (reference.segments.join("::"), reference.line))
            .collect();
        assert_eq!(
            found,
            [
                ("serde::Serialize".to_string(), 1),
                ("crate::domain::Id".to_string(), 2),
                ("tokio::main".to_string(), 3),
                ("std::io::Result".to_string(), 4),
                ("Vec::new".to_string(), 5),
                ("super::adapters::run".to_string(), 6),
            ]
        );
    }

    #[test]
    fn reads_paths_inside_macro_arguments() {
        let found = paths(concat!(
            "fn f() {\n",
            "    println!(\"{}\", crate::infra::now());\n",
            "    let _ = vec![::chrono::Utc::now(), a::<T>::b];\n",
            "    serde_json::json!({ \"key\": value, \"k\": [other::thing] });\n",
            "}\n",
        ));
        assert_eq!(
            found,
            [
                "crate::infra::now",
                "::chrono::Utc::now",
                "serde_json::json",
                "other::thing"
            ]
        );
    }

    #[test]
    fn marks_test_code_and_tracks_inline_and_test_modules() {
        let refs = extract_references(concat!(
            "use a::b;\n",
            "#[cfg(test)]\nmod tests {\n    use c::d;\n    mod deep { use e::f; }\n}\n",
            "#[cfg(all(test, feature = \"x\"))]\nmod file_tests;\n",
            "#[cfg(not(test))]\nuse g::h;\n",
            "#[test]\nfn check() { i::j(); }\n",
            "mod plain;\n",
        ))
        .unwrap();
        let flagged: Vec<(String, bool, Vec<String>)> = refs
            .references
            .iter()
            .map(|reference| {
                (
                    reference.segments.join("::"),
                    reference.in_test,
                    reference.inline_mods.clone(),
                )
            })
            .collect();
        assert_eq!(
            flagged,
            [
                ("a::b".to_string(), false, vec![]),
                ("c::d".to_string(), true, vec!["tests".to_string()]),
                (
                    "e::f".to_string(),
                    true,
                    vec!["tests".to_string(), "deep".to_string()]
                ),
                ("g::h".to_string(), false, vec![]),
                ("i::j".to_string(), true, vec![]),
            ]
        );
        assert_eq!(refs.test_mods, [(vec![], "file_tests".to_string())]);
        assert!(refs.local_mods.contains("plain") && refs.local_mods.contains("deep"));
    }

    #[test]
    fn unparsable_source_yields_none() {
        assert!(extract_references("fn broken( {").is_none());
    }
}
