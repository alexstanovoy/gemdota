#![forbid(unsafe_code)]
//! What tests take of the machine they run on: directories to write to, and time.
//!
//! The directories lie on a disk, because `/tmp` is memory on many hosts, and are gone when the
//! test is done with them, whether it passes or panics.
//!
//! A process that is killed cannot clean up, so whoever makes the next directory removes those of
//! processes that are gone. `tools/browser.py` keeps to the same names and locks.
use std::{
    env,
    ffi::OsString,
    fs::{self, File, TryLockError},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::Duration,
};

const IN_MEMORY: [&str; 3] = ["tmpfs", "ramfs", "devtmpfs"];

/// How long a test waits for something that has to happen. A busy machine stalls any thread or
/// process for seconds, so no shorter wait may decide what a test finds: this one ends a deadlock.
#[must_use]
pub const fn hang_guard() -> Duration {
    Duration::from_secs(180)
}

/// An empty directory that is removed with everything in it on drop.
#[derive(Debug)]
pub struct Scratch {
    path: PathBuf,
    /// Locked for as long as this process lives, however it ends.
    _lease: File,
}

impl Scratch {
    /// A directory for one test in `target/scratch`.
    ///
    /// # Panics
    /// When it cannot be made: a test has nothing else to do then.
    #[must_use]
    pub fn new(purpose: &str) -> Self {
        root("scratch", None)
            .and_then(|root| Self::new_in(&root, purpose))
            .unwrap_or_else(|error| panic!("scratch directory for {purpose}: {error}"))
    }

    /// A directory in `root`, from which those of dead processes are removed first.
    pub fn new_in(root: &Path, purpose: &str) -> io::Result<Self> {
        static NUMBER: AtomicU64 = AtomicU64::new(1);
        fs::create_dir_all(root)?;
        sweep(root)?;
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!("{purpose}_pid_{}_{number}", process::id()));
        // An earlier process may have had this number.
        remove(&path)?;
        fs::create_dir(&path)?;
        let lease = File::open(&path)?;
        lease.lock()?;
        Ok(Self {
            path,
            _lease: lease,
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn join(&self, name: impl AsRef<Path>) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = remove(&self.path) {
            eprintln!("remove {}: {error}", self.path.display());
        }
    }
}

/// Where directories of one sort live: `named` if the user chose a place, or `sort` in the first of
/// these that is on a disk: the target directory, that of this checkout, the user's cache.
pub fn root(sort: &str, named: Option<OsString>) -> io::Result<PathBuf> {
    let set = |name| env::var_os(name).filter(|value| !value.is_empty());
    let places = match named {
        Some(place) => vec![PathBuf::from(place)],
        None => {
            let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2);
            let cache = set("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .or_else(|| set("HOME").map(|home| Path::new(&home).join(".cache")));
            [
                set("CARGO_TARGET_DIR").map(|target| Path::new(&target).join(sort)),
                checkout.map(|checkout| checkout.join("target").join(sort)),
                cache.map(|cache| cache.join("gemdota2").join(sort)),
            ]
            .into_iter()
            .flatten()
            .collect()
        }
    };
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    first_on_disk(&places, &mounts)
}

/// Makes the first of `places` that can be made and does not take memory.
fn first_on_disk(places: &[PathBuf], mounts: &str) -> io::Result<PathBuf> {
    let mut problems = Vec::new();
    for place in places {
        let made = fs::create_dir_all(place).and_then(|()| fs::canonicalize(place));
        match made {
            Ok(path) if IN_MEMORY.contains(&filesystem(&path, mounts)) => {
                // Harmless when it is not empty: then somebody else needs it.
                fs::remove_dir(&path).ok();
                problems.push(format!("{} is memory", place.display()));
            }
            Ok(path) => return Ok(path),
            Err(error) => problems.push(format!("{}: {error}", place.display())),
        }
    }
    Err(io::Error::other(format!(
        "no place on a disk: {}",
        problems.join(", ")
    )))
}

/// The type of the filesystem that has `path`, by the kernel's table of mounts, or nothing.
fn filesystem<'a>(path: &Path, mounts: &'a str) -> &'a str {
    let mounted = mounts.lines().filter_map(|line| {
        let (fields, of_filesystem) = line.split_once(" - ")?;
        let point = fields.split(' ').nth(4)?.replace("\\040", " ");
        path.starts_with(&point)
            .then(|| (point.len(), of_filesystem.split(' ').next()))
    });
    // The last of several mounts on one point is the one that is seen.
    let nearest = mounted.max_by_key(|(length, _)| *length);
    nearest.and_then(|(_, name)| name).unwrap_or("")
}

/// Remove the directories in `root` whose process is gone.
fn sweep(root: &Path) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        if is_abandoned(&path)
            && let Err(error) = remove(&path)
        {
            // It is only in the way of the disk, not of this test.
            eprintln!("remove {}: {error}", path.display());
        }
    }
    Ok(())
}

