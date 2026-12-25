//! Runs the real launcher in an installed layout, on every platform. This test
//! program also stands in for the CLI and the update helper, so it has its own `main`.

use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

const LOG: &str = "LAUNCHER_TEST_LOG";
const JOB: &str = "LAUNCHER_TEST_JOB";
const HELPER_EXIT: &str = "LAUNCHER_TEST_HELPER_EXIT";

/// Record the call like the real program would receive it, then play its part.
fn stand_in(log: &str) -> i32 {
    let program = std::env::current_exe().unwrap();
    let name = program.file_stem().unwrap().to_str().unwrap();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let mut calls = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .unwrap();
    writeln!(
        calls,
        "{name} {}",
        serde_json::to_string(&arguments).unwrap()
    )
    .unwrap();
    if name == "update-helper" {
        return std::env::var(HELPER_EXIT).map_or(0, |code| code.parse().unwrap());
    }
    if arguments.first().is_some_and(|command| command == "exec") {
        return 7;
    }
    let updated = format!("{log}.updated");
    if Path::new(&updated).exists() {
        return 0;
    }
    fs::write(updated, "").unwrap();
    fs::write(
        std::env::var_os("AXIOM_UPDATE_HANDOFF").unwrap(),
        std::env::var(JOB).unwrap(),
    )
    .unwrap();
    85
}

struct Installed {
    root: tempfile::TempDir,
    environment: HashMap<&'static str, String>,
}

