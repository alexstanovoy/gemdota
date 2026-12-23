//! What the key of a cached pack notices.
#[path = "../../build/sources.rs"]
mod sources;

use gemdota2_scratch::Scratch;
use sources::{Code, built_on, hash_package};
use std::{fs, path::Path};

const CODE: &str = "pub fn half(x: u32) -> u32 { x / 2 }";

fn text(code: &str) -> String {
    Code::read(code).expect("valid Rust").text
}

#[test]
fn comments_layout_and_tests_do_not_count_as_code() {
    let same = [
        "// Halves.\npub fn half(x: u32) -> u32 {\n    x / 2 /* rounds down */\n}\n",
        "//! Numbers.\n#![doc = \"More.\"]\n/// Halves.\npub fn half(/** any */ x: u32) -> u32 { x / 2 }",
        "#[cfg(test)]\nuse std::fmt;\npub fn half(x: u32) -> u32 { x / 2 }\n#[cfg(test)]\nmod tests { #[test] fn it() { assert_eq!(super::half(4), 2); } }",
        "pub fn half(x: u32) -> u32 { x / 2 }\n#[cfg(test)]\npub(crate) mod tests;",
        "pub fn half(x: u32) -> u32 { x / 2 }\n/// Checks.\n#[rustfmt::skip]\n#[cfg(test)]\n#[path = \"a.rs\"]\nmod tests;",
    ];
    for other in same {
        assert_eq!(text(other).replace("; ", ""), text(CODE), "{other}");
    }
}

#[test]
fn every_change_of_code_counts() {
    let changed = [
        "pub fn half(x: u32) -> u32 { x / 3 }",
        "pub fn half(x: u32) -> u32 { (x / 2) }",
        "pub fn half(x: u32) -> u32 { x / 2 }\npub const TEXT: &str = \"// no comment\";",
        "#[cfg(not(test))]\nmod more {}\npub fn half(x: u32) -> u32 { x / 2 }",
        "#[inline]\npub fn half(x: u32) -> u32 { x / 2 }",
        "#[cfg(test)]\nconst A: [u8; 2] = [0, 1];\npub fn half(x: u32) -> u32 { x / 4 }",
        "#![recursion_limit = \"9\"]\n#[cfg(test)]\nmod tests;\npub fn half(x: u32) -> u32 { x / 2 }",
        "#![cfg(test)]\npub fn half(x: u32) -> u32 { x / 2 }",
    ];
    for other in changed {
        assert_ne!(text(other), text(CODE), "{other}");
    }
    assert_ne!(
        text("pub const TEXT: &str = \"// a\";"),
        text("pub const TEXT: &str = \"// b\";")
    );
}

#[test]
fn a_file_that_only_tests_compile_has_no_code() {
    assert_eq!(
        text("//! Checks.\n#![cfg(test)]\nuse super::*;\nfn it() {}"),
        ""
    );
}

/// A crate of files that a test writes.
struct Crate(Scratch);

impl Crate {
    fn write(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().expect("a directory")).expect("make it");
        fs::write(path, text).expect("write a source");
    }

    fn digest(&self) -> blake3::Hash {
        let mut hash = blake3::Hasher::new();
        hash_package(&mut hash, self.0.path()).expect("hash it");
        hash.finalize()
    }
}

#[test]
fn the_file_of_a_test_module_does_not_count_wherever_its_path_leads() {
    let files = Crate(Scratch::new("fingerprint_paths"));
    let declared = "#[cfg(test)]\n#[path = \"cache_tests.rs\"]\nmod tests;\n\
                    #[path = \"checks/more.rs\"]\n#[cfg(test)]\npub(crate) mod more;\n\
                    #[cfg(test)]\nmod large;";
    files.write("src/cache.rs", declared);
    let of_tests = ["cache_tests.rs", "checks/more.rs", "cache/large/mod.rs"];
    // One that has the name of the module, but is not where the path leads.
    let of_code = ["cache/tests.rs", "tests.rs"];
    for name in of_tests.into_iter().chain(of_code) {
        files.write(&format!("src/{name}"), CODE);
    }
    let before = files.digest();
    for name in of_tests {
        files.write(&format!("src/{name}"), "#[test] fn another() {}");
        assert_eq!(files.digest(), before, "{name}");
    }
    for name in of_code {
        let before = files.digest();
        files.write(&format!("src/{name}"), "pub fn other() {}");
        assert_ne!(files.digest(), before, "{name}");
    }
}

