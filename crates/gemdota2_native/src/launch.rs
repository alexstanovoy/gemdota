//! What the command line asks for. Everything that opens a window names a pack: without its assets
//! the game would show a black screen and say nothing.
use gemdota2_present::api::Perspective;
use std::{
    io,
    path::{Path, PathBuf},
};

const USAGE: &str = "usage: gemdota2_native --pack DIR [ADDRESS NAME | --demo [--hero NAME] | --replay FILE [--perspective radiant|dire|spectator]] [--keymap TEMPLATE] [--replays-dir DIR] [--server ADDR] [--local-server ADDR] [--windowed|--fullscreen] | --probe ADDRESS NAME";

const COOK: &str = "Cook one from an installed Dota 2:
    gemdota2_cooker --dota-dir DOTA_DIR --map dota --heroes all --out PACK_DIR
and start with `gemdota2_native --pack PACK_DIR`. Only --probe runs without one.";

pub enum Launch {
    /// Join a lobby, tell its state and leave. It opens no window.
    Probe {
        address: String,
        name: String,
    },
    Window(WindowOptions),
}

pub struct WindowOptions {
    pub opening: Opening,
    pub pack: PathBuf,
    pub keymap: Option<String>,
    pub recordings_dir: Option<PathBuf>,
    pub server: Option<String>,
    pub local_server: Option<String>,
    pub windowed: bool,
}

/// What is on the screen first.
pub enum Opening {
    Menu,
    Match {
        address: String,
        name: String,
    },
    Recording {
        path: String,
        perspective: Perspective,
    },
    Demo {
        hero: Option<String>,
    },
}

/// The words of the command line as they were given, before it is known what they ask for together.
#[derive(Default)]
struct Words {
    probe: bool,
    demo: bool,
    windowed: bool,
    hero: Option<String>,
    recording: Option<String>,
    perspective: Option<Perspective>,
    pack: Option<PathBuf>,
    keymap: Option<String>,
    recordings_dir: Option<PathBuf>,
    server: Option<String>,
    local_server: Option<String>,
    positional: Vec<String>,
}

fn usage() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, USAGE)
}

impl Words {
    fn read(arguments: impl Iterator<Item = String>) -> io::Result<Self> {
        let mut words = Self::default();
        let mut arguments = arguments;
        while let Some(argument) = arguments.next() {
            let mut value = || arguments.next().ok_or_else(usage);
            match argument.as_str() {
                "--probe" => words.probe = true,
                "--demo" => words.demo = true,
                "--windowed" => words.windowed = true,
                "--fullscreen" => words.windowed = false,
                "--hero" => words.hero = Some(value()?),
                "--replay" => words.recording = Some(value()?),
                "--perspective" => {
                    let parsed = value()?.parse();
                    words.perspective = Some(
                        parsed.map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?,
                    );
                }
                "--pack" => words.pack = Some(value()?.into()),
                "--keymap" => words.keymap = Some(value()?),
                "--replays-dir" => words.recordings_dir = Some(value()?.into()),
                "--server" => words.server = Some(value()?),
                "--local-server" => words.local_server = Some(value()?),
                other if other.starts_with("--") => return Err(usage()),
                _ => words.positional.push(argument),
            }
        }
        Ok(words)
    }

    /// The address and the name, if both are given and nothing else.
    fn address_and_name(positional: Vec<String>) -> io::Result<(String, String)> {
        let [address, name] = <[String; 2]>::try_from(positional).map_err(|_| usage())?;
        Ok((address, name))
    }

    fn opening(
        demo: bool,
        hero: Option<String>,
        recording: Option<String>,
        perspective: Option<Perspective>,
        positional: Vec<String>,
    ) -> io::Result<Opening> {
        let ways = [demo, recording.is_some(), !positional.is_empty()];
        if ways.iter().filter(|&&way| way).count() > 1 || (hero.is_some() && !demo) {
            return Err(usage());
        }
        if demo {
            return Ok(Opening::Demo { hero });
        }
        if let Some(path) = recording {
            return Ok(Opening::Recording {
                path,
                perspective: perspective.unwrap_or(Perspective::Spectator),
            });
        }
        if positional.is_empty() {
            return Ok(Opening::Menu);
        }
        let (address, name) = Self::address_and_name(positional)?;
        Ok(Opening::Match { address, name })
    }
}

impl Launch {
    /// Read the command line, and refuse to open a window without a pack that can be opened.
    pub fn from_arguments(
        arguments: impl Iterator<Item = String>,
        check_pack: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<Self> {
        let words = Words::read(arguments)?;
        if words.probe {
            let has_more = words.demo
                || words.hero.is_some()
                || words.recording.is_some()
                || words.pack.is_some()
                || words.keymap.is_some()
                || words.recordings_dir.is_some()
                || words.server.is_some()
                || words.local_server.is_some();
            if has_more {
                return Err(usage());
            }
            let (address, name) = Words::address_and_name(words.positional)?;
            return Ok(Self::Probe { address, name });
        }
        let opening = Words::opening(
            words.demo,
            words.hero,
            words.recording,
            words.perspective,
            words.positional,
        )?;
        let refused = |problem: String| {
            io::Error::new(io::ErrorKind::InvalidInput, format!("{problem}\n{COOK}"))
        };
        let pack = words.pack.ok_or_else(|| {
            refused(
                "--pack DIR is missing: the game cannot draw anything without its assets.".into(),
            )
        })?;
        check_pack(&pack)
            .map_err(|err| refused(format!("--pack {} cannot be used: {err}.", pack.display())))?;
        Ok(Self::Window(WindowOptions {
            opening,
            pack,
            keymap: words.keymap,
            recordings_dir: words.recordings_dir,
            server: words.server,
            local_server: words.local_server,
            windowed: words.windowed,
        }))
    }
}
