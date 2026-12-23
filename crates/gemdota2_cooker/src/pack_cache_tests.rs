use super::*;
use gemdota2_scratch::Scratch;
use std::{cell::Cell, time::UNIX_EPOCH};

const HOUR: Duration = Duration::from_secs(60 * 60);
const ANY: Limits = Limits {
    packs: usize::MAX,
    bytes: u64::MAX,
    spared: Duration::ZERO,
};

/// Stands in for a cook.
fn fill(stage: &Path) -> Result<()> {
    Ok(fs::write(stage.join("ok.bin"), b"valid")?)
}

fn is_filled(directory: &Path) -> bool {
    directory.join(READY).is_file() && directory.join("ok.bin").is_file()
}

/// Packs of 1000 bytes, `a` the oldest, each used an hour after the last.
fn cache_of(purpose: &str, names: &str, limits: Limits) -> (Scratch, PackCache) {
    let root = Scratch::new(purpose);
    for (hours, name) in (0..).zip(names.chars()) {
        let pack = root.join(name.to_string());
        fs::create_dir_all(pack.join("blobs")).expect("make a pack");
        fs::write(pack.join("blobs/data"), [0; 1000]).expect("fill it");
        let ready = File::create(pack.join(READY)).expect("mark it");
        let used = UNIX_EPOCH + Duration::from_secs(1_700_000_000) + HOUR * hours;
        ready.set_modified(used).expect("date it");
    }
    let cache = PackCache::new(root.path(), limits);
    (root, cache)
}

