//! The seat that a player can come back to, in a file that outlives the process. It holds the key of
//! the seat, so nobody but its owner may read it.
use gemdota2_present::api::HeldSeat;
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

/// Keeps a seat in its file. The window waits for no disk: a thread of its own writes, and what it was
/// told last is written before this is dropped.
pub struct SeatFile {
    told: Option<mpsc::Sender<Option<HeldSeat>>>,
    writer: Option<thread::JoinHandle<()>>,
}

impl SeatFile {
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
        Some(state?.join("gemdota2").join("seat"))
    }

    /// Go on with the file at `path`, and tell the seat that the process before this one kept there.
    /// A file that is damaged holds none.
    pub fn open(path: PathBuf) -> io::Result<(Self, Option<HeldSeat>)> {
        let seat = read(&path).unwrap_or_else(|err| {
            tracing::warn!(path = %path.display(), error = %err, "kept seat is unreadable");
            None
        });
        let (told, words) = mpsc::channel::<Option<HeldSeat>>();
        let writer = thread::Builder::new()
            .name("gemdota-seat".to_owned())
            .spawn(move || {
                for seat in words {
                    if let Err(err) = write(&path, seat.as_ref()) {
                        tracing::warn!(path = %path.display(), error = %err, "seat is not kept");
                    }
                }
            })?;
        let file = Self {
            told: Some(told),
            writer: Some(writer),
        };
        Ok((file, seat))
    }

    /// Keep this seat from now on, or none.
    pub fn keep(&self, seat: Option<HeldSeat>) {
        let told = self.told.as_ref().map(|told| told.send(seat));
        if let Some(Err(_)) = told {
            tracing::warn!("nobody keeps the seat");
        }
    }
}

impl Drop for SeatFile {
    fn drop(&mut self) {
        self.told = None;
        if self
            .writer
            .take()
            .is_some_and(|writer| writer.join().is_err())
        {
            tracing::warn!("the writer of the seat has panicked");
        }
    }
}

fn read(path: &Path) -> io::Result<Option<HeldSeat>> {
    // To open a pipe would wait for someone who writes into it.
    match fs::metadata(path) {
        Ok(found) if found.is_file() => {}
        Ok(_) => return Err(io::Error::other("it is not a file")),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    }
    let mut text = String::new();
    let limit = HeldSeat::MAX_TEXT_BYTES as u64 + 1;
    File::open(path)?.take(limit).read_to_string(&mut text)?;
    let seat = HeldSeat::from_text(&text);
    seat.map(Some)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "it is damaged"))
}

/// The file is there as a whole or as it was before, whenever the process or the machine ends.
fn write(path: &Path, seat: Option<&HeldSeat>) -> io::Result<()> {
    let Some(seat) = seat else {
        return gone(fs::remove_file(path));
    };
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }
    let draft = path.with_extension("draft");
    // One that a process left which ended as it wrote.
    gone(fs::remove_file(&draft))?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&draft)?;
    file.write_all(seat.to_text().as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&draft, path)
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
    use dotaoss_proto::SeatKey;
    use gemdota2_scratch::Scratch;

    fn seat(key: u8) -> HeldSeat {
        HeldSeat::new("127.0.0.1:7420", "Alice", SeatKey([key; 32])).expect("a seat")
    }

    fn reopen(path: &Path) -> Option<HeldSeat> {
        SeatFile::open(path.to_owned()).expect("open the file").1
    }

    #[test]
    fn the_last_seat_is_there_for_the_next_process_and_none_after_it_is_forgotten() {
        let scratch = Scratch::new("seat_kept");
        let path = scratch.join("state/gemdota2/seat");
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

    #[cfg(unix)]
    #[test]
    fn nobody_else_can_read_the_key() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("seat_private");
        let path = scratch.join("seat");
        write(&path, Some(&seat(1))).expect("write");
        let mode = fs::metadata(&path).expect("metadata").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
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
        fs::write(path.with_extension("draft"), "half a se").expect("leave a draft");
        assert_eq!(reopen(&path), None);
        write(&path, Some(&seat(4))).expect("write");
        assert_eq!(reopen(&path), Some(seat(4)));
    }

    #[test]
    fn a_directory_in_its_place_is_no_seat() {
        let scratch = Scratch::new("seat_directory");
        assert_eq!(reopen(&scratch.join(".")), None);
    }
}
