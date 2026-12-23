#![forbid(unsafe_code)]
//! What tests take of the machine they run on: directories to write to, and time.
//!
//! The directories lie on a disk, because `/tmp` is memory on many hosts, and are gone when the
//! test is done with them, whether it passes or panics.
//!
//! A process that is killed cannot clean up, so whoever makes the next directory removes those that
//! nobody holds any more. A directory is locked before it gets its name and until its process ends,
//! so the lock alone tells. Numbers of processes do not: they mean nothing in another container, and
//! are given out again. `tools/browser.py` keeps to the same names and locks.
use std::{
    env,
    ffi::OsString,
    fs::{self, File},
    io::{self, ErrorKind},
    os::unix::fs::MetadataExt,
    path::{self, Path, PathBuf},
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

    /// A directory in `root`, from which those that nobody holds are removed first.
    pub fn new_in(root: &Path, purpose: &str) -> io::Result<Self> {
        static NUMBER: AtomicU64 = AtomicU64::new(1);
        const MOST_TRIES: usize = 1000;
        fs::create_dir_all(root)?;
        sweep(root)?;
        let owner = format!("{purpose}_pid_{}", process::id());
        for _ in 0..MOST_TRIES {
            let number = NUMBER.fetch_add(1, Ordering::Relaxed);
            let hidden = root.join(format!(".{owner}_{number}"));
            match fs::create_dir(&hidden) {
                // A process with this number in another container is making one.
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                made => made?,
            }
            if let Some(made) = Self::hold(&hidden, |inode| root.join(format!("{owner}_{inode}")))?
            {
                return Ok(made);
            }
        }
        Err(io::Error::other(format!(
            "no directory for {purpose} in {} after {MOST_TRIES} tries",
            root.display()
        )))
    }

    /// Lock the directory at `hidden`, then give it its name. There is nothing to hold if somebody
    /// swept it before it was locked.
    fn hold(hidden: &Path, name: impl FnOnce(u64) -> PathBuf) -> io::Result<Option<Self>> {
        let there = |error: io::Error| match error.kind() {
            ErrorKind::NotFound => Ok(None),
            _ => Err(error),
        };
        let lease = match File::open(hidden) {
            Ok(lease) => lease,
            Err(error) => return there(error),
        };
        lease.lock()?;
        // No two directories of a disk have the same inode, whichever container made them.
        let path = name(lease.metadata()?.ino());
        match fs::rename(hidden, &path) {
            Ok(()) => Ok(Some(Self {
                path,
                _lease: lease,
            })),
            Err(error) => there(error),
        }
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
            let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let cache = set("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .or_else(|| set("HOME").map(|home| Path::new(&home).join(".cache")));
            [
                // Tests run in the directories of their crates, and cargo in that of the checkout.
                set("CARGO_TARGET_DIR").map(|target| checkout.join(target).join(sort)),
                Some(checkout.join("target").join(sort)),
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
        let settled = settled(place);
        if settled.is_ok_and(|path| IN_MEMORY.contains(&filesystem(&path, mounts))) {
            problems.push(format!("{} is memory", place.display()));
            continue;
        }
        match fs::create_dir_all(place).and_then(|()| fs::canonicalize(place)) {
            Ok(path) => return Ok(path),
            Err(error) => problems.push(format!("{}: {error}", place.display())),
        }
    }
    Err(io::Error::other(format!(
        "no place on a disk: {}",
        problems.join(", ")
    )))
}

/// Where `path` is or would be made, without links.
fn settled(path: &Path) -> io::Result<PathBuf> {
    let path = path::absolute(path)?;
    let mut above = path.ancestors();
    let found = above.find_map(|above| Some((above, fs::canonicalize(above).ok()?)));
    let (above, real) = found.ok_or(ErrorKind::NotFound)?;
    Ok(path
        .strip_prefix(above)
        .map_or(real.clone(), |rest| real.join(rest)))
}

/// The type of the filesystem that has `path`, by the kernel's table of mounts, or nothing.
fn filesystem<'a>(path: &Path, mounts: &'a str) -> &'a str {
    let mounted = mounts.lines().filter_map(|line| {
        let (fields, of_filesystem) = line.split_once(" - ")?;
        let point = unescaped(fields.split(' ').nth(4)?);
        path.starts_with(&point)
            .then(|| (point.len(), of_filesystem.split(' ').next()))
    });
    // The last of several mounts on one point is the one that is seen.
    let nearest = mounted.max_by_key(|(length, _)| *length);
    nearest.and_then(|(_, name)| name).unwrap_or("")
}

/// The kernel writes a space, a tab, a line break and a backslash as `\` and three octal digits.
fn unescaped(field: &str) -> String {
    let mut parts = field.split('\\');
    let mut text = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let code = part
            .get(..3)
            .and_then(|code| u8::from_str_radix(code, 8).ok());
        match code {
            Some(code) => {
                text.push(char::from(code));
                text.push_str(&part[3..]);
            }
            None => {
                text.push('\\');
                text.push_str(part);
            }
        }
    }
    text
}

