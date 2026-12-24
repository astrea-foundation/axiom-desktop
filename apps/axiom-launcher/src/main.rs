//! The `astreaai` and `astrea` commands on Windows.
//!
//! Windows cannot replace the CLI while it runs, and a terminal takes its prompt
//! back as soon as the program it started exits. This launcher stays open instead:
//! it runs the CLI, and when the CLI has prepared an update and closed, it runs the
//! installer and reopens the same session in the same terminal.
//!
//! It has to be a program. PowerShell refuses to run script launchers under the
//! default Windows execution policy, and batch files change or run parts of their
//! arguments, such as a prompt that contains `&` or a second line.

use std::{
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context as _, ensure};
use serde::Deserialize;

/// Names the file where the CLI leaves the path of a prepared update.
const HANDOFF: &str = "AXIOM_UPDATE_HANDOFF";
/// The CLI's exit code after it has written that file.
const UPDATE_READY: i32 = 85;

#[derive(Deserialize)]
struct Job {
    restart: Restart,
}

#[derive(Deserialize)]
struct Restart {
    cwd: String,
    resume: Option<String>,
}

struct Update {
    job: PathBuf,
    helper: PathBuf,
    restart: Vec<OsString>,
}

/// Check the prepared update before anything is replaced. The installer verifies
/// the job and its signed manifest again.
fn read_update(handoff: &Path) -> anyhow::Result<Update> {
    let job = PathBuf::from(
        fs::read_to_string(handoff)
            .context("The update was not handed over.")?
            .trim(),
    );
    let helper = job.with_file_name("update-helper.exe");
    ensure!(helper.is_file(), "The update helper is missing.");
    let Restart { cwd, resume } =
        serde_json::from_slice::<Job>(&fs::read(&job).context("The update cannot be read.")?)
            .context("The update does not name the folder to reopen.")?
            .restart;
    ensure!(
        !cwd.is_empty(),
        "The update does not name the folder to reopen."
    );
    let mut restart = vec!["tui".into(), "--cwd".into(), cwd.into()];
    if let Some(session) = resume.filter(|session| !session.is_empty()) {
        restart.extend(["--resume".into(), session.into()]);
    }
    Ok(Update {
        job,
        helper,
        restart,
    })
}

fn cli(launcher: &Path) -> anyhow::Result<PathBuf> {
    let bin = launcher
        .parent()
        .and_then(Path::parent)
        .context("Unknown installation folder")?
        .join("bin");
    // Releases before 0.2 installed the CLI as axiomcli.exe.
    ["astrea.exe", "axiomcli.exe"]
        .map(|name| bin.join(name))
        .into_iter()
        .find(|file| file.is_file())
        .with_context(|| {
            format!(
                "The CLI is missing from {}. Reinstall AstreaAI.",
                bin.display()
            )
        })
}

fn run(
    program: &Path,
    arguments: impl IntoIterator<Item = impl AsRef<OsStr>>,
    handoff: &Path,
) -> anyhow::Result<i32> {
    let status = Command::new(program)
        .args(arguments)
        .env(HANDOFF, handoff)
        .status()
        .with_context(|| format!("Could not start {}", program.display()))?;
    Ok(status.code().unwrap_or(1))
}

fn launch() -> anyhow::Result<i32> {
    // An update renames this program's file while it runs, so resolve it only once.
    let launcher = std::env::current_exe()?;
    let mut arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    let directory = tempfile::Builder::new()
        .prefix("axiom-console-")
        .tempdir()?;
    let handoff = directory.path().join("handoff");
    loop {
        let code = run(&cli(&launcher)?, &arguments, &handoff)?;
        if code != UPDATE_READY {
            return Ok(code);
        }
        let update = read_update(&handoff);
        let _ = fs::remove_file(&handoff);
        let update = match update {
            Ok(update) => update,
            Err(error) => {
                // The installer has not started, so the version that just closed
                // still works. Reopen it unless this was a plain update command.
                eprintln!("AstreaAI could not start the update. Nothing was changed. {error}");
                if arguments.iter().any(|argument| argument == "update") {
                    return Ok(1);
                }
                eprintln!("Press Enter to reopen the installed version.");
                io::stdin().read_line(&mut String::new())?;
                continue;
            }
        };
        let job = [
            OsStr::new("update"),
            "--apply-job".as_ref(),
            update.job.as_ref(),
        ];
        let code = run(&update.helper, job, &handoff)?;
        if code != 0 {
            return Ok(code);
        }
        arguments = update.restart;
    }
}

fn main() {
    // Ctrl+C reaches the CLI as well, which decides what to stop. Stay open for it.
    let _ = ctrlc::set_handler(|| {});
    let code = launch().unwrap_or_else(|error| {
        eprintln!("astrea: {error:#}");
        1
    });
    std::process::exit(code);
}