#[test]
fn a_file_that_code_compiles_too_counts_whatever_the_tests_do_with_it() {
    for (name, declared) in [
        (
            "shared",
            "mod shared;\n#[cfg(test)]\n#[path = \"shared.rs\"]\nmod tests;",
        ),
        (
            "deeper",
            "mod inner { #[cfg(test)] mod deeper; }\nmod deeper;",
        ),
        ("nested", "mod inner { #[cfg(test)] mod nested; }"),
    ] {
        let files = Crate(Scratch::new("fingerprint_shared"));
        files.write("src/lib.rs", declared);
        files.write(&format!("src/{name}.rs"), CODE);
        let before = files.digest();
        files.write(&format!("src/{name}.rs"), "pub fn other() {}");
        assert_ne!(files.digest(), before, "{name}");
    }
}

/// The cache of packs has the largest tests of this crate, and an edit there cooked every pack anew.
#[test]
fn the_tests_of_the_pack_cache_do_not_count() {
    let own = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = Crate(Scratch::new("fingerprint_own"));
    for name in ["pack_cache.rs", "pack_cache_tests.rs"] {
        let text = fs::read_to_string(own.join(name)).expect("read it");
        files.write(&format!("src/{name}"), &text);
    }
    let before = files.digest();
    files.write("src/pack_cache_tests.rs", "#[test] fn another() {}");
    assert_eq!(files.digest(), before);
}

#[test]
fn a_directory_counts_by_its_code_and_data_but_not_by_the_files_of_its_tests() {
    let files = Crate(Scratch::new("fingerprint"));
    let write = |name: &str, text: &str| files.write(name, text);
    let digest = || files.digest();
    write("src/lib.rs", "mod pack;\n#[cfg(test)]\nmod tests;");
    write("src/tests.rs", "#[test] fn one() {}");
    write("src/pack/mod.rs", "#[cfg(test)]\nmod tests;\nmod table;");
    write("src/pack/tests.rs", "#[test] fn two() {}");
    write("src/pack/table.rs", CODE);
    write("data/table.tsv", "a\tb\n");
    write("tests/more.rs", "#[test] fn three() {}");
    let before = digest();

    write("src/tests.rs", "#[test] fn other() {}");
    write("src/pack/tests.rs", "#[test] fn another() {}");
    write("src/pack/table.rs", &format!("// Why.\n{CODE}"));
    assert_eq!(digest(), before);

    write("tests/more.rs", "#[test] fn more() {}");
    write("README.md", "Text.");
    assert_eq!(digest(), before);

    write("data/table.tsv", "a\tc\n");
    let with_data = digest();
    assert_ne!(with_data, before);
    write("src/pack/table.rs", "pub fn half(x: u32) -> u32 { x >> 1 }");
    assert_ne!(digest(), with_data);
}

#[test]
fn only_packages_that_the_cooker_links_count() {
    let metadata = |version: &str, unrelated: &str, features: &[&str]| {
        let package = |name: &str, version: &str, source: serde_json::Value| {
            serde_json::json!({
                "id": name, "name": name, "version": version, "source": source,
                "manifest_path": format!("/lane/{name}/Cargo.toml"),
                "dependencies": [{
                    "name": "codec", "kind": null, "uses_default_features": false, "features": ["fast"],
                }],
            })
        };
        let needs = |name: &str, kind: serde_json::Value| serde_json::json!({ "pkg": name, "dep_kinds": [{ "kind": kind }] });
        let registry = || "registry".into();
        serde_json::json!({
            "packages": [
                package("cooker", "0.1.0", serde_json::Value::Null),
                package("codec", version, registry()),
                package("checker", unrelated, registry()),
                package("window", unrelated, registry()),
            ],
            "resolve": { "nodes": [
                { "id": "cooker", "features": ["default"], "deps": [needs("codec", serde_json::Value::Null), needs("checker", "dev".into())] },
                { "id": "codec", "features": features, "deps": [] },
                { "id": "checker", "features": [], "deps": [] },
                { "id": "window", "features": [], "deps": [needs("codec", serde_json::Value::Null)] },
            ] },
        })
    };
    let built = |version, unrelated, features| -> Vec<(String, bool)> {
        let metadata = metadata(version, unrelated, features);
        let packages = built_on(&metadata, "cooker").expect("resolved");
        packages
            .into_iter()
            .map(|package| (package.identity, package.root.is_some()))
            .collect()
    };
    assert_eq!(
        built("1.0.0", "3.0.0", &["fast"]),
        [
            ("codec 1.0.0 registry [\"fast\"]".to_owned(), false),
            (
                "cooker 0.1.0  [\"default\"]\n\"codec\" false [\"fast\"]".to_owned(),
                true
            ),
        ]
    );
    let before = built("1.0.0", "3.0.0", &["fast"]);
    assert_eq!(built("1.0.0", "3.0.1", &["fast"]), before);
    assert_ne!(built("1.0.1", "3.0.0", &["fast"]), before);
    assert_ne!(
        built("1.0.0", "3.0.0", &["fast", "small"]),
        before,
        "the whole workspace asks for the features, and its manifest may be all that changed"
    );
}
