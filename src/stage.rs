//! Staging differences: putting the new version of some lines of a working
//! tree file into git's index, and taking it out again.

use std::collections::HashMap;
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::input::{self, FileText};
use crate::merge::changes;

fn git(dir: &Path, args: &[&str], stdin: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if let (Some(data), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(data)
            .map_err(|e| format!("cannot talk to git: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("git failed: {e}"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err.lines().next().unwrap_or("git failed").trim().to_string())
    }
}

/// The top of the working tree that `dir` is in.
fn toplevel(dir: &Path) -> Option<PathBuf> {
    let out = git(dir, &["rev-parse", "--show-toplevel"], None).ok()?;
    let top = String::from_utf8(out).ok()?;
    PathBuf::from(top.trim()).canonicalize().ok()
}

/// A file of a git working tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    top: PathBuf,
    /// Relative to `top`, with `/` between directories as git writes it.
    path: String,
}

impl Repo {
    /// The repository a working tree file belongs to; `None` outside one.
    pub fn find(file: &Path) -> Option<Repo> {
        let real = file.canonicalize().ok()?;
        let top = toplevel(real.parent()?)?;
        let path = real.strip_prefix(&top).ok()?.to_str()?.replace('\\', "/");
        Some(Repo { top, path })
    }

    fn git(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<Vec<u8>, String> {
        git(&self.top, args, stdin)
    }

    fn blob(&self, spec: &str) -> Option<FileText> {
        let bytes = self.git(&["cat-file", "-p", spec], None).ok()?;
        Some(input::parse(&String::from_utf8(bytes).ok()?))
    }

    /// The staged version of the file; `None` if git does not track it.
    pub fn index(&self) -> Option<FileText> {
        self.blob(&format!(":{}", self.path))
    }

    /// The committed version of the file; `None` if it is new.
    pub fn head(&self) -> Option<FileText> {
        self.blob(&format!("HEAD:{}", self.path))
    }

    /// The file mode the index has for the file, or that it gets.
    fn mode(&self) -> String {
        let listed = self
            .git(&["ls-files", "-s", "--", &self.path], None)
            .ok()
            .and_then(|out| {
                let line = String::from_utf8(out).ok()?;
                line.split_whitespace().next().map(String::from)
            });
        listed.unwrap_or_else(|| {
            let exec = std::fs::metadata(self.top.join(&self.path)).is_ok_and(|m| {
                use std::os::unix::fs::PermissionsExt;
                m.permissions().mode() & 0o111 != 0
            });
            if exec { "100755" } else { "100644" }.into()
        })
    }

    /// Makes `lines` the staged version of the file.
    pub fn write_index(&self, lines: &[String], eol: &str, final_newline: bool) -> Result<(), String> {
        let mut text = lines.join(eol);
        if final_newline && !lines.is_empty() {
            text.push_str(eol);
        }
        let sha = self.git(&["hash-object", "-w", "--stdin", "--path", &self.path], Some(text.as_bytes()))?;
        let sha = String::from_utf8_lossy(&sha).trim().to_string();
        let info = format!("{},{sha},{}", self.mode(), self.path);
        self.git(&["update-index", "--add", "--cacheinfo", &info], None)?;
        Ok(())
    }

    /// Takes the file out of the index again, as before `git add`.
    pub fn remove_from_index(&self) -> Result<(), String> {
        self.git(&["update-index", "--force-remove", "--", &self.path], None)?;
        Ok(())
    }
}

/// Whether two line ranges touch the same lines. An empty range, the place
/// between two lines, touches the ranges that start or end there.
fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    if a.is_empty() || b.is_empty() {
        a.start <= b.end && b.start <= a.end
    } else {
        a.start < b.end && b.start < a.end
    }
}

/// `base`, with the places where `other` differs from it around `region`
/// taken from `other`. `region` counts lines of `other` if `in_other`,
/// else of `base`.
pub fn take(base: &[String], other: &[String], region: &Range<usize>, in_other: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = 0;
    for (b, o) in changes(base, other) {
        if !overlaps(if in_other { &o } else { &b }, region) {
            continue;
        }
        out.extend_from_slice(&base[pos..b.start]);
        out.extend_from_slice(&other[o]);
        pos = b.end;
    }
    out.extend_from_slice(&base[pos..]);
    out
}

/// For each of `regions` (lines of `work`): whether `index` has them as
/// they are in `work`.
pub fn staged(index: &[String], work: &[String], regions: &[Range<usize>]) -> Vec<bool> {
    let differ = changes(index, work);
    regions
        .iter()
        .map(|r| !differ.iter().any(|(_, w)| overlaps(w, r)))
        .collect()
}

/// Lines `region` of `work` where they are in `index`, which has them alike.
pub fn in_index(index: &[String], work: &[String], region: &Range<usize>) -> Range<usize> {
    let shift = changes(index, work)
        .iter()
        .rfind(|(_, w)| w.end <= region.start && !overlaps(w, region))
        .map_or(0, |(i, w)| i.end as isize - w.end as isize);
    let at = |n: usize| (n as isize + shift).max(0) as usize;
    at(region.start)..at(region.end)
}

/// Lines added and removed between two versions, as `git diff --stat` counts.
pub fn stat(old: &[String], new: &[String]) -> (usize, usize) {
    changes(old, new)
        .iter()
        .fold((0, 0), |(a, d), (o, n)| (a + n.len(), d + o.len()))
}

/// Per file, relative to the top of the working tree: whether some of its
/// changes are staged, and whether some are not.
pub type Status = HashMap<String, (bool, bool)>;

/// What is staged in the repository around `dir`, and the top of it.
pub fn repo_status(dir: &Path) -> Option<(PathBuf, Status)> {
    let top = toplevel(dir)?;
    let mut status = Status::new();
    for (cached, args) in [
        (true, &["diff", "--cached", "--name-only", "-z"][..]),
        (false, &["diff", "--name-only", "-z"][..]),
    ] {
        let out = git(&top, args, None).ok()?;
        for name in String::from_utf8_lossy(&out).split('\0').filter(|n| !n.is_empty()) {
            let entry = status.entry(name.to_string()).or_default();
            if cached {
                entry.0 = true;
            } else {
                entry.1 = true;
            }
        }
    }
    Some((top, status))
}

#[cfg(test)]
#[path = "stage_tests.rs"]
mod tests;