fn is_abandoned(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    let owner = name
        .and_then(|name| name.rsplit_once("_pid_"))
        .and_then(|(_, tail)| tail.split_once('_'))
        .and_then(|(owner, _)| owner.parse::<u32>().ok());
    let Some(owner) = owner else {
        return false;
    };
    // A process in another container has a number that says nothing here, but it holds its lease.
    !Path::new("/proc").join(owner.to_string()).exists()
        && File::open(path)
            .is_ok_and(|lease| !matches!(lease.try_lock(), Err(TryLockError::WouldBlock)))
}

fn remove(path: &Path) -> io::Result<()> {
    const MOST_TRIES: usize = 10_000;
    let mut tried = 0;
    loop {
        tried += 1;
        match fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            // A process that was just killed finishes its last write.
            Err(error) if error.kind() == ErrorKind::DirectoryNotEmpty && tried < MOST_TRIES => {
                thread::yield_now();
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic;

    /// No process has this number: Linux gives out none above 2^22.
    const NOBODY: u32 = u32::MAX;

    #[test]
    fn a_directory_is_gone_with_its_files_when_its_test_ends_or_panics() {
        let scratch = Scratch::new("ends");
        let path = scratch.path().to_owned();
        fs::write(scratch.join("file"), b"data").expect("write into it");
        drop(scratch);
        assert!(!path.exists());

        let mut path = PathBuf::new();
        let panicked = panic::catch_unwind(panic::AssertUnwindSafe(|| {
            let scratch = Scratch::new("panics");
            path = scratch.path().to_owned();
            fs::write(scratch.join("file"), b"data").expect("write into it");
            panic::resume_unwind(Box::new("a failed assertion"));
        }));
        assert!(panicked.is_err());
        assert!(!path.as_os_str().is_empty());
        assert!(!path.exists());
    }

    #[test]
    fn a_directory_goes_even_while_a_dying_process_still_writes_to_it() {
        let scratch = Scratch::new("written");
        let path = scratch.path().to_owned();
        thread::scope(|scope| {
            // It ends with its files, or when there is no directory left to write to.
            let write = |number: u32| File::create(path.join(number.to_string()));
            scope.spawn(move || (0..500).map(write).take_while(Result::is_ok).count());
            drop(scratch);
        });
        assert!(!path.exists());
    }

    #[test]
    fn only_directories_of_dead_processes_that_nobody_holds_are_swept() {
        let root = Scratch::new("sweeps");
        let make = |name: String| {
            let path = root.join(name);
            fs::create_dir_all(path.join("Default")).expect("make a directory");
            path
        };
        let dead = make(format!("web_pid_{NOBODY}_1"));
        let held = make(format!("web_pid_{NOBODY}_2"));
        let alive = make(format!("web_pid_{}_9000", process::id()));
        let unrelated = make("somebody_else".to_owned());
        let lease = File::open(&held).expect("open the held one");
        lease.lock().expect("hold it");

        let made = Scratch::new_in(root.path(), "web").expect("make one more");

        assert!(!dead.exists());
        assert!(held.exists(), "a process in another container uses it");
        assert!(alive.exists());
        assert!(unrelated.exists());
        assert!(made.path().exists());
        drop(lease);
        sweep(root.path()).expect("sweep again");
        assert!(!held.exists());
    }

    #[test]
    fn a_place_in_memory_is_passed_over_and_refused_when_there_is_no_other() {
        let root = Scratch::new("places");
        let [memory, disk] = ["memory", "disk"].map(|name| root.join(name));
        let above = root.path().display().to_string();
        let mounts = format!(
            "1 0 8:1 / / rw - ext4 /dev/sda rw\n2 1 0:9 / {above}/memory rw shared:7 - tmpfs tmpfs rw\n"
        );
        let first = first_on_disk(&[memory.clone(), disk.clone()], &mounts);
        assert_eq!(first.expect("the disk"), disk);
        let refused = first_on_disk(std::slice::from_ref(&memory), &mounts);
        assert_eq!(
            refused.expect_err("memory only").to_string(),
            format!("no place on a disk: {} is memory", memory.display())
        );
    }

    #[test]
    fn the_nearest_mount_decides_and_the_last_of_two_on_one_point() {
        let mounts = "1 0 8:1 / / rw - ext4 a rw\n2 1 0:5 / /tmp rw - tmpfs b rw\n\
                      3 2 8:2 / /tmp/my\\040disk rw - xfs c rw\n4 3 0:6 / /tmp/my\\040disk rw - ramfs d rw\n";
        let of = |path: &str| filesystem(Path::new(path), mounts);
        assert_eq!(of("/srv/me"), "ext4");
        assert_eq!(of("/tmp/x"), "tmpfs");
        assert_eq!(of("/tmpfiles"), "ext4");
        assert_eq!(of("/tmp/my disk/x"), "ramfs");
    }
}
