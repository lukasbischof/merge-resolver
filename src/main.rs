//! merge-resolver: a three-pane terminal merge tool for `git mergetool`.

mod agent;
mod app;
mod doc;
mod files;
mod input;
mod keys;
mod layout;
mod merge;
mod stage;
mod motion;
mod syntax;
mod text;
mod ui;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use ratatui::crossterm::cursor::SetCursorStyle;
use ratatui::crossterm::event::{self, Event};
use ratatui::crossterm::execute;

use app::{App, Mode};
use doc::Doc;
use agent::Agent;
use files::DirDiff;
use input::read;

const USAGE: &str = "\
Usage: merge-resolver [--auto-apply] BASE LOCAL REMOTE MERGED
       merge-resolver --diff [--autosave] OLD NEW [NAME]

Resolves a three-way merge in the terminal and writes the result to MERGED.
With --diff, shows OLD and NEW side by side instead; NEW can be edited when
it is the working tree file NAME (or when NAME is left out). If OLD and NEW
are directories (git difftool -d), a tree lists the files that differ.

  --auto-apply   apply non-conflicting changes on start
  --diff         compare two files, for git difftool
  --autosave     with --diff: write changes when switching files and quitting

Git setup (~/.gitconfig):

  [merge]
      tool = merge-resolver
  [mergetool \"merge-resolver\"]
      cmd = merge-resolver \"$BASE\" \"$LOCAL\" \"$REMOTE\" \"$MERGED\"
      trustExitCode = true
  [diff]
      tool = merge-resolver
  [difftool \"merge-resolver\"]
      cmd = merge-resolver --diff \"$LOCAL\" \"$REMOTE\" \"$MERGED\"
  [difftool]
      prompt = false
      trustExitCode = true

Press <space>? inside the tool for the key bindings.";

/// The git operation in progress, to label the incoming side.
fn git_operation() -> Option<String> {
    let heads = [
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
        ("REBASE_HEAD", "rebase"),
        ("MERGE_HEAD", "merge"),
    ];
    for (head, name) in heads {
        let out = Command::new("git")
            .args(["rev-parse", "--short", "--verify", "--quiet", head])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if out.status.success() {
            return Some(format!(
                "{name} {}",
                String::from_utf8_lossy(&out.stdout).trim()
            ));
        }
    }
    None
}

fn load(paths: &[PathBuf], auto_apply: bool) -> Result<App, String> {
    let base = read(&paths[0], true)?;
    let left = read(&paths[1], false)?;
    let right = read(&paths[2], false)?;
    let crlf = if left.lines.is_empty() {
        right.crlf
    } else {
        left.crlf
    };
    let final_newline =
        input::merge_final_newline(base.final_newline, left.final_newline, right.final_newline);
    let mut app = App::new(
        Doc::new(base.lines, left.lines, right.lines, auto_apply),
        paths[3].clone(),
    );
    app.eol = if crlf { "\r\n" } else { "\n" };
    app.final_newline = final_newline;
    app.titles[1] = format!("Result  {}", paths[3].display());
    if let Some(op) = git_operation() {
        app.titles[2] = format!("Incoming  {op}");
    }
    Ok(app)
}

/// Whether two paths name the same existing file.
fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Opens a comparison. git hands the new file over as a temporary copy
/// unless it is the working tree file, so only that one may be edited.
fn load_diff(paths: &[PathBuf], options: files::Options) -> Result<App, String> {
    let name = paths.get(2).unwrap_or(&paths[1]);
    let editable = paths.len() == 2 || same_file(&paths[1], name);
    let mut app = files::load_diff(&paths[0], &paths[1], &name.display().to_string(), editable)?;
    app.autosave = options.autosave;
    app.agent = options.agent;
    Ok(app)
}

/// What is on screen: one file, or the files of two directories.
enum Screen {
    File(Box<App>),
    Dir(Box<DirDiff>),
}

impl Screen {
    fn app(&self) -> &App {
        match self {
            Screen::File(app) => app,
            Screen::Dir(dd) => dd.app(),
        }
    }

    fn quit(&self) -> Option<i32> {
        match self {
            Screen::File(app) => app.quit,
            Screen::Dir(dd) => dd.quit,
        }
    }

    /// Whether an agent is at work, so the screen must not wait for keys.
    fn busy(&self) -> bool {
        match self {
            Screen::File(app) => app.job.is_some(),
            Screen::Dir(dd) => dd.busy(),
        }
    }

    fn poll_agents(&mut self) {
        match self {
            Screen::File(app) => {
                app.poll_agent();
            }
            Screen::Dir(dd) => {
                dd.poll_agents();
            }
        }
    }

    fn handle_key(&mut self, key: keys::Key) {
        match self {
            Screen::File(app) => app.handle_key(key),
            Screen::Dir(dd) => dd.handle_key(key),
        }
    }

    fn draw(&mut self, f: &mut ratatui::Frame) {
        match self {
            Screen::File(app) => ui::draw(f, app),
            Screen::Dir(dd) => ui::draw_dir(f, dd),
        }
    }
}

fn run(screen: &mut Screen) -> io::Result<i32> {
    let mut terminal = ratatui::try_init()?;
    let mut bar_cursor = false;
    let result = loop {
        if let Err(e) = terminal.draw(|f| screen.draw(f)) {
            break Err(e);
        }
        if let Some(code) = screen.quit() {
            break Ok(code);
        }
        // Coloring the rest of the code goes on until a key is pressed.
        if screen.app().highlighting && !event::poll(Duration::ZERO).unwrap_or(true) {
            continue;
        }
        // While an agent works, the screen shows that it does and takes its
        // answer as soon as it is there.
        if screen.busy() && !event::poll(Duration::from_millis(100)).unwrap_or(true) {
            screen.poll_agents();
            continue;
        }
        match event::read() {
            Ok(Event::Key(k)) => {
                for key in keys::from_event(k) {
                    screen.handle_key(key);
                }
            }
            Ok(_) => {}
            Err(e) => break Err(e),
        }
        let mode = screen.app().mode;
        let want_bar = matches!(
            mode,
            Mode::Insert | Mode::Cmd | Mode::Search(_) | Mode::Ask
        );
        if want_bar != bar_cursor {
            bar_cursor = want_bar;
            let style = if want_bar {
                SetCursorStyle::SteadyBar
            } else {
                SetCursorStyle::SteadyBlock
            };
            let _ = execute!(io::stdout(), style);
        }
    };
    let _ = execute!(io::stdout(), SetCursorStyle::DefaultUserShape);
    ratatui::restore();
    result
}

#[derive(Debug, PartialEq)]
enum Cli {
    Help,
    Version,
    Usage,
    Run {
        paths: Vec<PathBuf>,
        auto_apply: bool,
    },
    Diff {
        paths: Vec<PathBuf>,
        autosave: bool,
    },
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Cli {
    let mut auto_apply = false;
    let mut diff = false;
    let mut autosave = false;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut only_paths = false;
    for arg in args {
        match arg.as_str() {
            _ if only_paths => paths.push(arg.into()),
            "--" => only_paths = true,
            "-h" | "--help" => return Cli::Help,
            "-V" | "--version" => return Cli::Version,
            "--auto-apply" => auto_apply = true,
            "--diff" => diff = true,
            "--autosave" => autosave = true,
            _ => paths.push(arg.into()),
        }
    }
    if diff {
        return match paths.len() {
            2 | 3 if !auto_apply => Cli::Diff { paths, autosave },
            _ => Cli::Usage,
        };
    }
    if paths.len() != 4 || autosave {
        return Cli::Usage;
    }
    Cli::Run { paths, auto_apply }
}

fn main() -> ExitCode {
    let (paths, auto_apply, diff, autosave) = match parse_args(std::env::args().skip(1)) {
        Cli::Help => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Cli::Version => {
            println!("merge-resolver {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Cli::Usage => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
        Cli::Run { paths, auto_apply } => (paths, auto_apply, false, false),
        Cli::Diff { paths, autosave } => (paths, false, true, autosave),
    };
    let colors = std::env::var("COLORTERM").unwrap_or_default();
    ui::set_truecolor(colors.contains("truecolor") || colors.contains("24bit"));

    let options = files::Options {
        autosave,
        agent: if diff { Agent::from_git_config() } else { None },
    };
    let loaded = if diff && paths[0].is_dir() && paths[1].is_dir() {
        DirDiff::open(&paths[0], &paths[1], options).map(|d| Screen::Dir(Box::new(d)))
    } else if diff {
        load_diff(&paths, options).map(|a| Screen::File(Box::new(a)))
    } else {
        load(&paths, auto_apply).map(|a| Screen::File(Box::new(a)))
    };
    let mut screen = match loaded {
        Ok(screen) => screen,
        Err(e) => {
            eprintln!("merge-resolver: {e}");
            return ExitCode::from(2);
        }
    };
    match run(&mut screen) {
        Ok(code) => {
            let _ = io::stdout().flush();
            ExitCode::from(code as u8)
        }
        Err(e) => {
            eprintln!("merge-resolver: terminal error: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli(args: &[&str]) -> Cli {
        parse_args(args.iter().map(|a| a.to_string()))
    }

    fn run(auto_apply: bool) -> Cli {
        Cli::Run {
            paths: ["b", "l", "r", "m"].map(PathBuf::from).to_vec(),
            auto_apply,
        }
    }

    #[test]
    fn nothing_is_applied_on_start_unless_asked_for() {
        assert_eq!(cli(&["b", "l", "r", "m"]), run(false));
    }

    #[test]
    fn the_auto_apply_flag_applies_non_conflicting_changes_on_start() {
        assert_eq!(cli(&["--auto-apply", "b", "l", "r", "m"]), run(true));
    }

    #[test]
    fn the_diff_flag_takes_two_files_and_an_optional_name() {
        let diff = |p: &[&str]| Cli::Diff {
            paths: p.iter().map(PathBuf::from).collect(),
            autosave: false,
        };
        assert_eq!(cli(&["--diff", "a", "b"]), diff(&["a", "b"]));
        assert_eq!(cli(&["--diff", "a", "b", "n"]), diff(&["a", "b", "n"]));
        assert_eq!(cli(&["--diff", "a"]), Cli::Usage);
        assert_eq!(cli(&["--diff", "b", "l", "r", "m"]), Cli::Usage);
    }

    #[test]
    fn autosave_is_only_for_diffs() {
        assert_eq!(
            cli(&["--diff", "--autosave", "a", "b"]),
            Cli::Diff {
                paths: ["a", "b"].map(PathBuf::from).to_vec(),
                autosave: true,
            }
        );
        assert_eq!(cli(&["--autosave", "b", "l", "r", "m"]), Cli::Usage);
    }
}
