use std::fs;
use std::process::Command;

use super::*;
use crate::app::{App, Key};

fn lines(s: &[&str]) -> Vec<String> {
    s.iter().map(|l| l.to_string()).collect()
}

#[test]
fn take_brings_over_only_the_differences_around_the_region() {
    let index = lines(&["a", "b", "c", "d", "e"]);
    let work = lines(&["a", "B", "c", "D", "e"]);
    assert_eq!(take(&index, &work, &(1..2), true), ["a", "B", "c", "d", "e"]);
    assert_eq!(take(&index, &work, &(3..4), true), ["a", "b", "c", "D", "e"]);
    // Lines added or removed in the region come along too.
    let work = lines(&["a", "new", "b", "c", "e"]);
    assert_eq!(take(&index, &work, &(1..2), true), ["a", "new", "b", "c", "d", "e"]);
    assert_eq!(take(&index, &work, &(4..4), true), ["a", "b", "c", "e"]);
}

#[test]
fn a_region_is_staged_where_the_index_has_it_as_the_file_does() {
    let index = lines(&["a", "B", "c", "d"]);
    let work = lines(&["a", "B", "c", "D"]);
    assert_eq!(staged(&index, &work, &[1..2, 3..4]), [true, false]);
}

#[test]
fn a_region_maps_back_to_the_index_past_earlier_differences() {
    let index = lines(&["a", "x", "y", "b", "C"]);
    let work = lines(&["a", "b", "C"]);
    assert_eq!(in_index(&index, &work, &(2..3)), 4..5);
}

#[test]
fn stat_counts_lines_like_git() {
    assert_eq!(stat(&lines(&["a", "b"]), &lines(&["a", "B", "c"])), (2, 1));
}

// ----- in a real repository -------------------------------------------

struct TempRepo {
    dir: PathBuf,
}

impl TempRepo {
    fn new(name: &str, committed: &str) -> TempRepo {
        let dir = std::env::temp_dir().join(format!(
            "merge-resolver-stage-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let repo = TempRepo { dir };
        repo.git(&["init", "-q"]);
        fs::write(repo.dir.join("f.txt"), committed).unwrap();
        repo.git(&["add", "f.txt"]);
        repo.git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "c"]);
        repo
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(&self.dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    fn staged_text(&self) -> String {
        self.git(&["show", ":f.txt"])
    }

    /// The diff tool on `f.txt`, comparing HEAD with the working tree.
    fn open(&self, work: &str) -> App {
        let file = self.dir.join("f.txt");
        fs::write(&file, work).unwrap();
        let old = self.dir.join("old.txt");
        fs::write(&old, self.git(&["show", "HEAD:f.txt"])).unwrap();
        crate::files::load_diff(&old, &file, "f.txt", true).unwrap()
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn keys(app: &mut App, s: &str) {
    for c in s.chars() {
        app.handle_key(Key::Char(c));
    }
}

#[test]
fn space_s_stages_one_difference_and_unstages_it_again() {
    let r = TempRepo::new("one", "a\nb\nc\nd\ne\n");
    let mut app = r.open("a\nB\nc\nd\nE\n");
    assert!(app.repo.is_some());
    assert_eq!(app.staged, [false, false]);
    keys(&mut app, " s");
    assert_eq!(app.staged, [true, false], "{:?}", app.message);
    assert_eq!(r.staged_text(), "a\nB\nc\nd\ne\n");
    keys(&mut app, "n s");
    assert_eq!(app.staged, [true, true]);
    assert_eq!(r.staged_text(), "a\nB\nc\nd\nE\n");
    keys(&mut app, "N s");
    assert_eq!(app.staged, [false, true]);
    assert_eq!(r.staged_text(), "a\nb\nc\nd\nE\n");
}

#[test]
fn space_capital_s_stages_and_unstages_the_whole_file() {
    let r = TempRepo::new("file", "a\nb\nc\nd\ne\n");
    let mut app = r.open("a\nB\nc\nd\nE\n");
    keys(&mut app, " S");
    assert_eq!(app.staged, [true, true]);
    assert_eq!(r.staged_text(), "a\nB\nc\nd\nE\n");
    keys(&mut app, " S");
    assert_eq!(app.staged, [false, false]);
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "");
}

#[test]
fn staging_writes_unsaved_changes_first() {
    let r = TempRepo::new("unsaved", "a\nb\n");
    let mut app = r.open("a\nB\n");
    keys(&mut app, "rX s");
    assert_eq!(fs::read_to_string(r.dir.join("f.txt")).unwrap(), "a\nX\n");
    assert_eq!(r.staged_text(), "a\nX\n");
    assert!(app.staged[0]);
}

#[test]
fn a_staged_difference_stays_staged_after_an_edit_elsewhere() {
    let r = TempRepo::new("edit", "a\nb\nc\nd\ne\n");
    let mut app = r.open("a\nB\nc\nd\ne\n");
    keys(&mut app, " sGrE");
    assert_eq!(app.staged, [true, false]);
}

#[test]
fn outside_a_repository_there_is_nothing_to_stage() {
    let dir = std::env::temp_dir().join(format!("merge-resolver-norepo-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (old, new) = (dir.join("a"), dir.join("b"));
    fs::write(&old, "x\n").unwrap();
    fs::write(&new, "y\n").unwrap();
    let mut app = crate::files::load_diff(&old, &new, "b", true).unwrap();
    // The temp directory might sit inside some repository on odd setups.
    if app.repo.is_none() {
        keys(&mut app, " s");
        assert!(app.message.as_ref().is_some_and(|m| m.1));
        assert!(!app.menu().iter().any(|(k, _)| *k == 's'));
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_staged_difference_is_tagged_and_counted_on_screen() {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let r = TempRepo::new("draw", "a\nb\nc\nd\ne\n");
    let mut app = r.open("a\nB\nc\nd\nE\n");
    keys(&mut app, " s");
    let mut t = Terminal::new(TestBackend::new(80, 10)).unwrap();
    t.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let buf = t.backend().buffer();
    let row = |y: u16| -> String { (0..80).map(|x| buf[(x, y)].symbol()).collect() };
    assert!(row(0).contains("● 1 of 2 staged"), "{:?}", row(0));
    assert!(row(2).trim_end().ends_with("staged"), "{:?}", row(2));
    assert!(!row(5).contains("staged"), "{:?}", row(5));
    assert!(row(8).contains("changed, staged 1/2"), "{:?}", row(8));
}
