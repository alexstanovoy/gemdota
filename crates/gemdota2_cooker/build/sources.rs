//! What in the source of a crate can change what it does.
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fs,
    path::{Path, PathBuf},
};

/// A package that a build links, as cargo resolved it.
pub struct Package {
    /// Its name, version, origin, features and what it asks of its own dependencies.
    pub identity: String,
    /// The directory of a package that has no version of its own: one given by a path.
    pub root: Option<PathBuf>,
}

/// `name` and all that it builds on at run time, by what `cargo metadata` says.
pub fn built_on(metadata: &Value, name: &str) -> Result<Vec<Package>, Box<dyn Error>> {
    let by_id = |list: &'static str| -> Result<BTreeMap<&str, &Value>, Box<dyn Error>> {
        let rows = metadata.pointer(list).and_then(Value::as_array);
        let rows = rows.ok_or_else(|| format!("cargo metadata without {list}"))?;
        let ids = rows
            .iter()
            .filter_map(|row| Some((row["id"].as_str()?, row)));
        Ok(ids.collect())
    };
    let packages = by_id("/packages")?;
    let nodes = by_id("/resolve/nodes")?;
    let first = packages.iter().find(|(_, package)| package["name"] == name);
    let mut left = vec![*first.ok_or_else(|| format!("no package {name}"))?.0];
    let mut found = BTreeSet::new();
    while let Some(id) = left.pop() {
        if !found.insert(id) {
            continue;
        }
        for needed in nodes[id]["deps"].as_array().into_iter().flatten() {
            let mut kinds = needed["dep_kinds"].as_array().into_iter().flatten();
            if kinds.any(|kind| kind["kind"].is_null()) {
                left.extend(needed["pkg"].as_str());
            }
        }
    }
    let built = found.into_iter();
    let mut built: Vec<Package> = built.map(|id| package(packages[id], nodes[id])).collect();
    built.sort_by(|a, b| a.identity.cmp(&b.identity));
    Ok(built)
}

fn package(package: &Value, node: &Value) -> Package {
    let text = |key: &str| package[key].as_str().unwrap_or_default();
    let [name, version, source] = ["name", "version", "source"].map(text);
    let mut identity = format!("{name} {version} {source} {}", node["features"]);
    let from_path = package["source"].is_null();
    if from_path {
        let needs = package["dependencies"].as_array().into_iter().flatten();
        for need in needs.filter(|need| need["kind"].is_null()) {
            let [name, defaults, features] =
                ["name", "uses_default_features", "features"].map(|key| &need[key]);
            identity.push_str(&format!("\n{name} {defaults} {features}"));
        }
    }
    let manifest = Path::new(text("manifest_path"));
    Package {
        identity,
        root: manifest.parent().filter(|_| from_path).map(Path::to_owned),
    }
}

/// Directories of a package with what is compiled into it. Rust beside them is its build script.
const COMPILED: [&str; 4] = ["build", "data", "registry", "src"];

/// Hash the files that the package in `root` is made of by their relative names: Rust by its code,
/// others by their bytes. Returns the places that were read.
pub fn hash_package(
    hash: &mut blake3::Hasher,
    root: &Path,
) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let mut parts = Vec::new();
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        let compiled = COMPILED.iter().any(|name| path.ends_with(name));
        if compiled || path.extension().is_some_and(|end| end == "rs") {
            parts.push(path);
        }
    }
    let mut code = BTreeMap::new();
    let mut tests = BTreeSet::new();
    let mut others = BTreeSet::new();
    let mut left = parts.clone();
    while let Some(path) = left.pop() {
        if path.is_dir() {
            for entry in fs::read_dir(&path)? {
                left.push(entry?.path());
            }
        } else if path.extension().is_some_and(|end| end == "rs") {
            let text = fs::read_to_string(&path)?;
            let parsed = Code::read(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            for (modules, files) in [
                (&parsed.test_modules, &mut tests),
                (&parsed.modules, &mut others),
            ] {
                let named = modules.iter().flat_map(|module| module.files(&path));
                files.extend(named.filter_map(|file| file.canonicalize().ok()));
            }
            code.insert(path, parsed.text.into_bytes());
        } else {
            code.insert(path.clone(), fs::read(&path)?);
        }
    }
    for (path, bytes) in code {
        let file = path.canonicalize()?;
        if !tests.contains(&file) || others.contains(&file) {
            let name = path.strip_prefix(root)?.to_str().ok_or("file name")?;
            hash.update(name.as_bytes()).update(&[0]);
            hash.update(blake3::hash(&bytes).as_bytes());
        }
    }
    Ok(parts)
}

/// The tokens of a Rust file without comments, documentation and what only tests compile.
#[derive(Default)]
pub struct Code {
    pub text: String,
    /// The modules in files of their own that only tests compile, and all others.
    test_modules: Vec<Module>,
    modules: Vec<Module>,
}

