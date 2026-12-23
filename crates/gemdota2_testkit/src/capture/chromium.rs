//! Headless Chromium for captures and checks. Its profile lies on a disk, a process never has more
//! than a few browsers, and none outlives the process that started it.
use super::CaptureError;
use gemdota2_scratch::{Scratch, root};
use std::{
    env,
    fs::File,
    io::{Read, Seek},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::{Condvar, Mutex, OnceLock, PoisonError},
};

/// Each browser has a GPU process of its own, which takes some 3 GiB of memory with the pack that a
/// page loads. More than two at once also starve each other of the GPU.
const MOST_AT_ONCE: usize = 2;
/// Chromium reads commands from descriptor 3 and answers on 4, where only a shell can put pipes
/// without `unsafe`.
const ON_PIPES: &str = "exec 3<&0 4>&1 </dev/null >/dev/null; exec \"$@\"";
const FLAGS: [&str; 17] = [
    "--headless=new",
    "--no-sandbox",
    "--disable-gpu-sandbox",
    "--enable-unsafe-webgpu",
    "--use-angle=vulkan",
    "--enable-features=Vulkan",
    "--disable-vulkan-surface",
    // Without a screen the compositor soon falls back to software by itself, and that drops every
    // connection to the GPU: a page that has asked for its device by then never gets it.
    "--disable-gpu-compositing",
    "--ignore-gpu-blocklist",
    "--no-first-run",
    "--mute-audio",
    // No process that reports crashes stays behind.
    "--disable-breakpad",
    // On a busy host the GPU process may not get to answer for many seconds. The watchdog takes that
    // for a hang and kills it, and pages lose their devices.
    "--disable-gpu-watchdog",
    // A page that is not on a screen counts as hidden, and hidden pages get less time.
    "--disable-background-timer-throttling",
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
    "--remote-debugging-pipe",
];
/// Noise of a host without a desktop.
const NOT_NEWS: [&str; 2] = ["dbus/bus.cc", "Fontconfig error"];

/// A running browser. Dropping it ends all of its processes and removes its profile.
///
/// The kernel does the first even if this process is killed: that closes `commands`, and Chromium
/// exits when it finds the pipe closed, whatever its pages are doing.
pub(super) struct Browser {
    child: Child,
    _commands: Option<ChildStdin>,
    _answers: Option<ChildStdout>,
    errors: File,
    // Fields drop in this order, once `drop` has ended the processes.
    profile: Scratch,
    _permit: Permit,
}

impl Browser {
    /// Open `url` once this process has less than [`MOST_AT_ONCE`] browsers.
    pub(super) fn open(url: &str, more_flags: &[&str]) -> Result<Self, CaptureError> {
        if env::var_os("GEMDOTA_NO_BROWSER").is_some() {
            return Err(CaptureError::Web(
                "this run starts no browser: a test that needs one belongs in a module `chromium`"
                    .into(),
            ));
        }
        let permit = Permit::acquire();
        let profiles = root("web-profiles", env::var_os("GEMDOTA_WEB_PROFILE_DIR"))?;
        let profile = Scratch::new_in(&profiles, "chromium")?;
        let log = profile.join("stderr.log");
        let program = find_chromium()?;
        let mut command = Command::new("sh");
        command
            .args(["-c", ON_PIPES, "browser"])
            .arg(program)
            .args(FLAGS)
            .args(more_flags)
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .arg(url)
            // What it writes to a temporary directory goes with the profile, too. The path of a
            // socket there may have no more than 107 bytes.
            .current_dir(profile.path())
            .env("TMPDIR", "/proc/self/cwd")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(File::create(&log)?);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .spawn()
            .map_err(|e| CaptureError::Web(format!("start {}: {e}", program.display())))?;
        Ok(Self {
            _commands: child.stdin.take(),
            _answers: child.stdout.take(),
            child,
            errors: File::open(log)?,
            profile,
            _permit: permit,
        })
    }

    pub(super) fn profile(&self) -> &Path {
        self.profile.path()
    }

    /// How the browser ended, if it did.
    pub(super) fn exited(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    /// The first lines that the browser wrote to its error output.
    pub(super) fn said(&mut self) -> String {
        let mut bytes = Vec::new();
        let read = self
            .errors
            .rewind()
            .and_then(|()| self.errors.read_to_end(&mut bytes));
        if let Err(error) = read {
            return format!("(unreadable: {error})");
        }
        let text = String::from_utf8_lossy(&bytes);
        let lines = text.lines();
        let news = lines.filter(|line| !NOT_NEWS.iter().any(|noise| line.contains(noise)));
        news.take(24).collect::<Vec<_>>().join("\n")
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        // Its group has every process that it started.
        let group = format!("-{}", self.child.id());
        let killed = Command::new("kill").args(["-KILL", "--", &group]).output();
        if let Err(error) = killed {
            eprintln!("kill the browser's processes: {error}");
        }
        // Both fail only for a browser that has ended, which is all that is wanted.
        drop(self.child.kill());
        drop(self.child.wait());
    }
}

/// One of the browsers that this process may have at once.
struct Permit;

static LIVE: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

impl Permit {
    fn acquire() -> Self {
        let live = LIVE.0.lock().unwrap_or_else(PoisonError::into_inner);
        let waited = LIVE.1.wait_while(live, |live| *live >= MOST_AT_ONCE);
        *waited.unwrap_or_else(PoisonError::into_inner) += 1;
        Self
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        *LIVE.0.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        LIVE.1.notify_one();
    }
}

fn find_chromium() -> Result<&'static Path, CaptureError> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    let found = FOUND.get_or_init(|| {
        let named = env::var_os("GEMDOTA_CHROMIUM").map(PathBuf::from);
        let known = [
            "/usr/lib/chromium/chromium",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/google-chrome",
        ];
        let path = env::var_os("PATH").unwrap_or_default();
        let on_path = env::split_paths(&path).flat_map(|directory| {
            ["chromium", "chromium-browser", "google-chrome"].map(|name| directory.join(name))
        });
        named
            .into_iter()
            .chain(known.map(PathBuf::from))
            .chain(on_path)
            .find(|candidate| works(candidate))
    });
    found.as_deref().ok_or_else(|| {
        CaptureError::Web("working Chromium binary not found (set GEMDOTA_CHROMIUM)".into())
    })
}

fn works(program: &Path) -> bool {
    let version = Command::new(program).arg("--version").output();
    version.is_ok_and(|told| told.status.success())
}

#[cfg(test)]
#[path = "chromium_tests.rs"]
mod tests;