fn packs_in(root: &Scratch) -> String {
    let entries = fs::read_dir(root.path()).expect("read the cache");
    let paths = entries.map(|entry| entry.expect("an entry").path());
    let packs = paths.filter(|path| path.is_dir());
    let mut names: Vec<String> = packs
        .map(|path| {
            path.file_name()
                .expect("a name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names.concat()
}

#[test]
fn the_longest_unused_packs_beyond_the_count_go() {
    let limits = Limits { packs: 2, ..ANY };
    let (root, cache) = cache_of("evict_count", "abcde", limits);
    let gone = cache.evict().expect("evict");
    assert_eq!(packs_in(&root), "de");
    let pack = |key: &str| Evicted {
        key: key.to_owned(),
        bytes: 1000,
    };
    assert_eq!(gone, [pack("a"), pack("b"), pack("c")]);
}

#[test]
fn the_longest_unused_packs_beyond_the_size_go() {
    let limits = Limits { bytes: 2500, ..ANY };
    let (root, cache) = cache_of("evict_size", "abcd", limits);
    cache.evict().expect("evict");
    assert_eq!(packs_in(&root), "cd");
}

#[test]
fn a_rehearsal_names_the_same_packs_and_removes_none() {
    let limits = Limits { packs: 1, ..ANY };
    let (root, cache) = cache_of("evict_rehearsal", "abc", limits);
    let named = cache.rehearse().expect("rehearse");
    assert_eq!(packs_in(&root), "abc");
    assert_eq!(cache.evict().expect("evict"), named);
}

#[test]
fn a_pack_that_somebody_uses_stays_and_the_next_one_goes() {
    let limits = Limits { packs: 2, ..ANY };
    let (root, cache) = cache_of("evict_used", "abcd", limits);
    let user = PackCache::new(root.path(), ANY);
    let lease = user.lock_within("a", LockMode::Shared, Duration::ZERO);
    let lease = lease.expect("use the oldest");
    cache.evict().expect("evict");
    assert_eq!(packs_in(&root), "ad");
    drop(lease);
}

#[test]
fn a_pack_used_within_the_last_hour_stays_whatever_the_limits() {
    let limits = Limits {
        packs: 0,
        spared: HOUR,
        ..ANY
    };
    let (root, cache) = cache_of("evict_young", "ab", limits);
    let ready = File::create(root.join("b").join(READY)).expect("use one now");
    drop(ready);
    cache.evict().expect("evict");
    assert_eq!(packs_in(&root), "b");
}

#[test]
fn only_what_is_older_than_the_time_is_not_spared() {
    let used = UNIX_EPOCH + HOUR;
    let second = Duration::from_secs(1);
    assert!(is_spared(used, used + HOUR - second, HOUR));
    assert!(!is_spared(used, used + HOUR, HOUR));
    assert!(is_spared(used, used - second, HOUR), "a date in the future");
}

#[test]
fn a_new_pack_makes_room_for_itself_and_is_used_until_the_process_ends() {
    let limits = Limits { packs: 2, ..ANY };
    let (root, cache) = cache_of("evict_new", "abc", limits);
    let made = cache.entry("n", is_filled, fill).expect("make one more");
    assert_eq!(made, root.join("n"));
    assert_eq!(packs_in(&root), "cn");
    let other = PackCache::new(root.path(), Limits { packs: 0, ..ANY });
    other.evict().expect("evict");
    assert_eq!(packs_in(&root), "n");
    cache.release("n");
}

#[test]
fn a_used_pack_becomes_the_most_recent() {
    let (root, cache) = cache_of("evict_recent", "ab", ANY);
    fs::write(root.join("a/ok.bin"), b"valid").expect("make it valid");
    cache.entry("a", is_filled, fill).expect("use the oldest");
    cache.release("a");
    let other = PackCache::new(root.path(), Limits { packs: 1, ..ANY });
    other.evict().expect("evict");
    assert_eq!(packs_in(&root), "a");
}

#[test]
fn leftovers_of_dead_processes_go_and_what_is_being_made_stays() {
    let root = Scratch::new("cache_leftovers");
    let cache = PackCache::new(root.path(), ANY);
    let leftovers = [
        ".tmp-dead-99999-1",
        ".corrupt-dead-99999-2",
        ".evict-dead-99999-3",
    ];
    let active = ".tmp-active-99999-4";
    for name in leftovers.into_iter().chain([active]) {
        fs::create_dir_all(root.join(name)).expect("make it");
    }
    let maker = cache.lock_within("active", LockMode::Exclusive, Duration::ZERO);
    let maker = maker.expect("make a pack");
    cache.sweep(None).expect("sweep");
    assert_eq!(packs_in(&root), active);
    drop(maker);
}

#[test]
fn a_corrupt_pack_is_made_again() {
    let root = Scratch::new("cache_corrupt");
    let cache = PackCache::new(root.path(), ANY);
    let corrupt = root.join("key");
    fs::create_dir_all(&corrupt).expect("make a pack");
    fs::write(corrupt.join(READY), b"").expect("mark it");
    fs::write(corrupt.join("half"), b"").expect("but do not fill it");
    let made = cache.entry("key", is_filled, fill).expect("recover");
    assert!(is_filled(&made));
    assert!(!made.join("half").exists());
    cache.release("key");
}

#[test]
fn a_cook_that_fails_leaves_no_pack_and_its_error() {
    let root = Scratch::new("cache_failure");
    let cache = PackCache::new(root.path(), ANY);
    let failed = cache.entry("key", is_filled, |_| Err(Error::Invalid("recipe")));
    assert_eq!(failed.expect_err("it fails").to_string(), "invalid recipe");
    let empty = cache.entry("key", is_filled, |_| Ok(()));
    assert_eq!(
        empty.expect_err("nothing was made").to_string(),
        "pack cache: what was made for key is no valid entry"
    );
    assert!(!root.join("key").exists());
}

#[test]
fn a_pack_evicted_between_its_publication_and_its_lease_is_made_once_more() {
    let root = Scratch::new("cache_handover");
    let cache = PackCache::new(root.path(), ANY);
    let entry = root.join("key");
    let publications = Cell::new(0_u32);
    let evicted = Cell::new(false);
    let leased = cache.entry(
        "key",
        |directory| {
            // The first look at the published entry stands in for another process that won the
            // exclusive lock in the handover window and evicted it.
            if directory == entry && directory.exists() && !evicted.replace(true) {
                fs::remove_dir_all(&entry).expect("evict it");
            }
            is_filled(directory)
        },
        |stage| {
            publications.set(publications.get() + 1);
            fill(stage)
        },
    );
    assert_eq!(leased.expect("a pack"), entry);
    assert_eq!(publications.get(), 2);
    assert!(is_filled(&entry));
    let taken = cache.lock_within("key", LockMode::Exclusive, Duration::ZERO);
    assert!(taken.is_err(), "it is leased");
    cache.release("key");
}

#[test]
fn a_wait_for_a_lock_ends_and_names_the_lock() {
    let root = Scratch::new("cache_lock");
    let cache = PackCache::new(root.path(), ANY);
    let holder = cache.lock_within("busy", LockMode::Exclusive, Duration::ZERO);
    let holder = holder.expect("take the lock");
    for (mode, name) in [
        (LockMode::Shared, "Shared"),
        (LockMode::Exclusive, "Exclusive"),
    ] {
        let refused = cache.lock_within("busy", mode, Duration::ZERO);
        let path = root.join("busy.lock");
        assert_eq!(
            refused.expect_err("it is held").to_string(),
            format!(
                "pack cache: timed out after 0s waiting for the {name} lock {}",
                path.display()
            )
        );
    }
    drop(holder);
    let free = cache.lock_within("busy", LockMode::Exclusive, Duration::ZERO);
    assert!(free.is_ok());
}

#[test]
fn a_directory_without_its_marker_or_manifest_is_no_pack() {
    let root = Scratch::new("cache_marker");
    fs::write(root.join("current.json"), b"{}").expect("write a stub");
    assert!(!is_ready_pack(root.path()), "it is not marked");
    fs::write(root.join(READY), b"").expect("mark it");
    assert!(!is_ready_pack(root.path()), "its manifest does not open");
}
