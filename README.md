# merge-resolver

A three-pane terminal merge tool for `git mergetool`, modelled on IntelliJ's merge dialog and driven by vim keys.

```
 Local                  │ Result                 │ Incoming
»  14  lat_dms = ...    │●  14  "#{latitude}..." │«  14  lat_dir = ...
```

The left pane shows your local version, the right pane the incoming one, and the middle pane the editable result.

## Build

Requires Rust 1.88 or newer (`rustup update stable`) and a C compiler, which builds the regex engine of the syntax highlighter.

```sh
cargo build --release
```

The binary is written to `target/release/merge-resolver`. It has no runtime dependencies, so you can copy it anywhere on your `PATH`.

## Install

To build and copy it to `~/.cargo/bin` in one step:

```sh
cargo install --path .
```

Add to `~/.gitconfig`:

```ini
[merge]
    tool = merge-resolver
[mergetool "merge-resolver"]
    cmd = merge-resolver "$BASE" "$LOCAL" "$REMOTE" "$MERGED"
    trustExitCode = true
```

Then run `git mergetool` during a conflicted merge, rebase or cherry-pick.

## Diff tool

With `--diff` it compares two files side by side instead, like IntelliJ's diff dialog: the old version on the left, the new one on the right.

```ini
[diff]
    tool = merge-resolver
[difftool "merge-resolver"]
    cmd = merge-resolver --diff "$LOCAL" "$REMOTE" "$MERGED"
[difftool]
    prompt = false
    trustExitCode = true
```

Then `git difftool` (or `git difftool HEAD~3`, `git difftool --staged`, …) opens one file after the other.

Added lines are green, changed lines blue and deleted lines gray, with the changed words marked. `n` / `N` jump between differences.

- `L` replaces the difference under the cursor with the old version. Select lines first (`V`, then `j` / `k`) and `L` takes the old version of just those lines.
- `<space>L` takes the whole old file.
- Editing keys in the old pane (`i`, `o`, `x`, `dd`, `p`, …) edit the new file on the same row; the old file never changes.
- `:w` saves; `u` undoes a change, including an `L`.

With `--autosave`, the new file is written when you quit (and, with a file tree, when you switch to another file), so `q` never asks you to save:

```ini
[difftool "merge-resolver"]
    cmd = merge-resolver --diff --autosave "$LOCAL" "$REMOTE" "$MERGED"
```

Comparing two commits shows a read-only copy instead.

### Staging

In a git working tree, `<space>s` stages the difference under the cursor, like `git add -p` for one hunk, and unstages it if it is staged already. `<space>S` stages or unstages the whole file. Unsaved changes are written first, so what is staged is what the file holds.

A staged difference is teal instead of green, blue or gray, has a `●` in the new file's gutter and a `staged` tag at the end of its first line, and the status line says `staged` while the cursor is on it. The new file's heading counts them, as in `● 2 of 5 staged`.

Staging works in any comparison with the working tree: with `git difftool -d HEAD` you see everything you changed, staged or not; with plain `git difftool -d`, which compares the index with the working tree, a difference stays on screen once you stage it, now marked as staged.

`q` or `:q` closes the file and moves on to the next one; `:q!` discards unsaved changes, and `:cq` stops `git difftool` from showing the remaining files.

### Asking an agent to change it

For small changes ("I don't like this function, make it iterative"), an agent can rewrite a difference for you. Name it in `~/.gitconfig`:

```ini
[merge-resolver]
    agent = claude
    model = haiku
```

On a difference, press `<space>c`, type what should change and press `Enter`. To ask about other lines, select them in the new file with `V` first. The status line shows the agent at work; you can keep reading meanwhile, and `Esc` stops it.

The agent sees the whole file (around the lines, for files over 1500 lines) with the lines marked, and their old version, and answers with their new text only. That text replaces the lines as one change, which the diff shows like any other and `u` undoes. It cannot change files itself, and if you change the file while it works, its answer is dropped.

#### Agents

