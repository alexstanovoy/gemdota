//! What outlives the process, each in a file of its own: the seat that a player can come back to, and the
//! services and profiles of the player. The first holds a key and the other names, so nobody but their
//! owner may read them.
use gemdota_present::api::{HeldSeat, MAX_KEPT_BYTES, MAX_SESSIONS_BYTES, Secret};
use std::{
    env, fmt,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
};

/// What is kept as a text that says itself whether it is whole.
pub trait Kept: Sized + Send + 'static {
    /// The name of the file.
    const NAME: &'static str;
    const MAX_TEXT_BYTES: usize;
    /// Whether a file that cannot be read may be written over. It may be damaged, and it may be of a newer
    /// build.
    const IS_REPLACEABLE: bool;

    fn to_text(&self) -> String;
    fn from_text(text: &str) -> Option<Self>;
}

impl Kept for HeldSeat {
    const NAME: &'static str = "seat";
    const MAX_TEXT_BYTES: usize = HeldSeat::MAX_TEXT_BYTES;
    // The match that it leads to is soon over.
    const IS_REPLACEABLE: bool = true;

    fn to_text(&self) -> String {
        self.to_text()
    }

    fn from_text(text: &str) -> Option<Self> {
        HeldSeat::from_text(text)
    }
}

/// The services and the profiles as the client wrote them. It is the one to tell whether they are whole.
pub struct KeptAccounts(pub String);

impl Kept for KeptAccounts {
    const NAME: &'static str = "accounts";
    const MAX_TEXT_BYTES: usize = MAX_KEPT_BYTES;
    const IS_REPLACEABLE: bool = false;

    fn to_text(&self) -> String {
        self.0.clone()
    }

    fn from_text(text: &str) -> Option<Self> {
        Some(Self(text.to_owned()))
    }
}

/// Persisted private coordinator session tokens; redacted in [`fmt::Debug`].
pub struct KeptSessions(pub Secret);

impl fmt::Debug for KeptSessions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeptSessions(..)")
    }
}

impl Kept for KeptSessions {
    const NAME: &'static str = "sessions";
    const MAX_TEXT_BYTES: usize = MAX_SESSIONS_BYTES;
    // Sessions are renewable bearer tokens; a damaged file is replaced cleanly.
    const IS_REPLACEABLE: bool = true;

    fn to_text(&self) -> String {
        self.0.expose().to_owned()
    }

    fn from_text(text: &str) -> Option<Self> {
        Some(Self(Secret::new(text.to_owned())))
    }
}

pub type SeatFile = KeptFile<HeldSeat>;
pub type AccountsFile = KeptFile<KeptAccounts>;
pub type SessionsFile = KeptFile<KeptSessions>;

/// Keeps something in its file. The window waits for no disk: a thread of its own writes, and what it was
/// told last is written before this is dropped.
pub struct KeptFile<T> {
    told: Option<mpsc::Sender<Word<T>>>,
    writer: Option<thread::JoinHandle<()>>,
}

enum Word<T> {
    Keep(Option<T>),
    SetAside,
}

impl<T: Kept> KeptFile<T> {
    /// Where the system keeps what programs of its user go on with. Nothing where it does not say.
    #[must_use]
    pub fn usual_path() -> Option<PathBuf> {
        let named = |name| {
            let path = PathBuf::from(env::var_os(name)?);
            path.is_absolute().then_some(path)
        };
        let state = if cfg!(windows) {
            named("LOCALAPPDATA")
        } else if cfg!(target_os = "macos") {
            named("HOME").map(|home| home.join("Library/Application Support"))
        } else {
            named("XDG_STATE_HOME").or_else(|| Some(named("HOME")?.join(".local/state")))
        };
        Some(state?.join("gemdota").join(T::NAME))
    }

    /// Go on with the file at `path`, and tell what the process before this one kept there. A file that is
    /// damaged holds nothing.
    pub fn open(path: PathBuf) -> io::Result<(Self, Option<T>)> {
        let found = read(&path);
        let is_unreadable = found.is_err();
        let kept = found.unwrap_or_else(|err| {
            tracing::warn!(path = %path.display(), error = %err, "kept file is unreadable");
            None
        });
        let (told, words) = mpsc::channel::<Word<T>>();
        let writer = thread::Builder::new()
            .name(format!("gemdota-{}", T::NAME))
            .spawn(move || follow(&path, words))?;
        let file = Self {
            told: Some(told),
            writer: Some(writer),
        };
        if is_unreadable && !T::IS_REPLACEABLE {
            file.set_aside();
        }
        Ok((file, kept))
    }

