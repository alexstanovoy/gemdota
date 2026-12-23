//! The dialog of the desktop in which a player chooses a file. It is a program of the desktop's own
//! that prints the path, so the client needs no toolkit and no D-Bus.
use std::{
    ffi::OsString,
    io,
    os::unix::ffi::OsStringExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

/// A path, nothing for a dialog that was closed, or why there was no dialog.
pub type Choice = Result<Option<PathBuf>, String>;

/// Dialogs of GNOME and of KDE, of which the first that is there is shown.
const DIALOGS: [(&str, &[&str]); 2] = [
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
];

/// Asks for a recording. The answer comes whenever the player gives it.
#[must_use]
pub fn choose_recording() -> mpsc::Receiver<Choice> {
    let (tell, choice) = mpsc::channel();
    let asking = tell.clone();
    let spawned = thread::Builder::new()
        .name("gemdota-file-dialog".to_owned())
        .spawn(move || {
            if asking.send(ask(&DIALOGS)).is_err() {
                tracing::debug!("the client closed before its file dialog");
            }
        });
    if let Err(error) = spawned {
        let reason = format!("cannot show a file dialog: {error}");
        tell.send(Err(reason)).expect("the receiver is right here");
    }
    choice
}

fn ask(dialogs: &[(&str, &[&str])]) -> Choice {
    for &(program, arguments) in dialogs {
        let mut dialog = Command::new(program);
        dialog.args(arguments).stdin(Stdio::null());
        let output = match dialog.stderr(Stdio::null()).output() {
            Ok(output) => output,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("cannot run {program}: {error}")),
        };
        return match output.status.code() {
            Some(0) => Ok(chosen(output.stdout)),
            Some(1) => Ok(None),
            _ => Err(format!("{program} failed: {}", output.status)),
        };
    }
    let names = dialogs.iter().map(|(program, _)| *program);
    let names = names.collect::<Vec<_>>().join(" or ");
    Err(format!(
        "no file dialog is installed ({names}). Drop the replay on the window instead"
    ))
}

/// The path that a dialog printed, up to the end of its line.
fn chosen(mut printed: Vec<u8>) -> Option<PathBuf> {
    if printed.last() == Some(&b'\n') {
        printed.pop();
    }
    (!printed.is_empty()).then(|| OsString::from_vec(printed).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is chosen with a dialog that runs this script, after one that is not installed.
    fn choose(script: &str) -> Choice {
        let shell = ["-c", script, "dialog", "a b"];
        ask(&[("/nonexistent/dialog", &[]), ("/bin/sh", &shell)])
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
        let missing = ask(&[("/nonexistent/a", &[]), ("/nonexistent/b", &[])]);
        assert_eq!(
            missing.expect_err("there is none"),
            "no file dialog is installed (/nonexistent/a or /nonexistent/b). \
             Drop the replay on the window instead"
        );
    }
}