| `agent` | Runs | `model` |
|---|---|---|
| `claude` | [Claude Code](https://claude.com/claude-code) as `claude -p` with no tools | `haiku` unless set; `sonnet`, `opus` or a full model id |
| `pi` | [pi](https://pi.dev) as `pi -p` with no tools, no session, no `AGENTS.md` / `CLAUDE.md`, skills or prompt templates | pi's default unless set; `kimi` (short for `kimi-coding/kimi-for-coding`), or any `provider/id` from `pi --list-models` |
| `codex` | [Codex](https://developers.openai.com/codex/cli) as `codex exec` in a read-only sandbox, without saving the session | Codex's default unless set; any model your Codex account offers, as for `codex -m` |
| anything else | a shell command | passed as `$MERGE_RESOLVER_MODEL` |

Each agent has to be installed and signed in already (`claude`, `pi` with `/login`, `codex login`); merge-resolver only runs it.

pi with Kimi:

```ini
[merge-resolver]
    agent = pi
    model = kimi
```

Codex with a ChatGPT model:

```ini
[merge-resolver]
    agent = codex
    model = gpt-6-luna
```

More arguments after the agent's name are passed on to it, as in `agent = pi --thinking low` or `agent = codex -c model_reasoning_effort=low`.

Codex has no way to turn its tools off, so it may read files in the repository before it answers; the read-only sandbox keeps it from changing any.

Any other agent works too: `agent` is then run as a shell command that reads the prompt on stdin and prints the new lines on stdout, in a fenced code block or bare, and exits with status 0. The model is passed to it as `$MERGE_RESOLVER_MODEL`, which the command can use:

```ini
[merge-resolver]
    agent = my-agent --quiet --model "$MERGE_RESOLVER_MODEL"
    model = small
```

### All changed files at once

`git difftool -d` (`--dir-diff`) opens every changed file in one window instead of one after the other. A tree on the left lists only the files that differ:

- added files are green, changed ones blue, deleted ones gray;
- a moved file is one purple entry, `name.rs ← old/name.rs`, compared with where it came from, if at least half of its lines are the same;
- `+12 −3` on the right counts the lines added and removed, and follows your changes;
- `●` means all of a file's differences are staged, `◐` some of them;
- `[+]` marks unsaved changes, and `✓` a file you marked as viewed.

Mark a file as viewed with `<space>v` (or `v` in the tree) once you are done with it, as on GitHub: its name is dimmed, the heading counts the viewed files, and `]f` / `[f` skip it.

The keys for the tree are listed under [Diff tool keys](#diff-tool-keys).

Each file keeps its changes and undo history while you look at others. `q` refuses to quit while any file has unsaved changes, unless `--autosave` writes them. Files of the working tree can be edited as above; git links them into its temporary directory, so `:w` writes the real file.

To make it the default, add an alias such as `dt = difftool -d` to the `[alias]` section of `~/.gitconfig`.

## Keys

The conflict under the cursor is highlighted in all three panes and is the target of the conflict keys, whichever pane you are in.

Local changes are purple and incoming changes blue. The result pane tints the lines a change would replace: red while both sides can still land there, otherwise in the colour of the one side that can.

`^x` means Ctrl+x. `<space>?` (or `:help`) shows the keys inside the tool.

### Conflicts

| Key | Action |
| --- | --- |
| `n` / `N` | Next / previous unresolved conflict |
| `]c` / `[c` | Next / previous change, resolved or not |
| `L` / `R` | Accept left / right; `LR` or `RL` takes both in that order |
| `XL` / `XR` | Ignore left / right |
| `XX` | Ignore both and keep the result as it is (also marks a conflict you fixed by hand as resolved) |
| `u` / `^r` | Undo / redo |

### The `<space>` menu

| Key | Action |
| --- | --- |
| `<space>a` | Apply all non-conflicting changes |
| `<space>l` / `<space>r` | Apply the non-conflicting changes from the left / right only |
| `<space>m` | Resolve simple conflicts automatically |
| `<space>L` / `<space>R` | Take the whole left / right file as the result |
| `<space>u` | Reset the change under the cursor to the base |
| `<space>w` | Toggle word-level highlighting |
| `<space>?` | Show all keys |

### Panes

| Key | Action |
| --- | --- |
| `^h` / `^l` | Pane to the left / right |
| `^w h` / `^w l` | Pane to the left / right |
| `^w w` | Next pane, wrapping around |

### Diff tool keys

The same keys work when comparing two files with `--diff`, except for these:

| Key | Action |
| --- | --- |
| `n` / `N`, `]c` / `[c` | Next / previous difference |
| `L` | Replace the difference under the cursor with the old version |
| `L` in visual mode | Take the old version of the selected lines only, from either pane |
| `<space>c` | Have the agent change the difference under the cursor, or the selected lines |
| `<space>s` | Stage or unstage the difference under the cursor |
| `<space>S` | Stage or unstage the whole file |
| `Esc` | Stop the agent while it is at work |
| `<space>L` | Take the whole old file |
| `<space>w` / `<space>?` | Word-level highlighting / all keys |
| `^h` / `^l` | Old / new file |
| editing keys in the old pane | Edit the new file on the same row |
| `q` | Quit, like `:q`; with `--autosave` it writes first |
| `R`, `X…`, `<space>a` `l` `r` `m` `R` `u` | Not available: a diff has only one side to take from (`u` undoes a take) |

With `git difftool -d`, the file tree adds:

| Key | Action |
| --- | --- |
| `]f` / `[f` | Next / previous file not viewed yet |
| `<space>v`, `v` in the tree | Mark the file as viewed, or not |
| `^h`, `^w h` | From the old file into the tree |
| `j` / `k`, `^n` / `^p`, arrow keys | In the tree: show the next / previous file |
| `g` / `G`, `Home` / `End` | In the tree: show the first / last file |
| `l`, `Enter`, `^l`, `Tab`, `Esc` | Back from the tree to the differences |
| `:` | Leave the tree and type a command |
| `q` | Quit, refused while any file has unsaved changes |

## Syntax highlighting

Code is coloured in all three panes. The language follows from the name of the merged file, or from its `#!` line if the name says nothing.

Ruby, JavaScript, TypeScript, Bash, SQL, Swift, Rust, C, C++, Objective-C, CSS, HTML, ERB, JSON and YAML are tested; the grammars of [bat](https://github.com/sharkdp/bat) for other languages are built in as well. A YAML file with `<%` tags in it is read as YAML with embedded Ruby, so a Rails `database.yml` works whether or not it ends in `.erb`. A `.h` file is Objective-C if it contains `@interface`, `@protocol`, `@implementation` or `#import`, and C++ otherwise.

To add a language, put its `.sublime-syntax` file into `syntaxes/` and rebuild.

## Saving and quitting

| Command | Effect |
| --- | --- |
| `:w` | Write the result |
| `:wq`, `ZZ` | Write and quit; refused while conflicts are unresolved |
| `:wq!` | Write and quit regardless |
| `:q`, `ZQ` | Quit, keeping whatever was last written |
| `:cq` | Quit and report failure to git |
| `:wa` | Diff tool with a file tree: write every changed file |
| `:wqa`, `:xa` | Diff tool with a file tree: write every changed file and quit |
| `:qa!`, `:q!` | Diff tool: quit, discarding unsaved changes |
| `:help` | Show all keys |

The exit code is 0 only if the result was written at least once, so git treats a quit without writing as an unresolved file.

## Behaviour

- The result starts as the base: nothing is applied for you. Accept non-conflicting changes one by one, or apply them all with `<space>a` (`<space>l` / `<space>r` for one side only). Pass `--auto-apply` to have them applied on start.
- Changes to adjacent lines count as one conflict, as they do in git.
- A conflict you fix by hand is marked resolved with `XX`.
- Line endings and a missing final newline are preserved.
- Colours are tuned for dark terminals, with a 256-colour fallback when `COLORTERM` does not announce truecolor.

## Development

```sh
cargo test
cargo clippy --all-targets
```
