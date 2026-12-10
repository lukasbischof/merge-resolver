//! Drawing: three aligned panes, status line, command line, popups.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Clear, Paragraph};

use crate::app::{App, DiffKind, Mode};
use crate::doc::{Chunk, Kind, LEFT, OUT, RIGHT, Side, State};
use crate::files::{DirDiff, Status};
use crate::layout::RowRef;
use crate::syntax::Token;
use crate::text::{char_len, char_width, display_col, emphasis};

static TRUECOLOR: AtomicBool = AtomicBool::new(true);

/// Falls back to the 256-color palette on terminals without 24-bit color.
pub fn set_truecolor(on: bool) {
    TRUECOLOR.store(on, Ordering::Relaxed);
}

/// A color as 24-bit RGB plus its nearest 256-palette index.
#[derive(Clone, Copy)]
struct C(u8, u8, u8, u8);

impl From<C> for Color {
    fn from(c: C) -> Color {
        if TRUECOLOR.load(Ordering::Relaxed) {
            Color::Rgb(c.0, c.1, c.2)
        } else {
            Color::Indexed(c.3)
        }
    }
}

/// Colors of one kind of change: idle and under-the-cursor variants.
struct Palette {
    bg: [C; 2],
    emph: [C; 2],
    sign: C,
}

/// A change only the local side can still contribute.
const LOCAL: Palette = Palette {
    bg: [C(54, 32, 76, 53), C(78, 46, 110, 54)],
    emph: [C(92, 56, 128, 90), C(124, 76, 172, 127)],
    sign: C(190, 140, 250, 141),
};
/// A change only the incoming side can still contribute.
const INCOMING: Palette = Palette {
    bg: [C(28, 44, 72, 17), C(40, 62, 104, 18)],
    emph: [C(46, 72, 120, 24), C(64, 100, 165, 25)],
    sign: C(100, 160, 255, 75),
};
/// The place in the result where both sides want to land.
const CONFLICT: Palette = Palette {
    bg: [C(64, 28, 32, 52), C(98, 36, 42, 88)],
    emph: [C(104, 42, 48, 88), C(150, 58, 66, 124)],
    sign: C(240, 100, 100, 203),
};
/// A handled change, shown only while the cursor is on it.
const HANDLED: Palette = Palette {
    bg: [C(44, 44, 50, 236), C(44, 44, 50, 236)],
    emph: [C(44, 44, 50, 236), C(44, 44, 50, 236)],
    sign: C(120, 120, 132, 244),
};

/// Lines only the new file of a diff has.
const ADDED: Palette = Palette {
    bg: [C(30, 58, 40, 22), C(42, 82, 56, 28)],
    emph: [C(48, 92, 62, 29), C(64, 124, 84, 35)],
    sign: C(110, 200, 130, 114),
};
/// Lines only the old file of a diff has.
const DELETED: Palette = Palette {
    bg: [C(50, 50, 56, 236), C(66, 66, 74, 238)],
    emph: [C(76, 76, 86, 239), C(96, 96, 108, 241)],
    sign: C(150, 150, 162, 247),
};
/// Lines that differ between the old and the new file.
const CHANGED: Palette = INCOMING;
/// A difference whose new version is staged in git's index.
const STAGED: Palette = Palette {
    bg: [C(20, 56, 58, 23), C(28, 80, 84, 30)],
    emph: [C(34, 90, 94, 30), C(46, 120, 126, 37)],
    sign: C(80, 215, 200, 79),
};

const DIM: C = C(105, 105, 118, 243);
const FAINT: C = C(72, 72, 82, 239);
const BRIGHT: C = C(228, 228, 232, 254);
const SELECTION: C = C(58, 74, 112, 60);
const BAR_BG: C = C(44, 46, 58, 236);
const BAR_FG: C = C(200, 200, 210, 252);
const ERROR: C = C(255, 110, 110, 203);

