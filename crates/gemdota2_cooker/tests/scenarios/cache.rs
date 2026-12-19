use gemdota2_cooker::install_digest;
use std::fs;
use std::path::PathBuf;

struct Scratch(PathBuf);
impl Scratch {
    fn new(case: &str) -> Self {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("cooker-{case}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn full_digest_covers_nested_payloads_and_is_independent_of_install_location() {
    let a = Scratch::new("a");
    let b = Scratch::new("b");
    for root in [&a.0, &b.0] {
        fs::write(root.join("steam.inf"), "ClientVersion=6997").unwrap();
        fs::create_dir(root.join("maps")).unwrap();
        fs::write(root.join("maps/test.vpk"), [1, 2, 3]).unwrap();
    }
    let expected = install_digest(&a.0).unwrap();
    assert_eq!(expected, install_digest(&b.0).unwrap());
    fs::write(b.0.join("maps/test.vpk"), [1, 2, 4]).unwrap();
    assert_ne!(expected, install_digest(&b.0).unwrap());
}
