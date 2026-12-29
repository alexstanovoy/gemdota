//! A browser ends with the process that started it, even if that one gets no chance to end it.
use super::*;
use crate::capture::{HANG_GUARD, wait_until};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    os::unix::process::ExitStatusExt,
    sync::mpsc,
    thread,
};

/// Set for the copy of this test binary that plays the process to be killed: the page it opens.
const PAGE: &str = "GEMDOTA_TEST_ABANDONED_PAGE";

/// The processes that have `profile` on their command lines: a browser and all of its children.
fn processes_of(profile: &Path) -> Vec<String> {
    let profile = profile.display().to_string();
    let entries = fs::read_dir("/proc").expect("the process table");
    let commands = entries.filter_map(|entry| {
        let command = fs::read(entry.ok()?.path().join("cmdline")).ok()?;
        Some(String::from_utf8_lossy(&command).replace('\0', " "))
    });
    commands.filter(|c| c.contains(&profile)).collect()
}

fn answer(mut stream: TcpStream, page: &str, asked: &mpsc::Sender<String>) {
    let mut request = String::new();
    let read = BufReader::new(&stream).read_line(&mut request);
    // Nobody listens in most tests.
    drop(asked.send(request));
    let length = page.len();
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close";
    let sent =
        read.and_then(|_| write!(stream, "{head}\r\nContent-Length: {length}\r\n\r\n{page}"));
    if let Err(error) = sent {
        eprintln!("a connection that the browser did not use: {error}");
    }
}

/// Serve `page` to every request until the test process ends. Returns its address, and the first
/// line of each request.
fn serve(page: &'static str) -> (String, mpsc::Receiver<String>) {
    let (asked, requests) = mpsc::channel();
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let url = format!("http://{}/", listener.local_addr().expect("its address"));
    thread::spawn(move || {
        // The browser also opens connections that it may never use.
        for stream in listener.incoming().flatten() {
            let asked = asked.clone();
            thread::spawn(move || answer(stream, page, &asked));
        }
    });
    (url, requests)
}

/// Not a test of its own: what the next one runs in a process that it kills.
#[test]
fn abandoned_browser() {
    let Ok(url) = env::var(PAGE) else { return };
    let browser = Browser::open(&url, &[]).expect("start Chromium");
    println!("\nprofile {}", browser.profile().display());
    loop {
        thread::park();
    }
}

#[test]
fn a_browser_exits_by_itself_when_its_process_is_killed_even_while_its_page_is_busy() {
    let (url, _) =
        serve("<!doctype html><script>fetch('/busy').finally(() => { for (;;); })</script>");
    let name = "capture::chromium::tests::abandoned_browser";
    let mut owner = Command::new(env::current_exe().expect("this test binary"))
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env(PAGE, &url)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start the owner of the browser");
    let output = BufReader::new(owner.stdout.take().expect("its output"));
    let told = output.lines().map_while(Result::ok);
    let profile = told
        .filter_map(|line| line.strip_prefix("profile ").map(PathBuf::from))
        .next();
    let profile = profile.expect("the owner tells its profile");
    // Its pages have processes of their own once there are more than the first few.
    let started = wait_until(|| Ok((processes_of(&profile).len() > 3).then_some(())));
    assert!(started.expect("look").is_some(), "the browser starts");

    owner.kill().expect("kill the owner");
    let status = owner.wait().expect("its end");
    assert_eq!(status.signal(), Some(9), "it had no chance to clean up");
    let gone = wait_until(|| Ok(processes_of(&profile).is_empty().then_some(())));
    assert!(
        gone.expect("look").is_some(),
        "left behind: {:?}",
        processes_of(&profile)
    );

    assert!(!profile.starts_with(env::temp_dir()), "{profile:?}");
    // The next browser removes the profile that the killed process could not remove.
    drop(Scratch::new_in(profile.parent().expect("the profiles"), "next").expect("one more"));
    assert!(!profile.exists());
}

#[test]
fn a_dropped_browser_leaves_neither_a_process_nor_its_profile() {
    let (url, _) = serve("<!doctype html><title>idle</title>");
    let browser = Browser::open(&url, &[]).expect("start Chromium");
    let profile = browser.profile().to_owned();
    let started = wait_until(|| Ok((processes_of(&profile).len() > 3).then_some(())));
    assert!(started.expect("look").is_some());
    let files = fs::read_dir(&profile).expect("the profile");
    let mut names = files.map(|file| file.expect("a file").file_name());
    assert!(
        names.any(|name| name.to_string_lossy().starts_with("org.chromium.")),
        "its temporary files are elsewhere"
    );
    // It makes these for itself however it is told to report no crashes, and to keep no secrets.
    for own in ["xdg-config/chromium/Crash Reports", "xdg-data/pki/nssdb"] {
        let made = wait_until(|| Ok(profile.join(own).is_dir().then_some(())));
        assert!(made.expect("look").is_some(), "{own} is elsewhere");
    }
    drop(browser);
    assert!(!profile.exists());
    let gone = wait_until(|| Ok(processes_of(&profile).is_empty().then_some(())));
    assert!(gone.expect("look").is_some());
}

#[test]
fn a_browser_that_died_is_told_with_its_end_and_leaves_nothing() {
    let (url, _) = serve("<!doctype html><title>idle</title>");
    let mut browser = Browser::open(&url, &[]).expect("start Chromium");
    let profile = browser.profile().to_owned();
    let started = wait_until(|| Ok((processes_of(&profile).len() > 3).then_some(())));
    assert!(started.expect("look").is_some());
    assert_eq!(browser.exited(), None);
    let leader = browser.processes.leader().expect("it runs");
    leader.kill().expect("kill the browser alone");
    let status = wait_until(|| Ok(browser.exited())).expect("look");
    assert_eq!(status.and_then(|status| status.signal()), Some(9));
    let gone = wait_until(|| Ok(processes_of(&profile).is_empty().then_some(())));
    assert!(gone.expect("look").is_some());
    drop(browser);
    assert!(!profile.exists());
}

/// The first context of a new browser was lost whenever a page asked for it at once.
#[test]
fn a_page_that_asks_for_a_device_as_the_browser_starts_gets_one_of_the_real_gpu() {
    let page = "<!doctype html><script>(async () => {
        let told;
        try {
            const adapter = await navigator.gpu.requestAdapter({powerPreference: 'high-performance'});
            await adapter.requestDevice();
            told = adapter.info.isFallbackAdapter ? 'software' : 'hardware';
        } catch (error) { told = String(error); }
        fetch('/told?' + encodeURIComponent(told));
    })()</script>";
    let (url, requests) = serve(page);
    let _browser = Browser::open(&url, &[]).expect("start Chromium");
    let asked = std::iter::from_fn(|| requests.recv_timeout(HANG_GUARD).ok());
    let told = asked
        .filter_map(|line| Some(line.strip_prefix("GET /told?")?.to_owned()))
        .next();
    assert_eq!(told.as_deref(), Some("hardware HTTP/1.1\r\n"));
}