const HELP: &[&str] = &[
    "Conflicts (any pane, on the highlighted conflict)",
    "  n  N        next / previous unresolved conflict",
    "  ]c  [c      next / previous change, resolved or not",
    "  L  R        accept left / right; LR or RL takes both",
    "  XL  XR      ignore left / right",
    "  XX          ignore both and keep the result as it is",
    "  u  ^r       undo / redo",
    "  purple: local   blue: incoming   red: both would land here",
    "",
    "Panes",
    "  ^h  ^l      pane to the left / right (also ^w h, ^w l, ^w w)",
    "",
    "Editing the result (middle pane) works like vim",
    "  i a I A o O   d c y > < with motions and text objects",
    "  x s r ~ J p P .   v V   dd cc yy   counts",
    "",
    "Moving",
    "  h j k l  w b e  0 ^ $  gg G  f t ; ,  % { }  H M",
    "  ^d ^u ^f ^b ^e ^y  zz zt zb   /text ?text gn gN * #",
    "",
    "Saving",
    "  :w  write    :wq  ZZ  write and quit    :q  ZQ  quit",
    "  :wq!  write and quit with open conflicts    :cq  abort",
    "",
    "<space> opens the menu with the remaining commands",
];

const DIFF_HELP: &[&str] = &[
    "Differences (any pane, on the highlighted difference)",
    "  n  N        next / previous difference",
    "  ]c  [c      next / previous difference",
    "  L           replace it in the new file with the old version",
    "  V…L         take the old version of the selected lines only",
    "  <space>c    have the agent change it (or the selected lines)",
    "  u  ^r       undo / redo",
    "  green: added   blue: changed   gray: deleted   teal ●: staged",
    "  <space>s    stage or unstage it   <space>S  the whole file",
    "",
    "Panes",
    "  ^h  ^l      old / new file (also ^w h, ^w l, ^w w)",
    "",
    "Editing the new file works like vim, also from the old pane;",
    "the differences follow every change",
    "  i a I A o O   d c y > < with motions and text objects",
    "  x s r ~ J p P .   v V   dd cc yy   counts",
    "",
    "Moving",
    "  h j k l  w b e  0 ^ $  gg G  f t ; ,  % { }  H M",
    "  ^d ^u ^f ^b ^e ^y  zz zt zb   /text ?text gn gN * #",
    "",
    "Saving and quitting",
    "  :w  write    :wq  ZZ  write and quit",
    "  q  :q  quit    :q!  ZQ  quit without writing",
    "  :cq  quit and stop git difftool from showing more files",
    "",
    "<space> opens the menu with the remaining commands",
];

const DIR_HELP: &[&str] = &[
    "",
    "Files (the tree on the left lists the files that differ)",
    "  ]f  [f      next / previous file not viewed yet",
    "  <space>v    mark the file as viewed, or not (v in the tree)",
    "  ^h          from the old file into the tree",
    "  j k  g G    in the tree: show the next / previous / first / last file",
    "  l  <enter>  in the tree: back to the differences (also ^l, <tab>)",
    "  :wa  :wqa   write all changed files / and quit",
    "  :qa!        quit and discard the changes in every file",
    "  green: added   blue: changed   gray: deleted   purple ← old: renamed",
    "  +12 −3: lines   ● staged   ◐ partly staged   [+] unsaved   ✓ viewed",
];

/// The text color of a piece of code. The colors are light enough to be
/// read on the background of any change.
fn syntax_color(token: Token) -> Option<C> {
    Some(match token {
        Token::Plain => return None,
        Token::Comment => C(140, 146, 162, 246),
        Token::Keyword => C(232, 148, 88, 173),
        Token::Str => C(152, 200, 128, 114),
        Token::Constant => C(110, 204, 214, 80),
        Token::Entity => C(255, 204, 116, 222),
        Token::Type => C(184, 204, 236, 153),
        Token::Variable => C(236, 150, 190, 211),
        Token::Attribute => C(196, 196, 120, 186),
    })
}

/// How long one frame may go on coloring code that is not on screen.
const SPARE_TIME: Duration = Duration::from_millis(10);

/// Colors the code: the first `seen` lines of each pane, which are about
/// to be drawn, and then as much of the rest as there is time for.
fn highlight(app: &mut App, seen: [usize; 3]) {
    let now = Instant::now();
    for (p, seen) in seen.into_iter().enumerate() {
        app.syntax[p].update(app.doc.pane_lines(p), seen, now);
    }
    let mut done = true;
    for (p, seen) in seen.into_iter().enumerate() {
        done &= app.syntax[p].update(app.doc.pane_lines(p), seen, now + SPARE_TIME);
    }
    app.highlighting = !done;
}