impl Installed {
    fn new(cli: &str) -> Self {
        let root = tempfile::Builder::new()
            .prefix("astrea-launcher-é 日本 [1]-")
            .tempdir()
            .unwrap();
        let installed = Self {
            environment: HashMap::from([
                (LOG, root.path().join("log").to_str().unwrap().into()),
                (
                    JOB,
                    root.path()
                        .join("pending/job.json")
                        .to_str()
                        .unwrap()
                        .into(),
                ),
            ]),
            root,
        };
        for directory in ["launchers", "bin", "pending", "temporary"] {
            fs::create_dir(installed.path(directory)).unwrap();
        }
        fs::copy(env!("CARGO_BIN_EXE_axiom-launcher"), installed.launcher()).unwrap();
        for program in [&format!("bin/{cli}"), "pending/update-helper.exe"] {
            fs::copy(std::env::current_exe().unwrap(), installed.path(program)).unwrap();
        }
        installed.write_job(
            r#"{"restart":{"frontend":"tui","cwd":"/home/José/日本","resume":"session-1"}}"#,
        );
        installed
    }
    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }
    fn launcher(&self) -> PathBuf {
        self.path("launchers/astreaai.exe")
    }
    fn write_job(&self, job: &str) {
        fs::write(self.path("pending/job.json"), job).unwrap();
    }
    fn run(&self, arguments: &[&str]) -> Output {
        let mut child = Command::new(self.launcher())
            .args(arguments)
            .envs(&self.environment)
            .env("TMPDIR", self.path("temporary"))
            .env("TMP", self.path("temporary"))
            .env("TEMP", self.path("temporary"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Answers "Press Enter". Other launches exit without reading it.
        let _ = child.stdin.take().unwrap().write_all(b"\n");
        let output = child.wait_with_output().unwrap();
        assert_eq!(
            fs::read_dir(self.path("temporary")).unwrap().count(),
            0,
            "left temporary files behind"
        );
        output
    }
    fn calls(&self) -> Vec<(String, Vec<String>)> {
        fs::read_to_string(self.path("log"))
            .unwrap()
            .lines()
            .map(|line| {
                let (name, arguments) = line.split_once(' ').unwrap();
                (name.into(), serde_json::from_str(arguments).unwrap())
            })
            .collect()
    }
}

fn call(name: &str, arguments: &[&str]) -> (String, Vec<String>) {
    (
        name.into(),
        arguments.iter().map(ToString::to_string).collect(),
    )
}

fn passes_arguments_and_exit_code_through_unchanged() {
    // Batch files cut a prompt at its first line, expand %NAME% and run text after &.
    for cli in ["astrea.exe", "axiomcli.exe"] {
        let app = Installed::new(cli);
        let arguments = [
            "exec",
            "line one\nline \"two\"",
            "a&b|c>d^e",
            "%PATH% $HOME !",
            "",
            r"C:\folder with space\",
            "日本 é",
        ];
        assert_eq!(app.run(&arguments).status.code(), Some(7));
        let name = cli.trim_end_matches(".exe");
        assert_eq!(app.calls(), [call(name, &arguments)]);
    }
}

fn installs_an_update_and_reopens_the_same_session() {
    let app = Installed::new("astrea.exe");
    let output = app.run(&["--theme", "dark"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let job = app.environment[JOB].as_str();
    assert_eq!(
        app.calls(),
        [
            call("astrea", &["--theme", "dark"]),
            call("update-helper", &["update", "--apply-job", job]),
            call(
                "astrea",
                &["tui", "--cwd", "/home/José/日本", "--resume", "session-1"]
            ),
        ]
    );
}

fn reports_a_failed_installer() {
    let mut app = Installed::new("astrea.exe");
    app.environment.insert(HELPER_EXIT, "3".into());
    assert_eq!(app.run(&[]).status.code(), Some(3));
    assert_eq!(app.calls().len(), 2);
}

fn reopens_the_installed_version_when_the_update_is_unusable() {
    let damages: [fn(&Installed); 5] = [
        |app| fs::remove_file(app.path("pending/update-helper.exe")).unwrap(),
        |app| fs::remove_file(app.path("pending/job.json")).unwrap(),
        |app| app.write_job("{"),
        |app| app.write_job(r#"{"restart":{"frontend":"desktop"}}"#),
        |app| app.write_job(r#"{"restart":{"frontend":"tui","cwd":""}}"#),
    ];
    for damage in damages {
        let app = Installed::new("astrea.exe");
        damage(&app);
        let output = app.run(&["--theme", "dark"]);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("Nothing was changed."));
        let opened = call("astrea", &["--theme", "dark"]);
        assert_eq!(app.calls(), [opened.clone(), opened]);
    }
}

fn a_failed_update_command_does_not_open_the_app() {
    let app = Installed::new("astrea.exe");
    fs::remove_file(app.path("pending/update-helper.exe")).unwrap();
    let output = app.run(&["update"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("Nothing was changed."));
    assert_eq!(app.calls(), [call("astrea", &["update"])]);
}

fn explains_a_missing_cli() {
    let app = Installed::new("astrea.exe");
    fs::remove_file(app.path("bin/astrea.exe")).unwrap();
    let output = app.run(&[]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Reinstall AstreaAI."));
}

fn main() {
    if let Ok(log) = std::env::var(LOG) {
        std::process::exit(stand_in(&log));
    }
    // `cargo test NAME` and `--list` also reach a test program without a harness.
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let filters: Vec<&String> = arguments.iter().filter(|a| !a.starts_with('-')).collect();
    let list = arguments.iter().any(|argument| argument == "--list");
    let tests: [(&str, fn()); 6] = [
        (
            "passes_arguments_and_exit_code_through_unchanged",
            passes_arguments_and_exit_code_through_unchanged,
        ),
        (
            "installs_an_update_and_reopens_the_same_session",
            installs_an_update_and_reopens_the_same_session,
        ),
        ("reports_a_failed_installer", reports_a_failed_installer),
        (
            "reopens_the_installed_version_when_the_update_is_unusable",
            reopens_the_installed_version_when_the_update_is_unusable,
        ),
        (
            "a_failed_update_command_does_not_open_the_app",
            a_failed_update_command_does_not_open_the_app,
        ),
        ("explains_a_missing_cli", explains_a_missing_cli),
    ];
    for (name, test) in tests {
        if !filters.is_empty() && !filters.iter().any(|filter| name.contains(filter.as_str())) {
            continue;
        }
        if list {
            println!("{name}: test");
        } else {
            test();
            println!("test {name} ... ok");
        }
    }
}
