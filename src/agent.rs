//! Asking a coding agent (Claude Code, pi, Codex or any command) to
//! rewrite a few lines of a diff. The agent cannot change files: it sees
//! the file with the lines marked and answers with their new text, which
//! replaces them as one change.

use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

/// The model `claude` gets unless `merge-resolver.model` names another:
/// small edits do not need a big one.
const CLAUDE_MODEL: &str = "haiku";

/// Larger files are shown to the agent only around the marked lines.
const MAX_LINES: usize = 1500;
const CONTEXT: usize = 300;

const SYSTEM: &str = "You rewrite one marked part of a file as the user asks. \
Reply with only the new text of that part, in a single fenced code block, and \
nothing else: no explanation, no lines from outside the part. Keep the style \
and indentation of the file. An empty code block deletes the part.";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Program {
    /// Claude Code, run as `claude -p` without tools.
    Claude,
    /// pi, run as `pi -p` without tools.
    Pi,
    /// Codex, run as `codex exec` in a read-only sandbox. It has no way to
    /// turn its tools off, but it cannot change files.
    Codex,
    /// Any shell command that reads the prompt on stdin and prints the answer.
    Shell(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    program: Program,
    model: Option<String>,
    /// More arguments for a known agent, as in `pi --thinking low`.
    extra: Vec<String>,
}

/// Short model names an agent does not resolve well by itself: pi
/// matches a bare `kimi` to whichever provider lists it first.
fn model_id(program: &Program, model: String) -> String {
    match (program, model.as_str()) {
        (Program::Pi, "kimi") => "kimi-coding/kimi-for-coding".into(),
        _ => model,
    }
}

fn git_config(key: &str) -> Option<String> {
    let out = Command::new("git")
        .args(["config", "--get", key])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let value = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !value.is_empty()).then_some(value)
}

impl Agent {
    /// The agent of `git config merge-resolver.agent`, with the model of
    /// `merge-resolver.model`.
    pub fn from_git_config() -> Option<Agent> {
        Agent::new(
            &git_config("merge-resolver.agent")?,
            git_config("merge-resolver.model"),
        )
    }

    /// `agent` is `claude`, `pi` or `codex`, optionally followed by more
    /// arguments for it, or else a shell command.
    pub fn new(agent: &str, model: Option<String>) -> Option<Agent> {
        let mut words = agent.split_whitespace();
        let first = words.next()?;
        let known = match first {
            "claude" => Some(Program::Claude),
            "pi" => Some(Program::Pi),
            "codex" => Some(Program::Codex),
            _ => None,
        };
        let (program, extra) = match known {
            Some(program) => (program, words.map(String::from).collect()),
            None => (Program::Shell(agent.trim().into()), Vec::new()),
        };
        let model = match program {
            Program::Claude => model.or(Some(CLAUDE_MODEL.into())),
            _ => model,
        }
        .map(|m| model_id(&program, m));
        Some(Agent {
            program,
            model,
            extra,
        })
    }

    /// How the agent is called on screen, as in `claude (haiku)`.
    pub fn name(&self) -> String {
        let program = match &self.program {
            Program::Claude => "claude",
            Program::Pi => "pi",
            Program::Codex => "codex",
            Program::Shell(cmd) => cmd.split_whitespace().next().unwrap_or("agent"),
        };
        match &self.model {
            Some(model) => format!("{program} ({model})"),
            None => program.to_string(),
        }
    }

    fn command(&self) -> Command {
        let model = self.model.as_deref();
        match &self.program {
            Program::Claude => {
                let mut cmd = Command::new("claude");
                cmd.args(["-p", "--tools", "", "--no-session-persistence"])
                    .args(["--system-prompt", SYSTEM]);
                if let Some(model) = model {
                    cmd.args(["--model", model]);
                }
                cmd.args(&self.extra);
                cmd
            }
            Program::Pi => {
                let mut cmd = Command::new("pi");
                cmd.args(["-p", "--no-tools", "--no-session"])
                    .args(["--no-context-files", "--no-skills", "--no-prompt-templates"])
                    .args(["--system-prompt", SYSTEM]);
                if let Some(model) = model {
                    cmd.args(["--model", model]);
                }
                cmd.args(&self.extra);
                cmd
            }
            Program::Codex => {
                let mut cmd = Command::new("codex");
                cmd.args(["exec", "--sandbox", "read-only", "--ephemeral"])
                    .args(["--skip-git-repo-check", "--color", "never"]);
                if let Some(model) = model {
                    cmd.args(["-m", model]);
                }
                // The prompt comes on stdin.
                cmd.args(&self.extra).arg("-");
                cmd
            }
            Program::Shell(line) => {
                let mut cmd = Command::new("sh");
                cmd.args(["-c", line]);
                if let Some(model) = &self.model {
                    cmd.env("MERGE_RESOLVER_MODEL", model);
                }
                cmd
            }
        }
    }