/// Picks the colors for a chunk in one pane, or none if it is not drawn.
/// Each side pane tints the change it still offers in its own color. The
/// result tints the lines that change would replace: in the color of the
/// side that can still land there, or as a conflict while both can.
fn palette(c: &Chunk, pane: usize, active: bool) -> Option<&'static Palette> {
    let pending = |side| c.state(side) == State::Pending;
    let pal = match pane {
        _ if c.resolved() => None,
        LEFT => pending(Side::Left).then_some(&LOCAL),
        RIGHT => pending(Side::Right).then_some(&INCOMING),
        _ => Some(match (pending(Side::Left), pending(Side::Right)) {
            (true, true) if c.kind == Kind::Conflict => &CONFLICT,
            (false, true) => &INCOMING,
            _ => &LOCAL,
        }),
    };
    pal.or(active.then_some(&HANDLED))
}

/// The colors of a difference between two files: the same in both panes.
fn diff_palette(app: &App, idx: usize, active: bool) -> Option<&'static Palette> {
    let pal = match app.diff_kind(idx) {
        _ if app.doc.chunks[idx].resolved() => None,
        _ if app.is_staged(idx) => Some(&STAGED),
        DiffKind::Added => Some(&ADDED),
        DiffKind::Deleted => Some(&DELETED),
        DiffKind::Changed => Some(&CHANGED),
    };
    pal.or(active.then_some(&HANDLED))
}

/// The gutter mark on a difference's first row: the old side offers its
/// lines to the new one, as IntelliJ's arrows do.
fn diff_sign(app: &App, idx: usize, pane: usize) -> char {
    match (pane, app.doc.chunks[idx].ls) {
        (OUT, _) if app.is_staged(idx) => '●',
        (LEFT, State::Pending) if app.editable => '»',
        (LEFT, State::Accepted) => '✓',
        _ => ' ',
    }
}

/// The gutter mark on a chunk's first row.
fn sign(c: &Chunk, pane: usize) -> char {
    let state = match pane {
        LEFT => c.state(Side::Left),
        RIGHT => c.state(Side::Right),
        _ => return if c.resolved() { ' ' } else { '●' },
    };
    match state {
        State::Pending if pane == LEFT => '»',
        State::Pending => '«',
        State::Accepted => '✓',
        State::Ignored => '✕',
        State::Na => ' ',
    }
}

struct TextStyle<'a> {
    /// What the line is made of, as runs of (end byte, token).
    tokens: &'a [(usize, Token)],
    emph: Option<(&'a [Range<usize>], Color)>,
    /// Selected char columns.
    selected: Option<Range<usize>>,
}

/// Draws one line of text into `area`, scrolled left by `hscroll` cells.
fn draw_text(buf: &mut Buffer, area: Rect, line: &str, hscroll: usize, style: &TextStyle) {
    let mut col = 0;
    let mut byte = 0;
    let mut runs = style.tokens.iter().peekable();
    for (i, c) in line.chars().enumerate() {
        while runs.next_if(|run| run.0 <= byte).is_some() {}
        let token = runs.peek().map_or(Token::Plain, |run| run.1);
        byte += c.len_utf8();
        let width = char_width(c, col);
        let start = col;
        col += width;
        if start < hscroll || width == 0 {
            continue;
        }
        let x = start - hscroll;
        if x + width > area.width as usize {
            break;
        }
        let mut s = Style::new();
        let emph = style
            .emph
            .filter(|(ranges, _)| ranges.iter().any(|r| r.contains(&i)));
        if let Some((_, color)) = emph {
            s = s.bg(color);
        }
        // The gray of a comment is too faint on a changed word.
        let faint = token == Token::Comment && emph.is_some();
        if let Some(color) = syntax_color(token).filter(|_| !faint) {
            s = s.fg(color.into());
        }
        if style.selected.as_ref().is_some_and(|r| r.contains(&i)) {
            s = s.bg(SELECTION.into());
        }
        let x = area.x + x as u16;
        if c == '\t' {
            buf.set_style(Rect::new(x, area.y, width as u16, 1), s);
        } else {
            buf.set_stringn(x, area.y, c.encode_utf8(&mut [0; 4]), width, s);
        }
    }
}

pub fn draw(f: &mut Frame, app: &mut App) {
    draw_panes(f, app, 0, true);
}