    /// Keep this from now on, or nothing.
    pub fn keep(&self, kept: Option<T>) {
        self.tell(Word::Keep(kept));
    }

    /// What the file holds is of no use to this build. It gets another name before anything is written, so
    /// that nothing in it is lost.
    pub fn set_aside(&self) {
        self.tell(Word::SetAside);
    }

    fn tell(&self, word: Word<T>) {
        let told = self.told.as_ref().map(|told| told.send(word));
        if let Some(Err(_)) = told {
            tracing::warn!(file = T::NAME, "nobody keeps the file");
        }
    }
}

impl<T> Drop for KeptFile<T> {
    fn drop(&mut self) {
        self.told = None;
        if self
            .writer
            .take()
            .is_some_and(|writer| writer.join().is_err())
        {
            tracing::warn!("the writer of a kept file has panicked");
        }
    }
}

/// Does what the file is told, one after the other.
fn follow<T: Kept>(path: &Path, words: mpsc::Receiver<Word<T>>) {
    let mut is_free = true;
    for word in words {
        let done = match word {
            Word::SetAside => match set_aside(path) {
                Ok(aside) => {
                    tracing::warn!(path = %aside.display(), "unreadable file is set aside");
                    Ok(())
                }
                Err(err) => {
                    is_free = false;
                    Err(err)
                }
            },
            Word::Keep(_) if !is_free => Err(io::Error::other("an unreadable file is in the way")),
            Word::Keep(kept) => write(path, kept.as_ref()),
        };
        if let Err(err) = done {
            tracing::warn!(path = %path.display(), error = %err, "file is not kept");
        }
    }
}

/// How many unreadable files may lie beside each other.
const MAX_ASIDE: u32 = 100;

/// Gives a file a name that no other has, and tells it.
fn set_aside(path: &Path) -> io::Result<PathBuf> {
    let names = (1..=MAX_ASIDE).map(|n| match n {
        1 => path.with_extension("damaged"),
        n => path.with_extension(format!("damaged-{n}")),
    });
    for aside in names {
        // A link is not made where there is a file already, however fast another window is.
        match fs::hard_link(path, &aside) {
            Ok(()) => return fs::remove_file(path).map(|()| aside),
            // Another window has done it.
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(aside),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists || aside.try_exists()? => {}
            // Not every disk knows two names for a file.
            Err(_) => return fs::rename(path, &aside).map(|()| aside),
        }
    }
    Err(io::Error::other("there are too many unreadable files"))
}

fn read<T: Kept>(path: &Path) -> io::Result<Option<T>> {
    let file = match open_kept(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        opened => opened?,
    };
    // Asked of what is open, so that nothing else can take its place in between.
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("it is not a file"));
    }
    let mut text = String::new();
    let limit = T::MAX_TEXT_BYTES as u64 + 1;
    file.take(limit).read_to_string(&mut text)?;
    T::from_text(&text)
        .map(Some)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "it is damaged"))
}

/// Open the file itself and not one that a link leads to, and without waiting for whoever would write
/// into a pipe.
#[cfg(unix)]
fn open_kept(path: &Path) -> io::Result<File> {
    use rustix::fs::OFlags;
    use std::os::unix::fs::OpenOptionsExt;
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(flags.bits().cast_signed());
    options.open(path)
}

#[cfg(not(unix))]
fn open_kept(path: &Path) -> io::Result<File> {
    if fs::symlink_metadata(path)?.is_symlink() {
        return Err(io::Error::other("it is a link"));
    }
    File::open(path)
}

/// The file is there as a whole or as it was before, whenever the process or the machine ends.
fn write<T: Kept>(path: &Path, kept: Option<&T>) -> io::Result<()> {
    let Some(kept) = kept else {
        return gone(fs::remove_file(path));
    };
    if let Some(directory) = path.parent() {
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.recursive(true).create(directory)?;
    }
    let draft = draft_of(path);
    // One that a process of the same number left which ended as it wrote.
    gone(fs::remove_file(&draft))?;
    let written = write_draft(&draft, kept).and_then(|()| fs::rename(&draft, path));
    if written.is_err() {
        gone(fs::remove_file(&draft))?;
    }
    written
}

/// A name that no other window of the user writes to, and this one only once.
fn draft_of(path: &Path) -> PathBuf {
    static DRAFTS: AtomicU64 = AtomicU64::new(0);
    let number = DRAFTS.fetch_add(1, Ordering::Relaxed);
    path.with_extension(format!("{}-{number}.draft", process::id()))
}

fn write_draft<T: Kept>(draft: &Path, kept: &T) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(draft)?;
    file.write_all(kept.to_text().as_bytes())?;
    file.sync_all()
}