impl Code {
    pub fn read(text: &str) -> Result<Self, proc_macro2::LexError> {
        let mut code = Self::default();
        code.add(text.parse()?, true);
        Ok(code)
    }

    /// Adds the items of a file, or whatever else is between two brackets. A module that is declared
    /// deeper in a file counts as code: only its own place in the crate would tell where its file is.
    fn add(&mut self, tokens: TokenStream, is_file: bool) {
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        let mut left = tokens.as_slice();
        while !left.is_empty() {
            let (attributes, rest) = leading_attributes(left);
            let (item, after) = rest.split_at(item_length(rest));
            left = after;
            let of_tests = |inner| {
                let mut found = attributes.iter().filter(|found| found.is_inner == inner);
                found.any(|found| found.text == "cfg (test)")
            };
            if of_tests(true) {
                return; // all that these brackets enclose
            }
            let module = is_file.then(|| Module::declared_by(item, &attributes));
            let module = module.flatten();
            let is_test = of_tests(false);
            for attribute in &attributes {
                if !attribute.text.starts_with("doc") && (attribute.is_inner || !is_test) {
                    let mark = if attribute.is_inner { "#!" } else { "#" };
                    self.text.push_str(&format!("{mark}[{}] ", attribute.text));
                }
            }
            if is_test {
                self.test_modules.extend(module);
                continue;
            }
            self.modules.extend(module);
            for token in item {
                self.add_token(token);
            }
        }
    }

    fn add_token(&mut self, token: &TokenTree) {
        if let TokenTree::Group(group) = token {
            let (open, close) = match group.delimiter() {
                Delimiter::Parenthesis => ("(", ")"),
                Delimiter::Brace => ("{", "}"),
                Delimiter::Bracket => ("[", "]"),
                Delimiter::None => ("", ""),
            };
            self.text.push_str(open);
            self.add(group.stream(), false);
            self.text.push_str(close);
        } else {
            self.text.push_str(&token.to_string());
        }
        self.text.push(' ');
    }
}

/// How many of the tokens the first item takes. Where this is less than the whole item, the rest
/// counts as code: then a change of a test costs a cook, and no change of code is missed.
fn item_length(tokens: &[TokenTree]) -> usize {
    let ends = |token: &TokenTree| match token {
        TokenTree::Group(group) => group.delimiter() == Delimiter::Brace,
        TokenTree::Punct(mark) => matches!(mark.as_char(), ';' | ','),
        _ => false,
    };
    let last = tokens.iter().position(ends);
    last.map_or(tokens.len(), |last| last + 1)
}

/// `mod name;`, whose items are in another file.
struct Module {
    name: String,
    /// What `#[path = "..."]` says.
    path: Option<String>,
}

impl Module {
    fn declared_by(item: &[TokenTree], attributes: &[Attribute]) -> Option<Self> {
        let [
            ..,
            TokenTree::Ident(word),
            TokenTree::Ident(name),
            TokenTree::Punct(end),
        ] = item
        else {
            return None;
        };
        let path = |attribute: &Attribute| {
            let quoted = attribute.text.strip_prefix("path = \"")?;
            Some(quoted.strip_suffix('"')?.to_owned())
        };
        (word == "mod" && end.as_char() == ';').then(|| Self {
            name: name.to_string(),
            path: attributes.iter().find_map(path),
        })
    }

    /// Where its file may be if the file at `parent` declares it.
    fn files(&self, parent: &Path) -> Vec<PathBuf> {
        let beside = parent.with_file_name("");
        if let Some(path) = &self.path {
            return vec![beside.join(path)];
        }
        let directory = match parent.file_stem().and_then(|stem| stem.to_str()) {
            Some("mod" | "lib" | "main") => beside,
            _ => parent.with_extension(""),
        };
        let own = directory.join(&self.name);
        vec![own.with_extension("rs"), own.join("mod.rs")]
    }
}

struct Attribute {
    text: String,
    is_inner: bool,
}

/// The attributes `#[...]` and `#![...]` that `tokens` begin with, and what follows them.
fn leading_attributes(tokens: &[TokenTree]) -> (Vec<Attribute>, &[TokenTree]) {
    let is = |token: &TokenTree, mark: char| matches!(token, TokenTree::Punct(found) if found.as_char() == mark);
    let mut attributes = Vec::new();
    let mut left = tokens;
    loop {
        let (is_inner, group, rest) = match left {
            [hash, TokenTree::Group(group), rest @ ..] if is(hash, '#') => (false, group, rest),
            [hash, inner, TokenTree::Group(group), rest @ ..]
                if is(hash, '#') && is(inner, '!') =>
            {
                (true, group, rest)
            }
            _ => return (attributes, left),
        };
        attributes.push(Attribute {
            text: group.stream().to_string(),
            is_inner,
        });
        left = rest;
    }
}