/// Draws a directory comparison: the file tree on the left, the panes of
/// the file on screen to its right.
pub fn draw_dir(f: &mut Frame, dd: &mut DirDiff) {
    let area = f.area();
    let tree_w = tree_width(dd, area.width);
    if tree_w == 0 {
        dd.tree_focus = false;
        return draw_panes(f, dd.app_mut(), 0, true);
    }
    if area.height >= 4 {
        draw_tree(f.buffer_mut(), dd, tree_w, area.height - 3);
    }
    let focused = !dd.tree_focus;
    draw_panes(f, dd.app_mut(), tree_w + 1, focused);
}

/// What a tree row says after a file's name: where a renamed file was,
/// unsaved changes and the viewed mark.
fn tree_suffix(dd: &DirDiff, i: usize) -> String {
    let e = &dd.entries[i];
    let mut text = String::new();
    if let Some(from) = &e.from {
        let same_dir = from.parent() == e.path.parent();
        let shown = match from.file_name() {
            Some(name) if same_dir => name.to_string_lossy().into_owned(),
            _ => from.display().to_string(),
        };
        text += &format!(" ← {shown}");
    }
    if dd.modified(i) {
        text += " [+]";
    }
    if dd.viewed[i] {
        text += " ✓";
    }
    text
}

/// The line counts at the right end of a tree row, as `+12 −3`.
fn tree_stat(dd: &DirDiff, i: usize) -> String {
    match dd.stat(i) {
        Some((added, removed)) => format!("+{added} −{removed}"),
        None => "binary".into(),
    }
}

/// How wide a tree row is: indent, name, suffix, staged mark and counts.
fn tree_label_width(dd: &DirDiff, row: &crate::files::Row) -> usize {
    let extra = row.file.map_or(1, |i| {
        char_len(&tree_suffix(dd, i)) + 4 + char_len(&tree_stat(dd, i))
    });
    1 + row.depth * 2 + char_len(&row.name) + extra
}

/// Wide enough for the names, but at most a third of the screen; no tree
/// at all where the panes would get too narrow.
fn tree_width(dd: &DirDiff, width: u16) -> u16 {
    let widest = dd
        .rows
        .iter()
        .map(|r| tree_label_width(dd, r))
        .max()
        .unwrap_or(0) as u16;
    let w = (widest + 1).clamp(16, (width / 3).max(16));
    if width.saturating_sub(w + 1) < 40 { 0 } else { w }
}

fn draw_tree(buf: &mut Buffer, dd: &mut DirDiff, w: u16, view_h: u16) {
    let style = if dd.tree_focus {
        Style::new()
            .fg(BRIGHT.into())
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
    } else {
        Style::new().fg(DIM.into())
    };
    let viewed = dd.viewed.iter().filter(|&&v| v).count();
    let title = match viewed {
        0 => format!("Files  {}", dd.entries.len()),
        n => format!("Files  {n}/{} viewed", dd.entries.len()),
    };
    buf.set_stringn(1, 0, title, w.saturating_sub(2) as usize, style);
    let at = dd
        .rows
        .iter()
        .position(|r| r.file == Some(dd.current))
        .unwrap_or(0);
    let h = view_h as usize;
    // Keep the shown file in view, with its directory above it if possible.
    if at < dd.tree_top + 1 {
        dd.tree_top = at.saturating_sub(1);
    }
    if at >= dd.tree_top + h {
        dd.tree_top = at + 1 - h;
    }
    for (y, row) in dd.rows.iter().enumerate().skip(dd.tree_top).take(h) {
        let y = 1 + (y - dd.tree_top) as u16;
        let x = 1 + 2 * row.depth as u16;
        let Some(i) = row.file else {
            let room = w.saturating_sub(x) as usize;
            buf.set_stringn(x, y, format!("{}/", row.name), room, Style::new().fg(DIM.into()));
            continue;
        };
        if i == dd.current {
            let bg = if dd.tree_focus { SELECTION } else { BAR_BG };
            buf.set_style(Rect::new(0, y, w, 1), Style::new().bg(bg.into()));
        }
        // From the right: the line counts, then the staged mark.
        let stat = dd.stat(i);
        let mut right = w.saturating_sub(1);
        match stat {
            Some((added, removed)) => {
                let del = format!("−{removed}");
                right = right.saturating_sub(char_len(&del) as u16);
                buf.set_string(right, y, &del, Style::new().fg(CONFLICT.sign.into()));
                let add = format!("+{added} ");
                right = right.saturating_sub(char_len(&add) as u16);
                buf.set_string(right, y, &add, Style::new().fg(ADDED.sign.into()));
            }
            None => {
                right = right.saturating_sub(6);
                buf.set_string(right, y, "binary", Style::new().fg(DIM.into()));
            }
        }
        if let Some(all) = dd.staged(i) {
            right = right.saturating_sub(2);
            let mark = if all { "● " } else { "◐ " };
            buf.set_string(right, y, mark, Style::new().fg(STAGED.sign.into()));
        }
        let room = right.saturating_sub(x + 1) as usize;
        let color = match dd.entries[i].status {
            _ if dd.viewed[i] => FAINT,
            Status::Added => ADDED.sign,
            Status::Deleted => DELETED.sign,
            Status::Modified => CHANGED.sign,
            Status::Renamed => LOCAL.sign,
        };
        let mut name = Style::new().fg(color.into());
        if i == dd.current {
            name = name.add_modifier(Modifier::BOLD);
        }
        let (end, _) = buf.set_stringn(x, y, &row.name, room, name);
        let used = end.saturating_sub(x) as usize;
        let suffix = tree_suffix(dd, i);
        buf.set_stringn(
            end,
            y,
            &suffix,
            room.saturating_sub(used),
            Style::new().fg(DIM.into()),
        );
    }
    for y in 0..=view_h {
        buf.set_string(w, y, "│", Style::new().fg(FAINT.into()));
    }
}

