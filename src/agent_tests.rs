use super::*;

fn lines(s: &[&str]) -> Vec<String> {
    s.iter().map(|l| l.to_string()).collect()
}

#[test]
fn claude_gets_haiku_unless_a_model_is_named() {
    assert_eq!(Agent::new("claude", None).unwrap().name(), "claude (haiku)");
    let sonnet = Agent::new("claude", Some("sonnet".into())).unwrap();
    assert_eq!(sonnet.name(), "claude (sonnet)");
    assert_eq!(Agent::new("my-agent --fast", None).unwrap().name(), "my-agent");
    assert_eq!(Agent::new("  ", None), None);
}

#[test]
fn claude_runs_without_tools_or_saved_sessions() {
    let cmd = Agent::new("claude", None).unwrap().command();
    let args: Vec<String> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(cmd.get_program(), "claude");
    assert!(args.windows(2).any(|w| w == ["--tools", ""]), "{args:?}");
    assert!(args.windows(2).any(|w| w == ["--model", "haiku"]), "{args:?}");
    assert!(args.contains(&"-p".to_string()));
    assert!(args.contains(&"--no-session-persistence".to_string()));
}

fn args(agent: &Agent) -> Vec<String> {
    agent
        .command()
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

#[test]
fn pi_runs_without_tools_and_kimi_means_kimi_for_coding() {
    let pi = Agent::new("pi", Some("kimi".into())).unwrap();
    assert_eq!(pi.name(), "pi (kimi-coding/kimi-for-coding)");
    assert_eq!(pi.command().get_program(), "pi");
    let a = args(&pi);
    for flag in ["-p", "--no-tools", "--no-session", "--no-context-files"] {
        assert!(a.contains(&flag.to_string()), "{flag} in {a:?}");
    }
    assert!(a.windows(2).any(|w| w == ["--model", "kimi-coding/kimi-for-coding"]));
    // Exact ids go through as they are, and pi keeps its own default.
    let k3 = Agent::new("pi", Some("kimi-coding/k3".into())).unwrap();
    assert!(args(&k3).windows(2).any(|w| w == ["--model", "kimi-coding/k3"]));
    assert!(!args(&Agent::new("pi", None).unwrap()).contains(&"--model".to_string()));
}

#[test]
fn codex_runs_read_only_and_reads_the_prompt_from_stdin() {
    let codex = Agent::new("codex", Some("gpt-6-luna".into())).unwrap();
    assert_eq!(codex.name(), "codex (gpt-6-luna)");
    let a = args(&codex);
    assert_eq!(a.first().map(String::as_str), Some("exec"));
    assert!(a.windows(2).any(|w| w == ["--sandbox", "read-only"]), "{a:?}");
    assert!(a.windows(2).any(|w| w == ["-m", "gpt-6-luna"]));
    assert!(a.contains(&"--ephemeral".to_string()));
    assert_eq!(a.last().map(String::as_str), Some("-"));
}

#[test]
fn a_known_agent_takes_more_arguments() {
    let pi = Agent::new("pi --thinking low", Some("kimi".into())).unwrap();
    assert_eq!(pi.name(), "pi (kimi-coding/kimi-for-coding)");
    assert!(args(&pi).ends_with(&["--thinking".to_string(), "low".to_string()]));
    let codex = Agent::new("codex -c x=1", None).unwrap();
    assert!(args(&codex).ends_with(&["-c".into(), "x=1".into(), "-".into()]));
}

#[test]
fn the_prompt_marks_the_part_and_shows_its_old_version() {
    let file = lines(&["a", "fn f() {}", "c"]);
    let p = prompt("src/x.rs", &file, 1..2, &lines(&["fn g() {}"]), "rename it");
    assert!(p.contains("File: src/x.rs"));
    assert!(p.contains("Instruction: rename it"));
    assert!(p.contains("Rewrite lines 2-2"));
    assert!(p.contains("a\n>>>>>>> START\nfn f() {}\n<<<<<<< END\nc\n"), "{p}");
    assert!(p.contains("Before it, they read:\n\n```\nfn g() {}\n```"), "{p}");
}

#[test]
fn the_fence_is_longer_than_any_backticks_in_the_file() {
    let file = lines(&["```rust", "x", "```"]);
    let p = prompt("README.md", &file, 0..1, &[], "fix");
    assert!(p.contains("````\n>>>>>>> START\n```rust"), "{p}");
    assert!(!p.contains("Before it"));
}

#[test]
fn a_large_file_is_shown_around_the_part() {
    let file: Vec<String> = (1..=3000).map(|n| n.to_string()).collect();
    let p = prompt("big.txt", &file, 2000..2001, &[], "fix");
    assert!(p.contains("Lines 1701-2301 of the file"), "{}", &p[..300]);
    assert!(!p.contains("\n1\n"));
}

#[test]
fn the_answer_is_the_inside_of_its_first_code_block() {
    let text = "Here you go:\n```rust\nfn a() {\n    1\n}\n```\nDone.";
    assert_eq!(answer(text), ["fn a() {", "    1", "}"]);
    assert_eq!(answer("````\n```\nx\n````\n"), ["```", "x"]);
    assert_eq!(answer("```\n```"), Vec::<String>::new());
}

#[test]
fn an_answer_without_a_code_block_is_taken_whole() {
    assert_eq!(answer("\nfn a() {}\n  b\n\n"), ["fn a() {}", "  b"]);
}

#[test]
fn a_shell_agent_reads_the_prompt_and_its_answer_comes_back() {
    let agent = Agent::new("tr a-z A-Z", Some("tiny".into())).unwrap();
    let mut job = agent.start("hello".into()).unwrap();
    let out = loop {
        if let Some(r) = job.poll() {
            break r;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let out = out.unwrap();
    assert!(out.ends_with("HELLO"), "{out}");
    assert!(out.starts_with("YOU REWRITE"), "the instructions come first");
}

#[test]
fn a_failing_agent_reports_why() {
    let agent = Agent::new("echo 'no credits' >&2; exit 3", None).unwrap();
    let mut job = agent.start(String::new()).unwrap();
    let out = loop {
        if let Some(r) = job.poll() {
            break r;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(out, Err("no credits".into()));
}