fn gone(removed: io::Result<()>) -> io::Result<()> {
    match removed {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gemdota_present::api::SeatKey;
    use gemdota_scratch::Scratch;

    fn seat(key: u8) -> HeldSeat {
        HeldSeat::new("127.0.0.1:7420", "Alice", SeatKey([key; 32])).expect("a seat")
    }

    fn reopen(path: &Path) -> Option<HeldSeat> {
        SeatFile::open(path.to_owned()).expect("open the file").1
    }

    #[test]
    fn the_last_seat_is_there_for_the_next_process_and_none_after_it_is_forgotten() {
        let scratch = Scratch::new("seat_kept");
        let path = scratch.join("state/gemdota/seat");
        let (file, before) = SeatFile::open(path.clone()).expect("open the file");
        assert_eq!(before, None);
        file.keep(Some(seat(1)));
        file.keep(Some(seat(2)));
        drop(file);
        assert_eq!(reopen(&path), Some(seat(2)));
        let (file, _) = SeatFile::open(path.clone()).expect("open the file");
        file.keep(None);
        file.keep(None);
        drop(file);
        assert_eq!(reopen(&path), None);
        assert!(!path.exists());
    }

    /// The client tells whether they are whole. The file is only as long as they can be.
    #[test]
    fn the_accounts_lie_beside_the_seat_and_neither_takes_the_place_of_the_other() {
        let scratch = Scratch::new("accounts_kept");
        let [seat_path, path] = ["seat", "accounts"].map(|name| scratch.join(name));
        write(&seat_path, Some(&seat(1))).expect("write");
        let (file, before) = AccountsFile::open(path.clone()).expect("open the file");
        assert!(before.is_none());
        for text in ["first\n", "second\n"] {
            file.keep(Some(KeptAccounts(text.to_owned())));
        }
        drop(file);
        let (_, kept) = AccountsFile::open(path.clone()).expect("open the file");
        assert_eq!(kept.map(|kept| kept.0).as_deref(), Some("second\n"));
        assert_eq!(reopen(&seat_path), Some(seat(1)));
        let usual = [SeatFile::usual_path(), AccountsFile::usual_path()];
        assert!(usual[0].is_none() || usual[0] != usual[1]);
    }

    /// The file of a newer build, one that is no text, and one that is far too long.
    #[test]
    fn accounts_that_cannot_be_read_are_set_aside_before_others_are_written() {
        let scratch = Scratch::new("accounts_aside");
        let path = scratch.join("accounts");
        let huge = vec![b'a'; MAX_KEPT_BYTES + 1];
        let files: [&[u8]; 3] = [b"gemdota accounts 2\n", b"\xff\xfe\0", &huge];
        for (bytes, aside) in files.into_iter().zip([
            "accounts.damaged",
            "accounts.damaged-2",
            "accounts.damaged-3",
        ]) {
            fs::write(&path, bytes).expect("a file");
            let (file, kept) = AccountsFile::open(path.clone()).expect("open the file");
            // The client is the one to tell that a text is of another build.
            if kept.is_some() {
                file.set_aside();
            }
            file.keep(Some(KeptAccounts("new\n".to_owned())));
            drop(file);
            assert_eq!(fs::read(scratch.join(aside)).expect("set aside"), bytes);
            assert_eq!(fs::read(&path).expect("written"), b"new\n");
        }
        let left = fs::read_dir(scratch.join(".")).expect("the directory");
        assert_eq!(left.count(), 4);
    }

    #[test]
    fn accounts_that_cannot_be_set_aside_are_not_written_over() {
        let scratch = Scratch::new("accounts_stuck");
        let path = scratch.join("accounts");
        fs::write(&path, b"\xff").expect("a file");
        for n in 1..=MAX_ASIDE {
            let suffix = if n == 1 {
                String::new()
            } else {
                format!("-{n}")
            };
            fs::write(scratch.join(format!("accounts.damaged{suffix}")), b"old").expect("a file");
        }
        let (file, _) = AccountsFile::open(path.clone()).expect("open the file");
        file.keep(Some(KeptAccounts("new\n".to_owned())));
        drop(file);
        assert_eq!(fs::read(&path).expect("the file"), b"\xff");
    }

    #[cfg(unix)]
    #[test]
    fn nobody_else_can_read_the_key() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("seat_private");
        let path = scratch.join("gemdota/seat");
        write(&path, Some(&seat(1))).expect("write");
        let modes = [path.parent().expect("a directory"), &path].map(|path| {
            let permissions = fs::metadata(path).expect("metadata").permissions();
            permissions.mode() & 0o777
        });
        assert_eq!(modes, [0o700, 0o600]);
    }

    /// Whoever can put a link there would have the game read a file of their choice.
    #[cfg(unix)]
    #[test]
    fn a_link_is_no_seat_and_the_next_one_takes_its_place() {
        let scratch = Scratch::new("seat_link");
        let (path, other) = (scratch.join("seat"), scratch.join("other"));
        write(&other, Some(&seat(1))).expect("write");
        std::os::unix::fs::symlink(&other, &path).expect("a link");
        assert_eq!(reopen(&path), None);
        write(&path, Some(&seat(2))).expect("write");
        assert_eq!(reopen(&path), Some(seat(2)));
        assert_eq!(reopen(&other), Some(seat(1)), "the other file is untouched");
    }

    /// To open one for reading waits for somebody who writes into it, and the game would never start.
    #[cfg(unix)]
    #[test]
    fn a_pipe_is_no_seat_and_nobody_waits_for_it() {
        use rustix::fs::{CWD, FileType, Mode, mknodat};
        let scratch = Scratch::new("seat_pipe");
        let path = scratch.join("seat");
        let made = mknodat(CWD, &path, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0);
        made.expect("a pipe");
        assert_eq!(reopen(&path), None);
    }

    #[test]
    fn two_windows_never_write_the_same_draft() {
        let path = Path::new("state/seat");
        let drafts = [draft_of(path), draft_of(path)];
        assert_ne!(drafts[0], drafts[1]);
        assert!(drafts.iter().all(|draft| draft.parent() == path.parent()));
        let process = process::id().to_string();
        assert!(drafts[0].to_string_lossy().contains(&process));
    }

    #[test]
    fn nothing_but_the_seat_is_left_after_it_was_written() {
        let scratch = Scratch::new("seat_alone");
        let path = scratch.join("state/seat");
        for key in 1..=3 {
            write(&path, Some(&seat(key))).expect("write");
        }
        let left = fs::read_dir(scratch.join("state")).expect("the directory");
        assert_eq!(left.count(), 1);
    }

    #[test]
    fn a_damaged_file_holds_no_seat_and_the_next_one_takes_its_place() {
        let scratch = Scratch::new("seat_damaged");
        let path = scratch.join("seat");
        let whole = seat(1).to_text().into_bytes();
        let huge = b"a".repeat(1 << 20);
        for bytes in [&whole[..40], b"", b"\xff\xfe\0", &huge] {
            fs::write(&path, bytes).expect("damage the file");
            let (file, found) = SeatFile::open(path.clone()).expect("open the file");
            assert_eq!(found, None);
            file.keep(Some(seat(3)));
            drop(file);
            assert_eq!(reopen(&path), Some(seat(3)));
        }
    }

    /// What a process that ended in the middle of writing leaves behind.
    #[test]
    fn a_draft_that_was_left_is_no_seat_and_stands_in_nobodys_way() {
        let scratch = Scratch::new("seat_draft");
        let path = scratch.join("seat");
        fs::write(path.with_extension("7-0.draft"), "half a se").expect("leave a draft");
        assert_eq!(reopen(&path), None);
        write(&path, Some(&seat(4))).expect("write");
        assert_eq!(reopen(&path), Some(seat(4)));
    }

    #[test]
    fn a_directory_in_its_place_is_no_seat() {
        let scratch = Scratch::new("seat_directory");
        assert_eq!(reopen(&scratch.join(".")), None);
    }

    #[cfg(unix)]
    #[test]
    fn sessions_file_enforces_0600_permissions_atomic_updates_and_redacts_debug() {
        use std::os::unix::fs::PermissionsExt;

        let kept = KeptSessions(Secret::new(
            "gemdota sessions 1\nradovid\twss://a\talice\tsecret_token\n".into(),
        ));
        assert!(!format!("{kept:?}").contains("secret_token"));

        let scratch = Scratch::new("sessions_private");
        let path = scratch.join("gemdota/sessions");
        let (file, before) = SessionsFile::open(path.clone()).expect("open sessions");
        assert!(before.is_none());
        file.keep(Some(kept));
        drop(file);

        let dir_mode = fs::metadata(path.parent().expect("dir"))
            .expect("dir meta")
            .permissions()
            .mode()
            & 0o777;
        let file_mode = fs::metadata(&path).expect("file meta").permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);

        let (file, restored) = SessionsFile::open(path.clone()).expect("reopen sessions");
        assert!(
            restored
                .expect("restored sessions")
                .0
                .expose()
                .contains("secret_token")
        );
        file.keep(None);
        drop(file);
        assert!(!path.exists());
    }
}