/// Draws the panes of `app` from column `x0` to the right edge, with the
/// status and command line across the whole screen. Only if `focused` do
/// keys go to the panes, so only then is the cursor shown.
fn draw_panes(f: &mut Frame, app: &mut App, x0: u16, focused: bool) {
    let has_focus = focused;
    let area = f.area();
    let longest = app
        .doc
        .left
        .len()
        .max(app.doc.lines.len())
        .max(app.doc.right.len());
    let num_w = (longest.max(1).ilog10() as u16 + 1).max(3);
    let gutter = num_w + 3;
    let shown: Vec<usize> = (0..3).filter(|&p| app.shown()[p]).collect();
    let n = shown.len() as u16;
    let pane_w = area.width.saturating_sub(x0).saturating_sub(n - 1) / n;
    if area.height < 4 || pane_w <= gutter {
        if area.height > 0 {
            f.buffer_mut().set_stringn(
                0,
                0,
                "Terminal too small",
                area.width as usize,
                Style::new(),
            );
        }
        return;
    }
    // Position and width per pane; the last one shown takes what is left.
    let mut xs = [0; 3];
    let mut widths = [0; 3];
    for (k, &p) in shown.iter().enumerate() {
        xs[p] = x0 + k as u16 * (pane_w + 1);
        widths[p] = if k + 1 == shown.len() {
            area.width - xs[p]
        } else {
            pane_w
        };
    }
    let view_h = area.height - 3;
    app.set_view(view_h as usize, (pane_w - gutter) as usize);

    let layout = app.layout();
    let mut seen = [0; 3];
    for row in app.top..app.top + view_h as usize {
        for &p in &shown {
            let seen = &mut seen[p];
            if let RowRef::Line(n) = layout.row_ref(p, row) {
                *seen = n + 1;
            }
        }
    }
    highlight(app, seen);
    let active = app.active_chunk();
    let selection = app.selection();
    // In a diff the new file's changed words are marked too, against the
    // old file, for the differences on screen.
    let mut out_emph: HashMap<usize, Vec<Vec<Range<usize>>>> = HashMap::new();
    if app.diff {
        for row in app.top..app.top + view_h as usize {
            let Some(i) = layout.seg_at(row).and_then(|s| s.chunk) else {
                continue;
            };
            out_emph.entry(i).or_insert_with(|| {
                let c = &app.doc.chunks[i];
                let (old, new) = (&app.doc.left[c.left.clone()], &app.doc.lines[c.out.clone()]);
                if old.is_empty() || new.is_empty() {
                    Vec::new()
                } else {
                    emphasis(old, new)
                }
            });
        }
    }
    let buf = f.buffer_mut();

    // Header and pane separators.
    for &p in &shown {
        let focused = has_focus && p == app.pane;
        let mut style = if focused {
            Style::new()
                .fg(BRIGHT.into())
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::new().fg(DIM.into())
        };
        // A side's heading has the background of its changes, as a legend.
        let pal = match p {
            _ if app.diff => None,
            LEFT => Some(&LOCAL),
            RIGHT => Some(&INCOMING),
            _ => None,
        };
        if let Some(pal) = pal {
            let bg: Color = pal.bg[focused as usize].into();
            buf.set_style(Rect::new(xs[p], 0, widths[p], 1), Style::new().bg(bg));
            style = style.bg(bg);
            if !focused {
                style = style.fg(BAR_FG.into());
            }
        }
        let (x, _) = buf.set_stringn(
            xs[p] + 1,
            0,
            &app.titles[p],
            widths[p].saturating_sub(2) as usize,
            style,
        );
        let staged = app.staged_count();
        if p == OUT && staged > 0 {
            let note = format!("  ● {staged} of {} staged", app.doc.chunks.len());
            let room = (xs[p] + widths[p]).saturating_sub(x + 1) as usize;
            buf.set_stringn(x, 0, note, room, Style::new().fg(STAGED.sign.into()));
        }
    }
    for y in 0..=view_h {
        for x in shown[1..].iter().map(|&p| xs[p] - 1) {
            buf.set_string(x, y, "│", Style::new().fg(FAINT.into()));
        }
    }

    for vy in 0..view_h {
        let row = app.top + vy as usize;
        let y = 1 + vy;
        let Some(seg) = layout.seg_at(row) else {
            continue;
        };
        let chunk = seg.chunk.map(|i| &app.doc.chunks[i]);
        let is_active = seg.chunk.is_some() && seg.chunk == active;
        for &p in &shown {
            let (x, w) = (xs[p], widths[p]);
            let pal = match seg.chunk {
                Some(i) if app.diff => diff_palette(app, i, is_active),
                _ => chunk.and_then(|c| palette(c, p, is_active)),
            };
            if let Some(pal) = pal {
                buf.set_style(
                    Rect::new(x, y, w, 1),
                    Style::new().bg(pal.bg[is_active as usize].into()),
                );
            }
            if let Some(c) = chunk {
                // The first row carries the side's state; a bar marks the rest.
                let bar = if pal.is_some() { '▎' } else { ' ' };
                let mark = if row == seg.row {
                    let sign = match seg.chunk {
                        Some(i) if app.diff => diff_sign(app, i, p),
                        _ => sign(c, p),
                    };
                    Some(sign).filter(|s| *s != ' ').unwrap_or(bar)
                } else {
                    bar
                };
                let color = pal.map_or(HANDLED.sign, |pal| pal.sign);
                buf.set_string(
                    x,
                    y,
                    mark.to_string(),
                    Style::new().fg(color.into()).add_modifier(Modifier::BOLD),
                );
            }
            let text_area = Rect::new(x + gutter, y, w - gutter, 1);
            match layout.row_ref(p, row) {
                RowRef::Line(n) => {
                    let on_cursor = p == app.pane && n == app.cur.line;
                    let number = Style::new().fg(if on_cursor { BRIGHT } else { DIM }.into());
                    buf.set_string(x + 2, y, format!("{:>1$}", n + 1, num_w as usize), number);
                    let line = &app.doc.pane_lines(p)[n];
                    let marks = match p {
                        OUT if app.diff => seg.chunk.and_then(|i| {
                            let start = app.doc.chunks[i].out.start;
                            out_emph.get(&i)?.get(n.checked_sub(start)?)
                        }),
                        OUT => None,
                        _ => app.emph[p / 2].get(n),
                    };
                    let emph = match (pal, marks, app.word_hl) {
                        (Some(pal), Some(marks), true) => {
                            Some((marks.as_slice(), pal.emph[is_active as usize].into()))
                        }
                        _ => None,
                    };
                    let selected = selection
                        .filter(|(s, e)| p == app.pane && (s.line..=e.line).contains(&n))
                        .map(|(s, e)| {
                            let from = if n == s.line { s.col } else { 0 };
                            let to = if n == e.line {
                                e.col.saturating_add(1)
                            } else {
                                usize::MAX
                            };
                            // An empty line still shows that it is selected.
                            from..to.max(from + 1).min(char_len(line).max(from + 1))
                        });
                    if let Some(sel) = &selected
                        && line.is_empty()
                        && sel.start == 0
                    {
                        buf.set_style(
                            Rect {
                                width: 1,
                                ..text_area
                            },
                            Style::new().bg(SELECTION.into()),
                        );
                    }
                    draw_text(
                        buf,
                        text_area,
                        line,
                        app.hscroll,
                        &TextStyle {
                            tokens: app.syntax[p].spans(n),
                            emph,
                            selected,
                        },
                    );
                }
                RowRef::Filler => {
                    let fill = "╱".repeat(text_area.width as usize);
                    buf.set_string(text_area.x, y, fill, Style::new().fg(FAINT.into()));
                }
                RowRef::None => {}
            }
        }
    }

    // A staged difference says so on its first row in the new file.
    if app.diff {
        const TAG: &str = " staged ";
        let (x, w) = (xs[OUT], widths[OUT]);
        for vy in 0..view_h {
            let row = app.top + vy as usize;
            let Some(seg) = layout.seg_at(row) else {
                continue;
            };
            if seg.row != row || !seg.chunk.is_some_and(|i| app.is_staged(i)) {
                continue;
            }
            let len = TAG.len() as u16;
            if w > gutter + len + 4 {
                let style = Style::new()
                    .bg(STAGED.sign.into())
                    .fg(Color::Black)
                    .add_modifier(Modifier::BOLD);
                buf.set_string(x + w - len, 1 + vy, TAG, style);
            }
        }
    }

    draw_status(
        buf,
        app,
        Rect::new(0, area.height - 2, area.width, 1),
        active,
    );
    let bottom = area.height - 1;
    let mut cursor = None;
    match app.mode {
        Mode::Cmd | Mode::Search(_) | Mode::Ask => {
            let prefix = match app.mode {
                Mode::Cmd => ":".to_string(),
                Mode::Search(true) => "/".to_string(),
                Mode::Search(false) => "?".to_string(),
                _ => app.ask_prompt(),
            };
            let (x, _) = buf.set_stringn(
                0,
                bottom,
                &prefix,
                area.width as usize,
                Style::new().fg(DIM.into()),
            );
            buf.set_stringn(
                x,
                bottom,
                &app.input,
                area.width.saturating_sub(x) as usize,
                Style::new(),
            );
            cursor = Some((
                (x as usize + display_col(&app.input, char_len(&app.input)))
                    .min(area.width.saturating_sub(1) as usize) as u16,
                bottom,
            ));
        }
        _ => {
            if let Some((text, error)) = &app.message {
                let style = if *error {
                    Style::new().fg(ERROR.into())
                } else {
                    Style::new()
                };
                buf.set_stringn(
                    1,
                    bottom,
                    text,
                    area.width.saturating_sub(1) as usize,
                    style,
                );
            }
            // The cursor is only shown where its line is on screen.
            let row = if app.doc.pane_lines(app.pane).is_empty() {
                0
            } else {
                layout.row_of(app.pane, app.cur.line)
            };
            let line = app
                .doc
                .pane_lines(app.pane)
                .get(app.cur.line)
                .map_or("", String::as_str);
            let col = display_col(line, app.cur.col);
            let text_w = (widths[app.pane] - gutter) as usize;
            if (app.top..app.top + view_h as usize).contains(&row)
                && (app.hscroll..app.hscroll + text_w).contains(&col)
            {
                cursor = Some((
                    xs[app.pane] + gutter + (col - app.hscroll) as u16,
                    1 + (row - app.top) as u16,
                ));
            }
        }
    }

    match app.mode {
        Mode::Leader => {
            let lines: Vec<String> = app
                .menu()
                .iter()
                .map(|(k, text)| format!(" {k}  {text} "))
                .collect();
            popup(f, " <space> ", &lines, false);
        }
        Mode::Help => {
            let help = if app.diff { DIFF_HELP } else { HELP };
            let extra = if app.in_dir { DIR_HELP } else { &[] };
            let lines: Vec<String> = help
                .iter()
                .chain(extra)
                .map(|l| format!(" {l} "))
                .collect();
            popup(f, " Keys (any key closes) ", &lines, true);
        }
        _ => {
            if let Some(pos) = cursor.filter(|_| has_focus) {
                f.set_cursor_position(pos);
            }
        }
    }
}