/// Remove the directories in `root` that were made here and that nobody holds.
fn sweep(root: &Path) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        // Not what a link leads to.
        let is_ours = entry.file_type().is_ok_and(|kind| kind.is_dir())
            && entry.file_name().to_str().is_some_and(is_of_a_process);
        if !is_ours {
            continue;
        }
        let path = entry.path();
        // Whoever else sweeps it at this moment has the lock, too.
        let lease = File::open(&path).map(|lease| lease.try_lock().map(|()| lease));
        if let Ok(Ok(_lease)) = lease
            && let Err(error) = remove(&path)
        {
            // It is only in the way of the disk, not of this test.
            eprintln!("remove {}: {error}", path.display());
        }
    }
    Ok(())
}

/// Whether a directory has a name that [`Scratch`] gives: `<purpose>_pid_<number>_<number>`.
fn is_of_a_process(name: &str) -> bool {
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    name.rsplit_once("_pid_")
        .and_then(|(_, tail)| tail.split_once('_'))
        .is_some_and(|(owner, number)| is_number(owner) && is_number(number))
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

    fn make(root: &Scratch, name: &str) -> PathBuf {
        let path = root.join(name);
        fs::create_dir_all(path.join("Default")).expect("make a directory");
        path
    }

    #[test]
    fn a_directory_that_nobody_holds_is_swept_even_if_its_process_has_a_living_namesake() {
        let root = Scratch::new("sweeps");
        let ours = process::id();
        let left = [
            "web_pid_4194305_1".to_owned(), // above all numbers that Linux gives out
            format!("web_pid_{ours}_9000"),
            format!(".web_pid_{ours}_9001"),
        ];
        let left = left.map(|name| make(&root, &name));
        let held = make(&root, "web_pid_4194305_2");
        let unrelated = ["somebody_else", "a_pid_x_1", "a_pid_1", "a_pid_1_x"];
        let unrelated = unrelated.map(|name| make(&root, name));
        let lease = File::open(&held).expect("open the held one");
        lease.lock().expect("hold it");

        let made = Scratch::new_in(root.path(), "web").expect("make one more");

        assert!(left.iter().all(|path| !path.exists()));
        assert!(held.exists(), "a process in another container uses it");
        assert!(unrelated.iter().all(|path| path.exists()));
        assert!(made.path().exists());
        drop(lease);
        sweep(root.path()).expect("sweep again");
        assert!(!held.exists());
        assert!(made.path().exists(), "this process holds it");
    }

    #[test]
    fn a_link_is_not_followed_to_what_somebody_else_owns() {
        let root = Scratch::new("links");
        let elsewhere = make(&root, "elsewhere");
        let link = root.join("web_pid_4194305_1");
        std::os::unix::fs::symlink(&elsewhere, &link).expect("link to it");
        sweep(root.path()).expect("sweep");
        assert!(elsewhere.join("Default").exists());
        assert!(link.is_symlink());
    }

    #[test]
    fn a_directory_is_never_swept_while_it_is_being_made() {
        let root = Scratch::new("races");
        // Each of them sweeps before it makes one, so all of them race.
        let make = || -> Vec<Scratch> {
            let one = |_| Scratch::new_in(root.path(), "web").expect("make it");
            (0..100).map(one).collect()
        };
        let made: Vec<Scratch> = thread::scope(|scope| {
            let makers: Vec<_> = (0..4).map(|_| scope.spawn(make)).collect();
            let made = makers
                .into_iter()
                .map(|maker| maker.join().expect("a maker"));
            made.flatten().collect()
        });
        assert!(made.iter().all(|scratch| scratch.path().is_dir()));
        let entries = fs::read_dir(root.path()).expect("read it");
        assert_eq!(
            entries.count(),
            made.len(),
            "no two have one name, and none is hidden"
        );
    }

    #[test]
    fn a_directory_that_was_swept_before_it_was_locked_is_not_taken() {
        let root = Scratch::new("swept");
        let hidden = make(&root, ".web_pid_1_1");
        let name = |_| {
            fs::remove_dir_all(&hidden).expect("sweep it");
            root.join("web_pid_1_1")
        };
        assert!(Scratch::hold(&hidden, name).expect("no error").is_none());
        assert!(
            Scratch::hold(&hidden, |_| unreachable!())
                .expect("no error")
                .is_none()
        );
    }

    #[test]
    fn a_place_in_memory_is_passed_over_and_refused_when_there_is_no_other() {
        let root = Scratch::new("places");
        let [memory, disk] = ["memory", "disk"].map(|name| root.join(name));
        let above = root.path().display().to_string();
        let mounts = format!(
            "1 0 8:1 / / rw - ext4 /dev/sda rw\n2 1 0:9 / {above}/memory rw shared:7 - tmpfs tmpfs rw\n"
        );
        let deep = memory.join("a/b");
        let first = first_on_disk(&[deep, disk.clone()], &mounts);
        assert_eq!(first.expect("the disk"), disk);
        assert!(!memory.exists(), "nothing was made in memory");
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
        assert_eq!(unescaped("/a\\011b\\134c\\040"), "/a\tb\\c ");
        assert_eq!(unescaped("/a\\9\\"), "/a\\9\\");
    }
}
