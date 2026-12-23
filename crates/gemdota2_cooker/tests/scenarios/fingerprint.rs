//! What the key of a cached pack notices.
#[path = "../../build/sources.rs"]
mod sources;

use gemdota2_scratch::Scratch;
use sources::{Code, built_on, hash_package};
use std::fs;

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
fn a_directory_counts_by_its_code_and_data_but_not_by_the_files_of_its_tests() {
    let crate_root = Scratch::new("fingerprint");
    let write = |name: &str, text: &str| {
        let path = crate_root.join(name);
        fs::create_dir_all(path.parent().expect("a directory")).expect("make it");
        fs::write(path, text).expect("write a source");
    };
    let digest = || {
        let mut hash = blake3::Hasher::new();
        hash_package(&mut hash, crate_root.path()).expect("hash it");
        hash.finalize()
    };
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
    let metadata = |version: &str, unrelated: &str| {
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
                { "id": "cooker", "deps": [needs("codec", serde_json::Value::Null), needs("checker", "dev".into())] },
                { "id": "codec", "deps": [] },
                { "id": "checker", "deps": [] },
                { "id": "window", "deps": [needs("codec", serde_json::Value::Null)] },
            ] },
        })
    };
    let built = |version, unrelated| -> Vec<(String, bool)> {
        let packages = built_on(&metadata(version, unrelated), "cooker").expect("resolved");
        packages
            .into_iter()
            .map(|package| (package.identity, package.root.is_some()))
            .collect()
    };
    assert_eq!(
        built("1.0.0", "3.0.0"),
        [
            ("codec 1.0.0 registry".to_owned(), false),
            ("cooker 0.1.0 \n\"codec\" false [\"fast\"]".to_owned(), true),
        ]
    );
    assert_eq!(built("1.0.0", "3.0.1"), built("1.0.0", "3.0.0"));
    assert_ne!(built("1.0.1", "3.0.0"), built("1.0.0", "3.0.0"));
}