fn draw_status(buf: &mut Buffer, app: &App, area: Rect, active: Option<usize>) {
    buf.set_style(area, Style::new().bg(BAR_BG.into()).fg(BAR_FG.into()));
    let (name, color) = match app.mode {
        Mode::Insert => ("INSERT", C(120, 200, 120, 114)),
        Mode::Visual => ("VISUAL", C(200, 140, 240, 177)),
        Mode::VisualLine => ("V-LINE", C(200, 140, 240, 177)),
        Mode::Cmd | Mode::Search(_) => ("COMMAND", C(230, 180, 90, 179)),
        Mode::Ask => ("ASK", C(230, 140, 100, 173)),
        _ => ("NORMAL", C(100, 150, 240, 69)),
    };
    let badge = Style::new()
        .bg(color.into())
        .fg(Color::Black)
        .add_modifier(Modifier::BOLD);
    let (x, _) = buf.set_stringn(
        area.x,
        area.y,
        format!(" {name} "),
        area.width as usize,
        badge,
    );
    let left = format!(
        " {}{}",
        app.progress(),
        if app.doc.modified { "  [+]" } else { "" }
    );
    let (x, _) = buf.set_stringn(x, area.y, left, (area.right() - x) as usize, Style::new());
    let x = match &app.job {
        Some(run) => {
            const SPINNER: [char; 4] = ['◐', '◓', '◑', '◒'];
            let frame = run.started.elapsed().as_millis() / 150;
            let text = format!(
                "  {} {} at work, {}s (Esc stops it)",
                SPINNER[frame as usize % SPINNER.len()],
                run.name(),
                run.started.elapsed().as_secs()
            );
            let style = Style::new().fg(C(230, 140, 100, 173).into());
            buf.set_stringn(x, area.y, text, area.right().saturating_sub(x) as usize, style)
                .0
        }
        None => x,
    };

    let keys: String = app.keys.iter().map(key_name).collect();
    let on = active.map_or(String::new(), |i| {
        let c = &app.doc.chunks[i];
        let what = match c.kind {
            _ if app.diff => match app.diff_kind(i) {
                DiffKind::Added => "added",
                DiffKind::Deleted => "deleted",
                DiffKind::Changed => "changed",
            },
            Kind::Conflict => "conflict",
            Kind::Left => "change from the left",
            Kind::Right => "change from the right",
            Kind::Both => "same change on both sides",
        };
        let staged = if app.is_staged(i) { ", staged" } else { "" };
        format!("{what}{staged} {}/{}", i + 1, app.doc.chunks.len())
    });
    let right = format!("{keys}  {on}  {}:{} ", app.cur.line + 1, app.cur.col + 1);
    let width = char_len(&right) as u16;
    if x + width < area.right() {
        buf.set_string(area.right() - width, area.y, right, Style::new());
    }
}

fn key_name(key: &crate::app::Key) -> String {
    use crate::app::Key;
    match key {
        Key::Char(' ') => "<space>".into(),
        Key::Char(c) => c.to_string(),
        Key::Ctrl(c) => format!("^{c}"),
        _ => String::new(),
    }
}

/// A bordered box: centered, or sitting above the status line on the right.
fn popup(f: &mut Frame, title: &str, lines: &[String], centered: bool) {
    let area = f.area();
    let inner = lines
        .iter()
        .map(|l| char_len(l))
        .max()
        .unwrap_or(0)
        .max(char_len(title)) as u16;
    let w = (inner + 2).min(area.width);
    let h = (lines.len() as u16 + 2).min(area.height);
    let (x, y) = if centered {
        ((area.width - w) / 2, (area.height - h) / 2)
    } else {
        (
            area.width - w,
            area.height.saturating_sub(2).saturating_sub(h),
        )
    };
    let rect = Rect::new(x, y, w, h);
    let text: Vec<Line> = lines.iter().map(|l| Line::raw(l.as_str())).collect();
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(text).block(Block::bordered().title(title)),
        rect,
    );
}

#[cfg(test)]
#[path = "ui_tests.rs"]
mod tests;
