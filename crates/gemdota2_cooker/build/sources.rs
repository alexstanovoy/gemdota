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
    /// Its name, version, origin and what it asks of its own dependencies.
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
    let mut built: Vec<Package> = found.into_iter().map(|id| package(packages[id])).collect();
    built.sort_by(|a, b| a.identity.cmp(&b.identity));
    Ok(built)
}

fn package(package: &Value) -> Package {
    let text = |key: &str| package[key].as_str().unwrap_or_default();
    let mut identity = format!("{} {} {}", text("name"), text("version"), text("source"));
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
    let mut left = parts.clone();
    while let Some(path) = left.pop() {
        if path.is_dir() {
            for entry in fs::read_dir(&path)? {
                left.push(entry?.path());
            }
        } else if path.extension().is_some_and(|end| end == "rs") {
            let text = fs::read_to_string(&path)?;
            let parsed = Code::read(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            tests.extend(parsed.test_files(&path));
            code.insert(path, parsed.text.into_bytes());
        } else {
            code.insert(path.clone(), fs::read(&path)?);
        }
    }
    for (path, bytes) in code {
        if !tests.contains(&path) {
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
    /// The modules `mod name;` that only tests compile.
    test_modules: Vec<String>,
}

impl Code {
    pub fn read(text: &str) -> Result<Self, proc_macro2::LexError> {
        let mut code = Self::default();
        code.add(text.parse()?);
        Ok(code)
    }

    fn add(&mut self, tokens: TokenStream) {
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        let mut at = 0;
        while let Some(token) = tokens.get(at) {
            if let Some((attribute, after)) = attribute(&tokens, at) {
                if attribute.starts_with("doc") {
                    at = after;
                    continue;
                }
                if attribute == "cfg (test)" {
                    at = self.skip_item(&tokens, after);
                    continue;
                }
            }
            match token {
                TokenTree::Group(group) => {
                    let (open, close) = match group.delimiter() {
                        Delimiter::Parenthesis => ("(", ")"),
                        Delimiter::Brace => ("{", "}"),
                        Delimiter::Bracket => ("[", "]"),
                        Delimiter::None => ("", ""),
                    };
                    self.text.push_str(open);
                    self.add(group.stream());
                    self.text.push_str(close);
                }
                other => self.text.push_str(&other.to_string()),
            }
            self.text.push(' ');
            at += 1;
        }
    }

    /// The end of the item at `start`. Where this takes less than the whole item, the rest counts as
    /// code: then a change of a test costs a cook, and no change of code is missed.
    fn skip_item(&mut self, tokens: &[TokenTree], start: usize) -> usize {
        let ends = |token: &TokenTree| match token {
            TokenTree::Group(group) => group.delimiter() == Delimiter::Brace,
            TokenTree::Punct(mark) => matches!(mark.as_char(), ';' | ','),
            _ => false,
        };
        let length = tokens[start..].iter().position(ends);
        let end = length.map_or(tokens.len(), |length| start + length + 1);
        if let [
            ..,
            TokenTree::Ident(word),
            TokenTree::Ident(name),
            TokenTree::Punct(_),
        ] = &tokens[start..end]
            && word == "mod"
        {
            self.test_modules.push(name.to_string());
        }
        end
    }

    /// The files of the test modules that the file at `path` declares.
    fn test_files(&self, path: &Path) -> Vec<PathBuf> {
        let stem = path.file_stem().and_then(|stem| stem.to_str());
        let directory = match stem {
            Some("mod" | "lib" | "main") => path.with_file_name(""),
            _ => path.with_extension(""),
        };
        let files = self.test_modules.iter();
        files
            .map(|name| directory.join(name).with_extension("rs"))
            .collect()
    }
}

/// The text of the attribute at `at`, `#[...]` or `#![...]`, and what follows it.
fn attribute(tokens: &[TokenTree], at: usize) -> Option<(String, usize)> {
    let is = |offset: usize, mark: char| matches!(tokens.get(at + offset), Some(TokenTree::Punct(p)) if p.as_char() == mark);
    let group = at + 1 + usize::from(is(1, '!'));
    match tokens.get(group) {
        Some(TokenTree::Group(inner)) if is(0, '#') && inner.delimiter() == Delimiter::Bracket => {
            Some((inner.stream().to_string(), group + 1))
        }
        _ => None,
    }
}