    /// Starts the agent on a prompt from [`prompt`].
    pub fn start(&self, prompt: String) -> io::Result<Job> {
        let prompt = match self.program {
            Program::Claude | Program::Pi => prompt,
            // Without a way to set a system prompt, the instructions come
            // with the prompt.
            Program::Codex | Program::Shell(_) => format!("{SYSTEM}\n\n{prompt}"),
        };
        let mut child = self
            .command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let mut stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");
        thread::spawn(move || {
            let _ = stdin.write_all(prompt.as_bytes());
        });
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let errors = thread::spawn(move || {
                let mut text = String::new();
                let _ = stderr.read_to_string(&mut text);
                text
            });
            let mut text = String::new();
            let _ = stdout.read_to_string(&mut text);
            let _ = tx.send((text, errors.join().unwrap_or_default()));
        });
        Ok(Job {
            child,
            output: rx,
            name: self.name(),
        })
    }
}

/// A running agent. Dropping it stops the agent.
pub struct Job {
    child: Child,
    output: Receiver<(String, String)>,
    pub name: String,
}

impl Job {
    /// The agent's answer once it is done: what it printed, or why it failed.
    pub fn poll(&mut self) -> Option<Result<String, String>> {
        let (out, err) = match self.output.try_recv() {
            Ok(both) => both,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => (String::new(), String::new()),
        };
        let status = self.child.wait();
        Some(match status {
            Ok(s) if s.success() => Ok(out),
            Ok(s) => {
                let why = err
                    .lines()
                    .chain(out.lines())
                    .find(|l| !l.trim().is_empty())
                    .map_or_else(|| s.to_string(), |l| l.trim().to_string());
                Err(why)
            }
            Err(e) => Err(e.to_string()),
        })
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A code fence that none of the lines can close: longer than any run of
/// backticks in them.
fn fence(lines: &[String]) -> String {
    let longest = lines
        .iter()
        .flat_map(|l| l.split(|c| c != '`'))
        .map(str::len)
        .max()
        .unwrap_or(0);
    "`".repeat(longest.max(2) + 1)
}

/// What the agent is asked: to rewrite `lines[part]` of the file `name`
/// as `instruction` says. `old` is the old version of those lines in the
/// diff, if there is one, so that the agent knows what changed.
pub fn prompt(
    name: &str,
    lines: &[String],
    part: std::ops::Range<usize>,
    old: &[String],
    instruction: &str,
) -> String {
    let from = if lines.len() > MAX_LINES {
        part.start.saturating_sub(CONTEXT)
    } else {
        0
    };
    let to = if lines.len() > MAX_LINES {
        (part.end + CONTEXT).min(lines.len())
    } else {
        lines.len()
    };
    let fence = fence(lines);
    let mut p = format!("File: {name}\n\nInstruction: {}\n\n", instruction.trim());
    p += &format!(
        "Rewrite lines {}-{} of the file, which are between the lines \
         `>>>>>>> START` and `<<<<<<< END` below. The markers are not part \
         of the file.\n\n",
        part.start + 1,
        part.end
    );
    if !old.is_empty() {
        p += &format!(
            "These lines are a change under review. Before it, they read:\n\n{fence}\n{}\n{fence}\n\n",
            old.join("\n")
        );
    }
    if from > 0 || to < lines.len() {
        p += &format!("Lines {}-{} of the file:\n\n", from + 1, to);
    } else {
        p += "The file:\n\n";
    }
    p += &fence;
    p.push('\n');
    for (i, line) in lines.iter().enumerate().take(to).skip(from) {
        if i == part.start {
            p += ">>>>>>> START\n";
        }
        p += line;
        p.push('\n');
        if i + 1 == part.end {
            p += "<<<<<<< END\n";
        }
    }
    p += &fence;
    p.push('\n');
    p
}

/// The new lines in an answer: the inside of its first code block, or the
/// whole answer if it has none.
pub fn answer(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let open = lines.iter().position(|l| l.trim_start().starts_with("```"));
    let body: &[&str] = match open {
        Some(i) => {
            let ticks = lines[i].trim_start().chars().take_while(|&c| c == '`').count();
            let close = lines[i + 1..]
                .iter()
                .position(|l| {
                    let l = l.trim();
                    l.len() >= ticks && l.chars().all(|c| c == '`')
                })
                .map_or(lines.len(), |n| i + 1 + n);
            &lines[i + 1..close]
        }
        None => {
            let start = lines.iter().position(|l| !l.trim().is_empty()).unwrap_or(0);
            let end = lines
                .iter()
                .rposition(|l| !l.trim().is_empty())
                .map_or(start, |n| n + 1);
            &lines[start..end]
        }
    };
    body.iter().map(|l| l.trim_end_matches('\r').to_string()).collect()
}

#[cfg(test)]
#[path = "agent_tests.rs"]
mod tests;
