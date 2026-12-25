//! The dialog of the desktop in which a player chooses a file. It is a program of the desktop's own
//! that prints the path, so the client needs no toolkit and no D-Bus.
use std::{
    io::{self, Read},
    path::PathBuf,
    process::{Child, Command, ExitStatus, Stdio},
};

/// A path, nothing for a dialog that was closed, or why there was no dialog.
pub type Choice = Result<Option<PathBuf>, String>;

/// What a player can be asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    Recording,
    Avatar,
}

/// Dialogs of GNOME and of KDE, of which the first that is there is shown.
#[cfg(unix)]
const fn dialogs(asked: Asked) -> &'static [(&'static str, &'static [&'static str])] {
    match asked {
        Asked::Recording => &[
            (
                "zenity",
                &[
                    "--file-selection",
                    "--title=Open Replay",
                    "--file-filter=Replays (*.drp) | *.drp",
                ],
            ),
            (
                "kdialog",
                &[
                    "--title",
                    "Open Replay",
                    "--getopenfilename",
                    ".",
                    "Replays (*.drp)",
                ],
            ),
        ],
        Asked::Avatar => &[
            (
                "zenity",
                &[
                    "--file-selection",
                    "--title=Choose Avatar",
                    "--file-filter=Pictures (*.png) | *.png",
                ],
            ),
            (
                "kdialog",
                &[
                    "--title",
                    "Choose Avatar",
                    "--getopenfilename",
                    ".",
                    "Pictures (*.png)",
                ],
            ),
        ],
    }
}
/// No other desktop has such a program.
#[cfg(not(unix))]
const fn dialogs(_: Asked) -> &'static [(&'static str, &'static [&'static str])] {
    &[]
}

/// Far more than the longest path. It fits into a pipe, so a dialog never waits for it to be read.
const MAX_PRINTED_BYTES: u64 = 16 << 10;

/// A dialog that is on the screen. It goes away with this.
pub struct FileDialog {
    asked: Asked,
    program: String,
    process: Child,
}

impl FileDialog {
    pub fn ask(asked: Asked) -> Result<Self, String> {
        let shown = Self::show(dialogs(asked));
        let mut dialog = shown.map_err(|reason| match asked {
            Asked::Recording => reason,
            Asked::Avatar => reason.replace("the replay", "the picture"),
        })?;
        dialog.asked = asked;
        Ok(dialog)
    }

    /// What the player chooses in it.
    #[must_use]
    pub fn asked(&self) -> Asked {
        self.asked
    }

    fn show(dialogs: &[(&str, &[&str])]) -> Result<Self, String> {
        for &(program, arguments) in dialogs {
            let mut dialog = Command::new(program);
            dialog.args(arguments).stdin(Stdio::null());
            dialog.stdout(Stdio::piped()).stderr(Stdio::null());
            match dialog.spawn() {
                Ok(process) => {
                    let program = program.to_owned();
                    return Ok(Self {
                        asked: Asked::Recording,
                        program,
                        process,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("cannot run {program}: {error}")),
            }
        }
        let names: Vec<_> = dialogs.iter().map(|(program, _)| *program).collect();
        let names = match names.join(" or ") {
            names if names.is_empty() => names,
            names => format!(" ({names})"),
        };
        Err(format!(
            "no file dialog is installed{names}. Drop the replay on the window instead"
        ))
    }

    /// What the player chose, once they have. It does not wait for them.
    pub fn answer(&mut self) -> Option<Choice> {
        let ended = self.process.try_wait().transpose()?;
        Some(match ended {
            Ok(status) => self.read_answer(status),
            Err(error) => Err(format!("cannot wait for {}: {error}", self.program)),
        })
    }

    fn read_answer(&mut self, status: ExitStatus) -> Choice {
        match status.code() {
            Some(0) => {}
            Some(1) => return Ok(None),
            _ => return Err(format!("{} failed: {status}", self.program)),
        }
        let mut printed = Vec::new();
        if let Some(output) = self.process.stdout.take() {
            let read = output.take(MAX_PRINTED_BYTES).read_to_end(&mut printed);
            read.map_err(|error| format!("cannot read from {}: {error}", self.program))?;
        }
        // The path goes up to the end of its line.
        if printed.last() == Some(&b'\n') {
            printed.pop();
        }
        Ok((!printed.is_empty()).then(|| path(printed)).flatten())
    }
}

impl Drop for FileDialog {
    /// Closes the dialog if it is still open, and leaves no process behind.
    fn drop(&mut self) {
        let closed = self.process.kill().and_then(|()| self.process.wait());
        if let Err(error) = closed {
            tracing::warn!(program = self.program, %error, "cannot close the file dialog");
        }
    }
}

/// Any bytes can be the name of a file.
#[cfg(unix)]
fn path(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    Some(OsString::from_vec(bytes).into())
}
#[cfg(not(unix))]
fn path(bytes: Vec<u8>) -> Option<PathBuf> {
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};

    /// A dialog that runs this script, after one that is not installed.
    fn dialog(script: &str) -> FileDialog {
        let shell = ["-c", script, "dialog", "a b"];
        let dialogs: [(&str, &[&str]); 2] = [("/nonexistent/dialog", &[]), ("/bin/sh", &shell)];
        FileDialog::show(&dialogs).expect("there is a shell")
    }

    /// What is chosen in it.
    fn choose(script: &str) -> Choice {
        let mut dialog = dialog(script);
        dialog.process.wait().expect("the script ends");
        dialog.answer().expect("it has ended")
    }

    #[test]
    fn a_chosen_path_is_taken_to_the_letter() {
        let odd = choose(r#"printf '/replays/%s \377 $(x);\n.drp\n' "$1""#);
        let wanted = OsString::from_vec(b"/replays/a b \xff $(x);\n.drp".to_vec());
        assert_eq!(odd, Ok(Some(wanted.into())));
    }

    #[test]
    fn a_dialog_that_is_closed_chooses_nothing() {
        assert_eq!(choose("exit 1"), Ok(None));
        assert_eq!(choose("exit 0"), Ok(None));
    }

    #[test]
    fn a_dialog_that_breaks_or_is_not_there_says_so() {
        let broken = choose("exit 3").expect_err("it broke");
        assert!(broken.ends_with("failed: exit status: 3"), "{broken}");
        let refused = |dialogs: &[(&str, &[&str])]| match FileDialog::show(dialogs) {
            Ok(_) => panic!("there is no such dialog"),
            Err(reason) => reason,
        };
        assert_eq!(
            refused(&[("/nonexistent/a", &[]), ("/nonexistent/b", &[])]),
            "no file dialog is installed (/nonexistent/a or /nonexistent/b). \
             Drop the replay on the window instead"
        );
        assert_eq!(
            refused(&[]),
            "no file dialog is installed. Drop the replay on the window instead"
        );
    }

    #[test]
    fn a_dialog_that_is_open_goes_away_with_the_client() {
        let mut open = dialog("kill -STOP $$");
        assert_eq!(open.answer(), None, "nobody has answered");
        let process = open.process.id();
        drop(open);
        // One that has ended but was not waited for could still be asked.
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", &format!("kill -0 {process}")]);
        let asked = shell.stderr(Stdio::null()).status().expect("ask for it");
        assert!(!asked.success(), "the process is still there");
    }
}
