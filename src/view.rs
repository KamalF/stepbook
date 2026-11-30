use pulldown_cmark::{Alignment, HeadingLevel};
use ratatui::Frame;
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use ratatui::buffer::CellWidth;
use ratatui::layout::{Constraint, Layout, Position, Rect, Size};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::merge::MergeStrategy;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Padding, Paragraph, Wrap};

use crate::doc::{Cell, DIM, Document, Item, Kind, WARNING, escaped};
use crate::run;
use crate::term::Rows;

const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);
const ERROR: Style = Style::new().fg(Color::Red);
const SUCCESS: Style = Style::new().fg(Color::Green);
const BLOCK_GUTTER: Style = Style::new();
const SELECTED: Style = Style::new().fg(Color::Blue).add_modifier(Modifier::BOLD);
/// "▐" has an East Asian width of N, so every terminal draws it 1 column
/// wide. "▌" has an ambiguous width: a terminal set to draw it wide
/// would shift the code after it.
const GUTTER: &str = "▐ ";
const GUTTER_WIDTH: usize = 2;
/// The gutter of a row of output, as wide as `GUTTER`. A block in a quote
/// has the solid "│" of the quote in the column of this dashed mark.
const OUTPUT_GUTTER: &str = "╎ ";
/// The second column of the gutter on a row that goes on from a wrapped
/// line of code or info line. Text never reaches the gutter, so it cannot
/// fake the mark.
const WRAP_MARK: &str = "↪";
/// The rows of the button bar of touch mode: a boxed button is about 9 mm
/// tall on a phone, where a row is about 3 mm tall (spec 7.5).
const BAR_HEIGHT: u16 = 3;
/// The sidebar shows on terminals at least this wide.
const SIDEBAR_SCREEN_WIDTH: u16 = 80;

/// How much darker than the background of the terminal a block is, on
/// each of red, green and blue, so that blocks stand apart from the prose;
/// the selected block; and the output of a block, which stands apart from
/// both (spec 5.3).
const BLOCK_SHADE: u8 = 12;
const SELECTED_SHADE: u8 = 20;
const OUTPUT_SHADE: u8 = 6;

/// The color `(red, green, blue)` of the background darker by `step`, or
/// lighter on a background so dark that a darker shade would not show.
fn shade((red, green, blue): (u8, u8, u8), step: u8) -> Color {
    let lighter = red.max(green).max(blue) < SELECTED_SHADE;
    let value = |v: u8| match lighter {
        true => v + step,
        false => v.saturating_sub(step),
    };
    Color::Rgb(value(red), value(green), value(blue))
}

/// The state of a block that has run, or tried to (spec 6.2).
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// Running for this long.
    Running(Duration),
    /// Ended after `took`. `saved` is false if the run saved no session
    /// state (spec 9.2).
    Ended {
        status: run::Status,
        took: Duration,
        saved: bool,
    },
    /// Could not start, for this reason.
    NotStarted(String),
}

/// Where the keys go, and what the screen shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Mode {
    /// The keys of the document view (spec 7.1).
    Normal,
    /// The keys go to the run of block i, the selected block (spec 7.2).
    Input(usize),
    /// The full-screen view of a block (spec 7.3).
    Full(Full),
}

/// The full-screen view of a block. While the block runs, the keys go to
/// its program.
#[derive(Clone, Debug, PartialEq)]
pub struct Full {
    pub block: usize,
    /// While the block runs, each row of its screen. After its run, its
    /// scrollback and its screen.
    pub rows: Rows,
    /// After the run, the lines under the view.
    pub scroll: usize,
    /// If the program was on the alternate screen when the view opened:
    /// the mode that the view goes back to when the program leaves it.
    pub back: Option<Back>,
}

/// What a tap at a position of the screen is on (spec 7.5).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    /// A row of block i in the document view: its info line, its code or
    /// its output.
    Block(usize),
    /// The row of block i in the sidebar.
    Sidebar(usize),
    Button(Button),
    Nothing,
}

/// A line of text for the program of a block, which stepbook keeps until
/// Enter (spec 7.5).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LineEdit {
    pub text: String,
    /// Whether the echo of the run is off: the text then shows as
    /// `*`.
    pub masked: bool,
    /// Whether stepbook dropped a hidden line (spec 7.5).
    pub dropped: bool,
}

/// A button of the bar of touch mode (spec 7.5).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    Run,
    Input,
    Output,
    Quit,
    Back,
    Type,
    Send,
    Cancel,
    Yes,
    No,
}

impl Button {
    fn label(self) -> &'static str {
        match self {
            Button::Run => "Run",
            Button::Input => "Input",
            Button::Output => "Output",
            Button::Quit => "Quit",
            Button::Back => "Back",
            Button::Type => "Type",
            Button::Send => "Send",
            Button::Cancel => "Cancel",
            Button::Yes => "Yes",
            Button::No => "No",
        }
    }
}

/// The mode after the full-screen view of a program that leaves the
/// alternate screen (spec 6.3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Back {
    Normal,
    Input,
}

pub struct View {
    pub doc: Document,
    /// The file name.
    pub title: String,
    pub selected: Option<usize>,
    pub scroll: usize,
    pub mode: Mode,
    /// Whether the glyph of a running block shows: it blinks.
    pub blink: bool,
    /// The question that the footer asks, in place of the keys, without
    /// the "(y/N)" that the footer adds (spec 7.4).
    pub question: Option<String>,
    /// The notification that the footer shows, in place of the keys.
    pub notice: Option<String>,
    /// The background color of the terminal, as red, green and blue, if
    /// it gave it: blocks get a shade of it.
    pub background: Option<(u8, u8, u8)>,
    /// Touch mode (spec 7.5).
    pub touch: bool,
    /// The line editor of touch mode, open while the keys go to a program
    /// (spec 7.5).
    pub line: Option<LineEdit>,
    statuses: Vec<Option<Status>>,
    /// Whether the program of each block is on the alternate screen.
    alternates: Vec<bool>,
    /// Whether each block waits for input (spec 6.2).
    waiting: Vec<bool>,
    /// Whether the code of each block changed since its run (spec 10).
    changed: Vec<bool>,
    /// The width of the sidebar, which only a reload changes.
    sidebar: u16,
    /// The output under each block: the last rows of its terminal.
    outputs: Vec<Rows>,
    /// The layout of the document at the last width: each key and each
    /// frame needs it, and 1 MB of tabs in code takes 0.9 s to lay out.
    page: RefCell<Option<Rc<Page>>>,
    /// The info rows of each block at the width of the page. They change
    /// with the state of the block, every second while it runs, so they
    /// stay out of the page.
    infos: RefCell<Vec<Option<Vec<Line<'static>>>>>,
}

impl View {
    pub fn new(doc: Document, title: String) -> Self {
        let selected = (!doc.blocks.is_empty()).then_some(0);
        let blocks = doc.blocks.len();
        View {
            sidebar: sidebar_width(&doc),
            doc,
            title,
            selected,
            scroll: 0,
            mode: Mode::Normal,
            blink: true,
            question: None,
            notice: None,
            background: None,
            touch: false,
            line: None,
            statuses: vec![None; blocks],
            alternates: vec![false; blocks],
            waiting: vec![false; blocks],
            changed: vec![false; blocks],
            outputs: vec![Rows::default(); blocks],
            page: RefCell::default(),
            infos: RefCell::new(vec![None; blocks]),
        }
    }

    pub fn draw(&self, frame: &mut Frame) {
        if too_small(frame.area().as_size()) {
            let message = "Enlarge the terminal to at least 40 columns and 8 rows.";
            let text = Paragraph::new(message).wrap(Wrap { trim: true });
            frame.render_widget(text, frame.area());
            return;
        }
        if let Mode::Full(full) = &self.mode {
            self.draw_full(frame, full);
            return;
        }
        let (sidebar, document) = self.areas(frame.area());
        if let Some(sidebar) = sidebar {
            self.draw_sidebar(frame, sidebar);
        }
        frame.render_widget(self.document_block(), document);
        let (shown, text, scroll) = self.shown(frame.area());
        for (y, row) in (text.y..text.bottom()).zip(scroll..shown.len()) {
            let shaded = match shown.row(row) {
                Row::Page(_) => None,
                Row::Output(block, _) => Some((block, OUTPUT_SHADE)),
                Row::Info(block, _) | Row::Code(block, _) if self.selected == Some(block) => {
                    Some((block, SELECTED_SHADE))
                }
                Row::Info(block, _) | Row::Code(block, _) => Some((block, BLOCK_SHADE)),
            };
            if let Some(background) = self.background
                && let Some((block, step)) = shaded
            {
                // From the column after "▐" or "╎", to the right edge of the
                // text: the bar is the left edge of the block. The line comes
                // over the shade, so a cell that the program gave a
                // background keeps it.
                let x = text.x + text_width(&shown.page.prefixes[block]) as u16 + 1;
                let width = text.right().saturating_sub(x);
                let area = Rect::new(x, y, width, 1);
                let style = Style::new().bg(shade(background, step));
                frame.buffer_mut().set_style(area, style);
            }
            let line = self.line(&shown, row, self.selected);
            frame.buffer_mut().set_line(text.x, y, &line, text.width);
        }
        if let Mode::Input(i) = self.mode
            && let Some((line, column)) = self.outputs[i].cursor
        {
            let row = shown.block(i).end + line;
            let x = text_width(&shown.page.prefixes[i]) + GUTTER_WIDTH + usize::from(column);
            if (scroll..scroll + usize::from(text.height)).contains(&row)
                && x < usize::from(text.width)
            {
                let y = text.y + (row - scroll) as u16;
                frame.set_cursor_position((text.x + x as u16, y));
            }
        }
        self.draw_bottom(frame);
    }

    /// The footer, then the button bar of touch mode. The line editor takes
    /// the footer, and the cursor, which the frame takes from its last
    /// position: that of the program, if any, came before.
    fn draw_bottom(&self, frame: &mut Frame) {
        let (_, footer, bar) = self.split(frame.area());
        // A notification shows in every mode (spec 6.1), over the editor
        // too.
        let line = match (&self.question, &self.notice, &self.line) {
            (None, None, Some(edit)) => {
                let line = line_footer(edit, footer.width);
                let x = text_width(&line.spans) as u16;
                frame.set_cursor_position((footer.x + x, footer.y));
                line
            }
            _ => self.footer(footer.width),
        };
        frame.render_widget(line, footer);
        self.draw_bar(frame, bar);
    }

    /// The full-screen view: only the terminal of the block, so that a
    /// selection copies its text alone (spec 6.4), then the footer.
    fn draw_full(&self, frame: &mut Frame, full: &Full) {
        let (area, _, _) = self.split(frame.area());
        let lines = &full.rows.lines;
        // After the run, the view ends `scroll` lines above the last line.
        let height = usize::from(area.height);
        let first = match self.running(full.block) {
            true => 0,
            false => lines.len().saturating_sub(height + full.scroll),
        };
        for (y, line) in (area.y..area.bottom()).zip(&lines[first..]) {
            frame.buffer_mut().set_line(area.x, y, line, area.width);
        }
        if let Some((row, column)) = full.rows.cursor
            && row < height
            && column < area.width
        {
            frame.set_cursor_position((area.x + column, area.y + row as u16));
        }
        self.draw_bottom(frame);
    }

    pub fn running(&self, i: usize) -> bool {
        matches!(self.statuses[i], Some(Status::Running(_)))
    }

    /// The block whose program the keys go to: in input mode, or in the
    /// full-screen view of a running block (spec 7.2, 7.3).
    pub fn input_block(&self) -> Option<usize> {
        match &self.mode {
            Mode::Input(i) => Some(*i),
            Mode::Full(full) if self.running(full.block) => Some(full.block),
            Mode::Full(_) | Mode::Normal => None,
        }
    }

    /// Scrolls the full-screen view after the run by `lines` toward the
    /// start of the output, between its start and its end.
    pub fn scroll_full(&mut self, lines: isize, size: Size) {
        let height = usize::from(self.split(screen(size)).0.height);
        if let Mode::Full(full) = &mut self.mode {
            let last = full.rows.lines.len().saturating_sub(height);
            full.scroll = full.scroll.saturating_add_signed(lines).min(last);
        }
    }

    /// The mode, then the question, the notification or the keys that
    /// apply now (spec 6.1), cut with "…" to `width` columns. A question
    /// always keeps its "(y/N)" (spec 7.4). Both can quote a directory
    /// name (spec 6.5).
    fn footer(&self, width: u16) -> Line<'static> {
        let reversed = Style::new().add_modifier(Modifier::REVERSED);
        let state = (&self.question, self.input_block(), &self.mode, &self.notice);
        let label = match (self.input_block(), &self.mode) {
            (Some(_), _) => " INPUT ",
            (None, Mode::Full(_)) => " OUTPUT ",
            (None, _) => " NORMAL ",
        };
        let (mode, text, end) = match state {
            (Some(question), ..) => (" CONFIRM ", escaped(question, Style::new()), " (y/N)"),
            // In every mode: a failed write to the log says so at most once
            // every 10 s.
            (None, _, _, Some(notice)) => (label, escaped(notice, WARNING), ""),
            (None, Some(i), ..) => {
                let keys = format!("keys go to {}  ^o leave", self.doc.label(i));
                (label, vec![Span::raw(keys)], "")
            }
            (None, None, Mode::Full(full), None) => {
                let keys = format!("{}  ↑↓ scroll  o back", self.doc.label(full.block));
                (label, vec![Span::raw(keys)], "")
            }
            // The buttons act on the selected block.
            (None, None, _, None) if self.touch => {
                let selected = self.selected.map(|i| self.doc.label(i)).unwrap_or_default();
                (label, escaped(&selected, Style::new()), "")
            }
            (None, None, _, None) => {
                let status = self.selected.and_then(|i| self.statuses[i].as_ref());
                let input = match status {
                    Some(Status::Running(_)) => "  i input  o output",
                    Some(Status::Ended { .. }) => "  o output",
                    Some(Status::NotStarted(_)) | None => "",
                };
                let keys = format!("↑↓ move  ↵ run{input}  q quit");
                (label, vec![Span::raw(keys)], "")
            }
        };
        // The mode and the end are ASCII: one column per byte.
        let room = usize::from(width).saturating_sub(mode.len() + 2 + end.len());
        let spans = [
            vec![Span::styled(mode, reversed), Span::raw("  ")],
            truncate(&text, room),
            vec![Span::raw(end)],
        ];
        Line::from(spans.concat())
    }

    /// The areas of the sidebar (none on a narrow screen) and of the
    /// document view. They share the border between them.
    fn areas(&self, screen: Rect) -> (Option<Rect>, Rect) {
        let (main, _, _) = self.split(screen);
        if main.width < SIDEBAR_SCREEN_WIDTH {
            return (None, main);
        }
        let width = self.sidebar;
        let sidebar = Rect {
            width: width + 1,
            ..main
        };
        let document = Rect {
            x: main.x + width,
            width: main.width - width,
            ..main
        };
        (Some(sidebar), document)
    }

    /// The rows of the document view on `screen`, the area of its text, and
    /// the scroll, no more than the largest one. The keys and the drawing
    /// both use it, so that they agree on the height of the view.
    fn shown(&self, screen: Rect) -> (Shown, Rect, usize) {
        let (_, document) = self.areas(screen);
        let text = self.document_block().inner(document);
        let shown = self.shown_at(usize::from(text.width));
        let scroll = self.scroll.min(shown.max_scroll(usize::from(text.height)));
        (shown, text, scroll)
    }

    fn shown_at(&self, width: usize) -> Shown {
        let mut cache = self.page.borrow_mut();
        let page = match &*cache {
            Some(page) if page.width == width => page.clone(),
            _ => {
                self.infos.borrow_mut().fill(None);
                cache.insert(Rc::new(layout(&self.doc, width))).clone()
            }
        };
        let mut infos = self.infos.borrow_mut();
        for (i, info) in infos.iter_mut().enumerate() {
            // The first info row takes the list marker of the item.
            info.get_or_insert_with(|| {
                let status = self.statuses[i].as_ref();
                let (alternate, changed) = (self.alternates[i], self.changed[i]);
                let waiting = self.waiting[i];
                let width = page.widths[i];
                let rows = info_rows(&self.doc, i, status, alternate, waiting, changed, width);
                prefixed(&page.firsts[i], &page.prefixes[i], rows).collect()
            });
        }
        let infos = infos.iter().map(|info| info.as_ref().map_or(0, Vec::len));
        let outputs = self.outputs.iter().map(|output| output.lines.len());
        Shown::new(page, infos.collect(), outputs.collect())
    }

    /// Row `row` of the document view. The gutter of the `selected` block
    /// takes the style of the selection.
    fn line(&self, shown: &Shown, row: usize, selected: Option<usize>) -> Line<'static> {
        let page = &shown.page;
        let gutter = |mut line: Line<'static>, block: usize| {
            if selected == Some(block) {
                line.spans[page.prefixes[block].len()].style = SELECTED;
            }
            line
        };
        match shown.row(row) {
            Row::Page(i) => page.lines[i].clone(),
            Row::Code(block, i) => gutter(page.lines[i].clone(), block),
            Row::Info(block, i) => {
                let info = &self.infos.borrow()[block];
                let rows = info.as_ref().expect("shown_at makes the info rows");
                gutter(rows[i].clone(), block)
            }
            // Output takes the column of the code, after a mark in the
            // column of the gutter, where a program cannot write: its
            // output cannot pass for the code of a nested block.
            Row::Output(block, i) => {
                let mut spans = page.prefixes[block].clone();
                spans.push(Span::styled(OUTPUT_GUTTER, DIM));
                spans.extend(self.outputs[block].lines[i].spans.iter().cloned());
                gutter(Line::from(spans), block)
            }
        }
    }

    /// All the rows of the document view at a width of text, without a
    /// selection, and the rows of each block: its info line, then its code.
    #[cfg(test)]
    pub fn rows(&self, width: usize) -> (Vec<Line<'static>>, Vec<Range<usize>>) {
        let shown = self.shown_at(width);
        let lines = (0..shown.len()).map(|row| self.line(&shown, row, None));
        let blocks = (0..self.doc.blocks.len()).map(|i| shown.block(i));
        (lines.collect(), blocks.collect())
    }

    /// Sets whether the program of block `i` is on the alternate screen,
    /// and returns whether it switched. While it runs there, its info line
    /// says so (spec 6.3).
    pub fn set_alternate(&mut self, i: usize, alternate: bool) -> bool {
        let switched = self.alternates[i] != alternate;
        if switched {
            self.alternates[i] = alternate;
            self.infos.get_mut()[i] = None;
        }
        switched
    }

    pub fn alternate(&self, i: usize) -> bool {
        self.alternates[i]
    }

    /// Sets whether block `i` waits for input, and returns whether it
    /// switched. While it runs, its info line says so (spec 6.2).
    pub fn set_waiting(&mut self, i: usize, waiting: bool) -> bool {
        let switched = self.waiting[i] != waiting;
        if switched {
            self.waiting[i] = waiting;
            self.infos.get_mut()[i] = None;
        }
        switched
    }

    /// Sets whether the code of block `i` changed since its run.
    pub fn set_changed(&mut self, i: usize, changed: bool) {
        if self.changed[i] != changed {
            self.changed[i] = changed;
            self.infos.get_mut()[i] = None;
        }
    }

    /// Takes the document of a reload (spec 10). For each block of `doc`,
    /// `matches` gives the block that it was, if any, and `changed`
    /// whether its code changed since its run; `moves` is the inverse of
    /// `matches`. The state of each block follows it, and the selection
    /// stays on its block, or moves to the next block if a reload removed
    /// it.
    pub fn reload(
        &mut self,
        doc: Document,
        matches: &[Option<usize>],
        moves: &[Option<usize>],
        changed: Vec<bool>,
    ) {
        fn moved<T: Default>(old: &mut [T], matches: &[Option<usize>]) -> Vec<T> {
            let take = |i: &Option<usize>| i.map(|i| std::mem::take(&mut old[i]));
            matches
                .iter()
                .map(take)
                .map(Option::unwrap_or_default)
                .collect()
        }
        self.selected = match self.selected {
            // Its block, else the next block still there, else the last.
            Some(s) => moves[s..]
                .iter()
                .find_map(|&j| j)
                .or(matches.len().checked_sub(1)),
            None => (!matches.is_empty()).then_some(0),
        };
        self.mode = match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Input(i) => moves[i].map_or(Mode::Normal, Mode::Input),
            Mode::Full(full) => match moves[full.block] {
                Some(block) => Mode::Full(Full { block, ..full }),
                None => Mode::Normal,
            },
            Mode::Normal => Mode::Normal,
        };
        self.statuses = moved(&mut self.statuses, matches);
        self.alternates = moved(&mut self.alternates, matches);
        self.waiting = moved(&mut self.waiting, matches);
        self.outputs = moved(&mut self.outputs, matches);
        self.changed = changed;
        self.sidebar = sidebar_width(&doc);
        *self.infos.get_mut() = vec![None; doc.blocks.len()];
        *self.page.get_mut() = None;
        self.doc = doc;
    }

    pub fn set_status(&mut self, i: usize, status: Status) {
        if self.statuses[i].as_ref() != Some(&status) {
            self.statuses[i] = Some(status);
            self.infos.get_mut()[i] = None;
        }
    }

    /// The size of the PTY of block `i` on a screen of `size`: the screen
    /// without the footer in its full-screen view, else the columns of its
    /// code by that height (spec 6.3, 7.3).
    pub fn pty_size(&self, i: usize, size: Size) -> (u16, u16) {
        let area = self.split(screen(size)).0;
        let columns = match &self.mode {
            Mode::Full(full) if full.block == i => area.width,
            _ => self.shown(screen(size)).0.page.widths[i] as u16,
        };
        (columns, area.height.max(1))
    }

    #[cfg(test)]
    pub fn changed(&self, i: usize) -> bool {
        self.changed[i]
    }

    #[cfg(test)]
    pub fn output(&self, i: usize) -> &[Line<'static>] {
        &self.outputs[i].lines
    }

    pub fn status(&self, i: usize) -> Option<&Status> {
        self.statuses[i].as_ref()
    }

    /// Sets the output under block `i`. If the block is selected, and its
    /// output grows past the bottom of the view, the view scrolls to keep
    /// its last row visible. If the output is above the top of the screen,
    /// or above the selected block while the selected block is on the
    /// screen, the view scrolls by as many rows as the output grew or
    /// shrank: the rows under the output stay where they are (spec 6.3).
    pub fn set_output(&mut self, i: usize, rows: Rows, size: Size) {
        let (before, after) = (self.outputs[i].lines.len(), rows.lines.len());
        if before != after
            && let Some(scroll) = self.scroll_after(i, before, after, size)
        {
            self.scroll = scroll;
        }
        self.outputs[i] = rows;
        if self.selected == Some(i) && after > before && !too_small(size) {
            let (shown, text, scroll) = self.shown(screen(size));
            let end = shown.output_end(i);
            self.scroll = scroll.max(end.saturating_sub(usize::from(text.height)));
        }
    }

    /// The scroll after the output of block `i` goes from `before` rows to
    /// `after` (see `set_output`). It stops at the end of the document: a
    /// scroll past it would take effect later, when something else makes
    /// the document longer, such as an info line that wraps, and move the
    /// view.
    fn scroll_after(&self, i: usize, before: usize, after: usize, size: Size) -> Option<usize> {
        if too_small(size) {
            return None;
        }
        let (shown, text, scroll) = self.shown(screen(size));
        let height = usize::from(text.height);
        let view = scroll..scroll + height;
        let under = self.selected.filter(|&s| s > i).map(|s| shown.block(s));
        let on_screen = under.is_some_and(|b| b.start < view.end && b.end > view.start);
        let kept = match on_screen || shown.output_end(i) <= scroll {
            true => (scroll + after).saturating_sub(before),
            false => scroll,
        };
        let last = (shown.len() + after).saturating_sub(before + height);
        Some(kept.min(last))
    }

    /// Scrolls as little as possible to show the last row of the output of
    /// block `i`, where a running program shows its cursor.
    pub fn show_output_end(&mut self, i: usize, size: Size) {
        if too_small(size) {
            return;
        }
        let (shown, text, scroll) = self.shown(screen(size));
        let end = shown.output_end(i);
        let height = usize::from(text.height);
        self.scroll = scroll.clamp(end.saturating_sub(height), end - 1);
    }

    fn document_block(&self) -> Block<'static> {
        let mut title = vec![Span::raw(" ")];
        title.extend(escaped(&self.title, Style::new()));
        title.push(Span::raw(" "));
        Block::bordered()
            .title(Line::from(title))
            .padding(Padding::horizontal(1))
            .merge_borders(MergeStrategy::Exact)
    }

    fn sidebar_block(&self) -> Block<'static> {
        Block::bordered()
            .title(" blocks ")
            .merge_borders(MergeStrategy::Exact)
    }

    fn draw_sidebar(&self, frame: &mut Frame, area: Rect) {
        let block = self.sidebar_block();
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let first = self.sidebar_first(inner.height);
        let label_width = usize::from(inner.width).saturating_sub(3);
        for (y, i) in (inner.y..inner.bottom()).zip(first..self.doc.blocks.len()) {
            let (marker, style) = if self.selected == Some(i) {
                (Span::styled("▶", SELECTED), SELECTED)
            } else {
                (Span::raw(" "), Style::new())
            };
            // A block that a reload removed shows that it still runs.
            let glyph = match (self.doc.blocks[i].problem, &self.statuses[i]) {
                (_, Some(Status::Running(_))) if !self.blink => Span::raw(" "),
                (_, Some(status @ Status::Running(_))) => status_glyph(status),
                (Some(_), _) => Span::styled("!", ERROR),
                (None, Some(_)) if self.changed[i] => Span::styled("~", WARNING),
                (None, Some(status)) => status_glyph(status),
                (None, None) => Span::raw(" "),
            };
            let mut spans = vec![marker, glyph, Span::raw(" ")];
            spans.extend(truncate(
                &[Span::styled(self.doc.label(i), style)],
                label_width,
            ));
            frame
                .buffer_mut()
                .set_line(inner.x, y, &Line::from(spans), inner.width);
        }
    }

    /// The area of the view, of the footer, and of the button bar of touch
    /// mode, which has no rows in the default mode (spec 7.5).
    fn split(&self, screen: Rect) -> (Rect, Rect, Rect) {
        let bar = if self.touch { BAR_HEIGHT } else { 0 };
        let rows = [
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Length(bar),
        ];
        let [main, footer, bar] = Layout::vertical(rows).areas(screen);
        (main, footer, bar)
    }

    /// The buttons of the bar, and whether each one applies now. A button
    /// keeps its place within a mode: one that does not apply shows dim,
    /// and does what its key does (spec 7.5).
    fn buttons(&self) -> Vec<(Button, bool)> {
        // No takes the places of Run and Quit, which ask the questions: the
        // next taps of a double tap must not answer yes.
        if self.question.is_some() {
            return vec![(Button::No, true), (Button::Yes, true), (Button::No, true)];
        }
        if self.line.is_some() {
            return vec![(Button::Send, true), (Button::Cancel, true)];
        }
        if self.input_block().is_some() {
            return vec![(Button::Back, true), (Button::Type, true)];
        }
        if let Mode::Full(_) = self.mode {
            return vec![(Button::Back, true)];
        }
        let status = self.selected.and_then(|i| self.statuses[i].as_ref());
        let running = matches!(status, Some(Status::Running(_)));
        let ran = matches!(status, Some(Status::Running(_) | Status::Ended { .. }));
        vec![
            (Button::Run, true),
            (Button::Input, running),
            (Button::Output, ran),
            (Button::Quit, true),
        ]
    }

    /// The buttons of the bar, whether they apply or not.
    pub fn bar(&self) -> Vec<Button> {
        self.buttons()
            .into_iter()
            .map(|(button, _)| button)
            .collect()
    }

    /// The area of each button in `bar`, with a column between two
    /// buttons: the buttons share the width.
    fn button_areas(bar: Rect, buttons: usize) -> Vec<Rect> {
        let columns = vec![Constraint::Fill(1); buttons];
        Layout::horizontal(columns).spacing(1).split(bar).to_vec()
    }

    fn draw_bar(&self, frame: &mut Frame, bar: Rect) {
        let buttons = self.buttons();
        for ((button, applies), area) in buttons.iter().zip(Self::button_areas(bar, buttons.len()))
        {
            let style = if *applies { Style::new() } else { DIM };
            let label = Paragraph::new(Line::styled(button.label(), style))
                .centered()
                .block(Block::bordered().border_style(style));
            frame.render_widget(label, area);
        }
    }

    /// The first block that the sidebar shows, in `rows` rows: it scrolls
    /// to keep the selected block visible.
    fn sidebar_first(&self, rows: u16) -> usize {
        let rows = usize::from(rows);
        match self.selected {
            Some(i) if i >= rows => i + 1 - rows,
            _ => 0,
        }
    }

    /// What a tap at `at` is on, on a screen of `size`, as the last frame
    /// drew it. The caller checks that the screen is not too small for the
    /// view: the layout of a crafted file at a tiny width costs too much.
    pub fn hit(&self, at: Position, size: Size) -> Hit {
        let (_, _, bar) = self.split(screen(size));
        if bar.contains(at) {
            let buttons = self.buttons();
            let areas = Self::button_areas(bar, buttons.len());
            let button = buttons
                .iter()
                .zip(areas)
                .find(|(_, area)| area.contains(at));
            return button.map_or(Hit::Nothing, |((button, _), _)| Hit::Button(*button));
        }
        if let Mode::Full(_) = self.mode {
            return Hit::Nothing;
        }
        let (sidebar, document) = self.areas(screen(size));
        if let Some(sidebar) = sidebar {
            let inner = self.sidebar_block().inner(sidebar);
            if inner.contains(at) {
                let i = self.sidebar_first(inner.height) + usize::from(at.y - inner.y);
                return match i < self.doc.blocks.len() {
                    true => Hit::Sidebar(i),
                    false => Hit::Nothing,
                };
            }
        }
        let (shown, text, scroll) = self.shown(screen(size));
        // The padding of the view counts as its rows.
        let rows = Block::bordered().inner(document);
        if !rows.contains(at) {
            return Hit::Nothing;
        }
        let row = scroll + usize::from(at.y - text.y);
        if row >= shown.len() {
            return Hit::Nothing;
        }
        match shown.row(row) {
            Row::Info(i, _) | Row::Code(i, _) | Row::Output(i, _) => Hit::Block(i),
            Row::Page(_) => Hit::Nothing,
        }
    }

    /// The block that each row of the screen shows in the document view,
    /// as `hit` finds it there.
    pub fn row_blocks(&self, size: Size) -> Vec<Option<usize>> {
        let mut rows = vec![None; usize::from(size.height)];
        if too_small(size) {
            return rows;
        }
        let (shown, text, scroll) = self.shown(screen(size));
        for (y, row) in (text.y..text.bottom()).zip(scroll..shown.len()) {
            if let Row::Info(i, _) | Row::Code(i, _) | Row::Output(i, _) = shown.row(row) {
                rows[usize::from(y)] = Some(i);
            }
        }
        rows
    }

    /// Moves the selection by `step` blocks, and scrolls to show it.
    pub fn select_by(&mut self, step: isize, size: Size) {
        if let Some(i) = self.selected {
            let last = self.doc.blocks.len() - 1;
            self.select(i.saturating_add_signed(step).min(last), size);
        }
    }

    pub fn select_first(&mut self, size: Size) {
        match self.doc.blocks.is_empty() {
            true => self.scroll = 0,
            false => self.select(0, size),
        }
    }

    pub fn select_last(&mut self, size: Size) {
        match self.doc.blocks.len() {
            0 => {
                let (shown, text, _) = self.shown(screen(size));
                self.scroll = shown.max_scroll(usize::from(text.height));
            }
            n => self.select(n - 1, size),
        }
    }

    pub fn select(&mut self, i: usize, size: Size) {
        self.selected = Some(i);
        self.reveal(size);
    }

    /// Scrolls to show the selected block with its output, as `j` and `k`
    /// do, and returns whether the view showed it so already. `Enter` runs
    /// only such a block: after the startup or a resize, the selection can
    /// be off the screen.
    pub fn reveal(&mut self, size: Size) -> bool {
        let Some(i) = self.selected else {
            return false;
        };
        let (shown, text, scroll) = self.shown(screen(size));
        let height = usize::from(text.height);
        // The whole block first, then as much of its output as fits.
        let block = shown.block(i);
        let end = shown.output_end(i).min(block.start + height).max(block.end);
        self.scroll = scroll_to(scroll, shown.top(i), &(block.start..end), height);
        self.scroll == scroll
    }

    /// Scrolls one page down (`pages` = 1) or up (-1). The selection moves
    /// to the first block whose info line is in view, else to the first
    /// block in view, but never against the scroll: at the bottom, Page
    /// Down must not select the block above, which Enter would then run.
    pub fn scroll_pages(&mut self, pages: isize, size: Size) {
        let (shown, text, scroll) = self.shown(screen(size));
        let height = usize::from(text.height);
        self.scroll = scroll
            .saturating_add_signed(pages * height as isize)
            .min(shown.max_scroll(height));
        let view = self.scroll..self.scroll + height;
        if let Some(i) = shown.first_in_view(&view) {
            let backwards = self
                .selected
                .is_some_and(|s| (i as isize - s as isize) * pages < 0);
            if !backwards {
                self.selected = Some(i);
            }
        }
    }

    /// Scrolls by `rows`, down if positive, as a turn of the wheel does in
    /// touch mode (spec 7.5). In the document view, if the view no longer
    /// shows the info line or the code of the selected block, the selection
    /// moves as for Page Down. Any block that the view shows can take it:
    /// the selected block is out of the view. In input mode, the selection
    /// stays: it is the block that takes the keys.
    pub fn scroll_rows(&mut self, rows: isize, size: Size) {
        let (shown, text, scroll) = self.shown(screen(size));
        let height = usize::from(text.height);
        self.scroll = (scroll.saturating_add_signed(rows)).min(shown.max_scroll(height));
        let view = self.scroll..self.scroll + height;
        if self.mode == Mode::Normal
            && self
                .selected
                .is_some_and(|s| !overlaps(&shown.block(s), &view))
            && let Some(i) = shown.first_in_view(&view)
        {
            self.selected = Some(i);
        }
    }
}

/// Whether two ranges of rows share a row.
fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && a.end > b.start
}

/// The width of the sidebar, with its left border.
fn sidebar_width(doc: &Document) -> u16 {
    let labels = (0..doc.blocks.len()).map(|i| text_width(&[Span::raw(doc.label(i))]));
    let width = labels.max().unwrap_or(0) + 4;
    width.clamp(12, 30) as u16
}

/// The smallest screen that stepbook lays the document out on. Below it,
/// code under a list marker has no room, and the layout costs too much: a
/// file of 1 MB of tabs in code took 2.5 GB to lay out at 6 columns.
const MIN_WIDTH: u16 = 40;
const MIN_HEIGHT: u16 = 8;

/// Whether the screen is too small for the document. stepbook then shows
/// only a message, and the keys that move do nothing.
pub fn too_small(size: Size) -> bool {
    size.width < MIN_WIDTH || size.height < MIN_HEIGHT
}

fn screen(size: Size) -> Rect {
    Rect::from((Position::ORIGIN, size))
}

/// The rows of the document view: the lines of the page, with the info
/// rows of each block above its code, and its output under it.
struct Shown {
    page: Rc<Page>,
    infos: Vec<usize>,
    outputs: Vec<usize>,
    /// The rows of info and output above each block, then in all.
    above: Vec<usize>,
    starts: Vec<usize>,
}

#[derive(Debug, PartialEq)]
enum Row {
    /// A line of the page, out of the blocks.
    Page(usize),
    /// A line of the page, of the code of a block.
    Code(usize, usize),
    Info(usize, usize),
    Output(usize, usize),
}

impl Shown {
    fn new(page: Rc<Page>, infos: Vec<usize>, outputs: Vec<usize>) -> Shown {
        let mut above = vec![0];
        for (info, output) in infos.iter().zip(&outputs) {
            above.push(above[above.len() - 1] + info + output);
        }
        let starts = (page.blocks.iter().zip(&above))
            .map(|(code, above)| code.start + above)
            .collect();
        Shown {
            page,
            infos,
            outputs,
            above,
            starts,
        }
    }

    fn len(&self) -> usize {
        self.page.lines.len() + self.above[self.above.len() - 1]
    }

    fn max_scroll(&self, height: usize) -> usize {
        self.len().saturating_sub(height)
    }

    fn output_end(&self, i: usize) -> usize {
        self.block(i).end + self.outputs[i]
    }

    /// The rows of the info line and the code of block `i`.
    fn block(&self, i: usize) -> Range<usize> {
        let code = &self.page.blocks[i];
        code.start + self.above[i]..code.end + self.above[i] + self.infos[i]
    }

    /// The row of the paragraph above block `i`, else its first row: the
    /// page gives the start of its code, where its info rows go.
    fn top(&self, i: usize) -> usize {
        self.page.tops[i] + self.above[i]
    }

    /// The first block whose info line is in `view`, else the first block
    /// in it. Blocks come in order and never share a row, so only the
    /// block before the first one that starts in the view can reach into
    /// it from above.
    fn first_in_view(&self, view: &Range<usize>) -> Option<usize> {
        let first = self.starts.partition_point(|&start| start < view.start);
        if self
            .starts
            .get(first)
            .is_some_and(|&start| start < view.end)
        {
            return Some(first);
        }
        let before = first.checked_sub(1)?;
        overlaps(&self.block(before), view).then_some(before)
    }

    fn row(&self, row: usize) -> Row {
        let started = self.starts.partition_point(|&start| start <= row);
        let Some(i) = started.checked_sub(1) else {
            return Row::Page(row);
        };
        let start = self.starts[i];
        let code = start + self.infos[i];
        let output = self.block(i).end;
        if row < code {
            Row::Info(i, row - start)
        } else if row < output {
            Row::Code(i, self.page.blocks[i].start + row - code)
        } else if row < output + self.outputs[i] {
            Row::Output(i, row - output)
        } else {
            Row::Page(row - self.above[i + 1])
        }
    }
}

/// The scroll closest to `scroll` that shows the lines from `top` to the
/// end of `block`. If they do not fit in `height`, it shows the whole
/// block, with the end of the paragraph above it. A block taller than the
/// view shows from `top`, or from its first line if `top` is too far above.
fn scroll_to(scroll: usize, top: usize, block: &Range<usize>, height: usize) -> usize {
    if block.end - top > height {
        if block.len() <= height {
            block.end - height
        } else if block.start - top < height {
            top
        } else {
            block.start
        }
    } else if top < scroll {
        top
    } else if block.end > scroll + height {
        block.end - height
    } else {
        scroll
    }
}

pub struct Page {
    pub width: usize,
    pub lines: Vec<Line<'static>>,
    /// The lines of the code of each block. Its info rows come above them,
    /// and change with its state: the page leaves them out.
    pub blocks: Vec<Range<usize>>,
    /// The first line of the paragraph above each block, or the first line
    /// of the block if no paragraph is right above it.
    pub tops: Vec<usize>,
    /// The prefix of the rows of each block after its first: its output
    /// takes it too. The gutter's span comes right after it, and the view
    /// draws the gutter of the selected block in the style of the
    /// selection.
    pub prefixes: Vec<Vec<Span<'static>>>,
    /// The prefix of the first row of each block, its first info row, with
    /// the marker of its list item.
    pub firsts: Vec<Vec<Span<'static>>>,
    /// The columns of the code of each block, after its prefixes and
    /// gutter.
    pub widths: Vec<usize>,
}

/// The most columns of a paragraph, a heading or a rule, after the
/// prefixes of its lists and quotes: on a wide terminal, longer lines of
/// prose are hard to read. Code, output and tables take the full width: a
/// program prints to the width of its terminal, and code wraps at any
/// character.
const MAX_PROSE: usize = 100;

pub fn layout(doc: &Document, width: usize) -> Page {
    let mut lines = Vec::new();
    let mut blocks = vec![0..0; doc.blocks.len()];
    let mut tops = vec![0; doc.blocks.len()];
    let mut prefixes = vec![Vec::new(); doc.blocks.len()];
    let mut firsts = vec![Vec::new(); doc.blocks.len()];
    let mut widths = vec![0; doc.blocks.len()];
    // The first line of the last item that is not blank, if it is text.
    let mut paragraph = None;
    for item in &doc.items {
        let start = lines.len();
        let (first, rest) = fitted_prefixes(item, width);
        let width = width.saturating_sub(text_width(rest)).max(1);
        let code_width = width.saturating_sub(GUTTER_WIDTH).max(1);
        let prose_width = width.min(MAX_PROSE);
        let body = match &item.kind {
            Kind::Text(text) => wrap(text, prose_width),
            Kind::Heading(level, text) => {
                let mut body = wrap(text, prose_width);
                let rule = match level {
                    HeadingLevel::H1 => "━",
                    HeadingLevel::H2 => "─",
                    _ => "",
                };
                if !rule.is_empty() {
                    body.push(Line::from(Span::styled(rule.repeat(prose_width), DIM)));
                }
                body
            }
            Kind::Table(aligns, rows) => table(aligns, rows, width),
            Kind::Code { lines, block } => code(lines, *block, code_width),
            Kind::Source(lines) => lines.iter().flat_map(|l| hard_wrap(l, width)).collect(),
            Kind::Rule => vec![Line::from(Span::styled("─".repeat(prose_width), DIM))],
            Kind::Blank => vec![Line::default()],
        };
        match item.kind {
            // The first row of a block is its first info row.
            Kind::Code { block: Some(i), .. } => {
                lines.extend(prefixed(rest, rest, body));
                blocks[i] = start..lines.len();
                tops[i] = paragraph.unwrap_or(start);
                prefixes[i] = rest.to_vec();
                firsts[i] = first.to_vec();
                widths[i] = code_width;
            }
            _ => lines.extend(prefixed(first, rest, body)),
        }
        if let Kind::Blank = item.kind {
            continue;
        }
        paragraph = matches!(item.kind, Kind::Text(_)).then_some(start);
    }
    Page {
        width,
        lines,
        blocks,
        tops,
        prefixes,
        firsts,
        widths,
    }
}

/// The prefixes of an item, without the outer levels that would make them
/// wider than half the view: the text keeps room, and the code of a block
/// stays in view. The innermost level always stays, with its marker. Each
/// level is one span in both prefixes.
fn fitted_prefixes(item: &Item, width: usize) -> (&[Span<'static>], &[Span<'static>]) {
    let mut outer = 0;
    while outer + 1 < item.rest.len() && text_width(&item.rest[outer..]) > width / 2 {
        outer += 1;
    }
    (&item.first[outer..], &item.rest[outer..])
}

fn prefixed<'a>(
    first: &'a [Span<'static>],
    rest: &'a [Span<'static>],
    body: Vec<Line<'static>>,
) -> impl Iterator<Item = Line<'static>> + 'a {
    body.into_iter().enumerate().map(move |(i, line)| {
        let mut spans = if i == 0 { first } else { rest }.to_vec();
        spans.extend(line.spans);
        Line::from(spans)
    })
}

/// Draws a code block with a gutter. The code wraps at `width`, its
/// columns after the gutter, so that the view shows all the code that
/// runs. The info line of a block is not part of it: see `info_rows`.
fn code(lines: &[Vec<Span<'static>>], block: Option<usize>, width: usize) -> Vec<Line<'static>> {
    let style = match block {
        None => DIM,
        Some(_) => BLOCK_GUTTER,
    };
    let mut out = Vec::new();
    for line in lines {
        for (row, part) in hard_wrap(line, width).into_iter().enumerate() {
            out.push(Line::from(
                [gutter(row, style), mark_end_space(part.spans)].concat(),
            ));
        }
    }
    // An empty code block shows as a gutter, so that it, and the list
    // marker before it, stay in view. A block has its info line.
    if out.is_empty() && block.is_none() {
        out.push(Line::from(gutter(0, style)));
    }
    out
}

/// The gutter of row `row` of a line. A row that goes on from a wrapped
/// line has a mark in its gutter: without it, a part of a line that starts
/// with "#" would pass for a comment, and a long name for a line of code.
fn gutter(row: usize, style: Style) -> Vec<Span<'static>> {
    match row {
        0 => vec![Span::styled(GUTTER, style)],
        _ => vec![Span::styled("▐", style), Span::styled(WRAP_MARK, DIM)],
    }
}

/// The info line of block `i`, with its gutter, wrapped at `width`, the
/// columns of the code: its label, its state, its problem and its
/// warnings. The info line wraps, so that the view shows every warning.
fn info_rows(
    doc: &Document,
    i: usize,
    status: Option<&Status>,
    alternate: bool,
    waiting: bool,
    changed: bool,
    width: usize,
) -> Vec<Line<'static>> {
    let mut info = vec![Span::styled(doc.label(i), BOLD)];
    if changed {
        info.extend([Span::raw("  "), Span::styled("changed since run", WARNING)]);
    }
    if let Some(status) = status {
        info.push(Span::raw("  "));
        info.extend(status_spans(status));
    }
    let running = matches!(status, Some(Status::Running(_)));
    if alternate && running {
        info.push(Span::raw("  full-screen program, press o"));
    }
    if waiting && running && !alternate {
        info.extend([
            Span::raw("  "),
            Span::styled("waits for input, press i", WARNING),
        ]);
    }
    if let Some(problem) = doc.blocks[i].problem {
        info.extend([Span::raw("  "), Span::styled(problem, ERROR)]);
    }
    let warnings = &doc.blocks[i].warnings;
    if !warnings.is_empty() {
        info.push(Span::raw("  "));
        info.extend(escaped(&warnings.join("; "), WARNING));
    }
    let rows = wrap(&info, width).into_iter().enumerate();
    let rows = rows.map(|(row, line)| Line::from([gutter(row, BLOCK_GUTTER), line.spans].concat()));
    rows.collect()
}

/// The glyph of a block that has run (spec 6.2).
fn status_glyph(status: &Status) -> Span<'static> {
    match status {
        Status::Running(_) => Span::styled("●", WARNING),
        Status::Ended {
            status: run::Status::Code(0),
            ..
        } => Span::styled("✔", SUCCESS),
        Status::Ended { .. } | Status::NotStarted(_) => Span::styled("✘", ERROR),
    }
}

/// The state of a block on its info line (spec 6.2): `● running 0:04`,
/// `✔ rc=0 0:02`, `✘ rc=130 SIGINT 0:03`, or why it did not start.
fn status_spans(status: &Status) -> Vec<Span<'static>> {
    let time = |took: &Duration| {
        let seconds = took.as_secs();
        format!("{}:{:02}", seconds / 60, seconds % 60)
    };
    match status {
        Status::Running(took) => vec![
            status_glyph(status),
            Span::raw(format!(" running {}", time(took))),
        ],
        Status::Ended {
            status: exit,
            took,
            saved,
        } => {
            let signal = match exit {
                run::Status::Signal(signal) => format!(" {}", signal_name(*signal)),
                run::Status::Code(_) => String::new(),
            };
            let text = format!(" rc={}{signal} {}", exit.rc(), time(took));
            let mut spans = vec![status_glyph(status), Span::raw(text)];
            if !saved {
                spans.extend([Span::raw("  "), Span::styled("state not saved", WARNING)]);
            }
            spans
        }
        // The reason can quote a directory name, from a run (spec 6.5).
        Status::NotStarted(reason) => {
            let mut spans = vec![status_glyph(status), Span::raw(" ")];
            spans.extend(escaped(reason, ERROR));
            spans
        }
    }
}

fn signal_name(signal: i32) -> String {
    match signal_hook::low_level::signal_name(signal) {
        Some(name) => name.to_string(),
        None => format!("signal {signal}"),
    }
}

/// The mark of a space that ends a row of code, which would not show: after
/// a "\\", bash runs the next line on its own, and a space at a wrap would
/// glue two words. "␣" has a width of 1 in every terminal, unlike "·".
const SPACE_MARK: &str = "␣";

fn mark_end_space(mut spans: Vec<Span<'static>>) -> Vec<Span<'static>> {
    if let Some(last) = spans.last_mut()
        && last.content.ends_with(' ')
    {
        let style = last.style;
        last.content.to_mut().pop();
        if last.content.is_empty() {
            spans.pop();
        }
        spans.push(Span::styled(SPACE_MARK, style.patch(DIM)));
    }
    spans
}

/// Draws a table with box-drawing borders. If the table is wider than
/// `width`, the widest columns shrink, and their cells end with `…`.
fn table(aligns: &[Alignment], rows: &[Vec<Cell>], width: usize) -> Vec<Line<'static>> {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut widths = vec![1; columns];
    for row in rows {
        for (cell, w) in row.iter().zip(&mut widths) {
            *w = (*w).max(text_width(cell));
        }
    }
    // Each column takes a border and a space on each side of its text.
    let room = width.saturating_sub(3 * columns + 1);
    if room < columns {
        widths.fill(1);
    } else {
        // No column keeps more than the room, which bounds the loop.
        let mut total = 0;
        for w in &mut widths {
            *w = (*w).min(room);
            total += *w;
        }
        while total > room {
            *widths.iter_mut().max().unwrap() -= 1;
            total -= 1;
        }
    }
    // The view would clip the columns that start past its width.
    let shown = (widths.iter())
        .scan(1, |start, w| Some(std::mem::replace(start, *start + w + 3)))
        .take_while(|&start| start <= width)
        .count();
    widths.truncate(shown);
    let border = |left: &str, middle: &str, right: &str| {
        let parts: Vec<String> = widths.iter().map(|w| "─".repeat(w + 2)).collect();
        Line::from(Span::styled(
            format!("{left}{}{right}", parts.join(middle)),
            DIM,
        ))
    };
    let mut lines = vec![border("┌", "┬", "┐")];
    for (i, row) in rows.iter().enumerate() {
        let mut spans = vec![Span::styled("│", DIM)];
        for (column, w) in widths.iter().enumerate() {
            let mut cell = truncate(row.get(column).map_or(&[][..], Vec::as_slice), *w);
            if i == 0 {
                cell = cell
                    .into_iter()
                    .map(|s| s.patch_style(Modifier::BOLD))
                    .collect();
            }
            let gap = w - text_width(&cell);
            let before = match aligns.get(column) {
                Some(Alignment::Center) => gap / 2,
                Some(Alignment::Right) => gap,
                _ => 0,
            };
            spans.push(Span::raw(" ".repeat(before + 1)));
            spans.extend(cell);
            spans.push(Span::raw(" ".repeat(gap - before + 1)));
            spans.push(Span::styled("│", DIM));
        }
        lines.push(Line::from(spans));
        if i == 0 {
            lines.push(border("├", "┼", "┤"));
        }
    }
    lines.push(border("└", "┴", "┘"));
    lines
}

/// The footer of the line editor: the mode, then the end of the line that
/// fits, with a column left for the cursor (spec 7.5).
fn line_footer(line: &LineEdit, width: u16) -> Line<'static> {
    let reversed = Style::new().add_modifier(Modifier::REVERSED);
    let (mode, prompt) = (" TYPE ", "  > ");
    let text = match (line.dropped, line.masked) {
        (true, _) => vec![Span::styled("line dropped: Cancel, then Type", WARNING)],
        (false, true) => vec![Span::raw("*".repeat(line.text.chars().count()))],
        (false, false) => escaped(&line.text, Style::new()),
    };
    // The mode and the prompt are ASCII: one column per byte.
    let room = usize::from(width).saturating_sub(mode.len() + prompt.len() + 1);
    let spans = [
        vec![Span::styled(mode, reversed), Span::raw(prompt)],
        tail(&text, room),
    ];
    Line::from(spans.concat())
}

/// The end of styled text that fits in `width` columns, after a "…" if
/// the start does not fit.
fn tail(text: &[Span], width: usize) -> Vec<Span<'static>> {
    let all: Vec<Glyph> = glyphs(text).flatten().collect();
    if all.iter().map(|g| g.width).sum::<usize>() <= width {
        return join_styles(&all);
    }
    let mut kept = Vec::new();
    // The ellipsis takes a column.
    let mut used = 1;
    for glyph in all.iter().rev() {
        if used + glyph.width > width {
            break;
        }
        used += glyph.width;
        kept.push(*glyph);
    }
    if width > 0 {
        kept.push(Glyph {
            text: "…",
            style: Style::new(),
            width: 1,
            source: usize::MAX,
        });
    }
    kept.reverse();
    join_styles(&kept)
}

/// Cuts styled text to `width` columns. Cut text ends with `…`.
fn truncate(text: &[Span], width: usize) -> Vec<Span<'static>> {
    let mut kept: Vec<Glyph> = Vec::new();
    let mut used = 0;
    for glyph in glyphs(text).flatten() {
        if used + glyph.width <= width {
            used += glyph.width;
            kept.push(glyph);
            continue;
        }
        // Drop glyphs until the ellipsis fits. It takes the style of the
        // first glyph that does not show.
        let mut first_cut = glyph;
        while used + 1 > width
            && let Some(last) = kept.pop()
        {
            used -= last.width;
            first_cut = last;
        }
        if width > 0 {
            kept.push(Glyph {
                text: "…",
                style: first_cut.style,
                width: 1,
                source: usize::MAX,
            });
        }
        break;
    }
    join_styles(&kept)
}

/// Wraps styled text at `width` columns, at any grapheme.
fn hard_wrap(text: &[Span], width: usize) -> Vec<Line<'static>> {
    let mut wrapper = Wrapper::new(width);
    for glyph in glyphs(text).flatten() {
        wrapper.push(glyph);
    }
    wrapper.finish()
}

/// Word-wraps styled text to `width` columns. A word longer than the
/// width breaks at the width.
fn wrap(text: &[Span], width: usize) -> Vec<Line<'static>> {
    let mut wrapper = Wrapper::new(width);
    for glyph in glyphs(text) {
        match glyph {
            None => {
                wrapper.end_word();
                wrapper.spaces.clear();
                wrapper.break_line();
            }
            Some(glyph) if glyph.text == " " => {
                wrapper.end_word();
                // More spaces than the width never show: keep no more, so
                // that 1 MB of tabs does not fill the memory.
                if wrapper.spaces.len() < wrapper.width {
                    wrapper.spaces.push(glyph);
                }
            }
            Some(glyph) => wrapper.word.push(glyph),
        }
    }
    wrapper.finish()
}

/// A grapheme of styled text, with the columns that it takes on screen.
#[derive(Clone, Copy)]
struct Glyph<'a> {
    text: &'a str,
    style: Style,
    width: usize,
    /// The index of the span that the glyph comes from. Glyphs of two
    /// spans never merge: the merged text could form other graphemes, of
    /// another width, when the buffer of ratatui-core 0.1.2 splits it
    /// again.
    source: usize,
}

/// The graphemes of styled text, measured as the ratatui buffer measures
/// them. A hard line break, a span `\n` alone (see `doc::Kind::Text`),
/// gives `None`.
fn glyphs<'a>(text: &'a [Span<'a>]) -> impl Iterator<Item = Option<Glyph<'a>>> {
    text.iter().enumerate().flat_map(|(source, span)| {
        let hard_break = std::iter::once(None).filter(move |_| span.content == "\n");
        let glyphs = span.styled_graphemes(Style::new()).map(move |g| {
            Some(Glyph {
                text: g.symbol,
                style: g.style,
                width: usize::from(g.symbol.cell_width()),
                source,
            })
        });
        hard_break.chain(glyphs)
    })
}

fn text_width(text: &[Span]) -> usize {
    glyphs(text).flatten().map(|g| g.width).sum()
}

#[derive(Default)]
struct Wrapper<'a> {
    width: usize,
    lines: Vec<Line<'static>>,
    line: Vec<Glyph<'a>>,
    line_width: usize,
    word: Vec<Glyph<'a>>,
    /// The spaces before the word. They are dropped at a line break.
    spaces: Vec<Glyph<'a>>,
}

impl<'a> Wrapper<'a> {
    fn new(width: usize) -> Self {
        Wrapper {
            width,
            ..Default::default()
        }
    }

    /// Adds a glyph to the line, after a line break if it would pass the
    /// width. A glyph wider than the width gets a line of its own.
    fn push(&mut self, glyph: Glyph<'a>) {
        if self.line_width + glyph.width > self.width && !self.line.is_empty() {
            self.break_line();
        }
        self.line_width += glyph.width;
        self.line.push(glyph);
    }

    fn end_word(&mut self) {
        if self.word.is_empty() {
            return;
        }
        let spaces = std::mem::take(&mut self.spaces);
        let word = std::mem::take(&mut self.word);
        let word_width: usize = word.iter().map(|g| g.width).sum();
        if self.line_width + spaces.len() + word_width <= self.width {
            spaces.into_iter().for_each(|g| self.push(g));
        } else if !self.line.is_empty() {
            self.break_line();
        }
        word.into_iter().for_each(|g| self.push(g));
    }

    fn break_line(&mut self) {
        let glyphs = std::mem::take(&mut self.line);
        self.line_width = 0;
        self.lines.push(Line::from(join_styles(&glyphs)));
    }

    fn finish(mut self) -> Vec<Line<'static>> {
        self.end_word();
        self.break_line();
        self.lines
    }
}

/// Groups the glyphs of each span, and of each style, into spans.
fn join_styles(glyphs: &[Glyph]) -> Vec<Span<'static>> {
    let mut spans: Vec<Span> = Vec::new();
    let mut last_source = None;
    for glyph in glyphs {
        match spans.last_mut() {
            Some(span) if last_source == Some(glyph.source) && span.style == glyph.style => {
                span.content.to_mut().push_str(glyph.text);
            }
            _ => spans.push(Span::styled(glyph.text.to_string(), glyph.style)),
        }
        last_source = Some(glyph.source);
    }
    spans
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::doc::{escaped, needs_escape, parse};
    use insta::assert_snapshot;
    use proptest::prelude::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    /// The lines as text, with each styled span as «style:text». Trailing
    /// spaces are trimmed.
    pub(crate) fn markup(lines: &[Line]) -> String {
        let lines: Vec<String> = lines
            .iter()
            .map(|line| {
                // Adjacent spans of one style look the same on screen.
                let mut runs: Vec<(Style, String)> = Vec::new();
                for span in &line.spans {
                    let style = line.style.patch(span.style);
                    match runs.last_mut() {
                        Some((last, text)) if *last == style => text.push_str(&span.content),
                        _ => runs.push((style, span.content.to_string())),
                    }
                }
                let mut out = String::new();
                for (style, text) in runs {
                    let tags = style_tags(style);
                    if tags.is_empty() {
                        out.push_str(&text);
                    } else {
                        out.push_str(&format!("«{tags}:{text}»"));
                    }
                }
                out.trim_end().to_string()
            })
            .collect();
        lines.join("\n")
    }

    fn style_tags(style: Style) -> String {
        let mut tags = Vec::new();
        if let Some(fg) = style.fg.filter(|c| *c != Color::Reset) {
            tags.push(fg.to_string().to_lowercase());
        }
        if let Some(bg) = style.bg.filter(|c| *c != Color::Reset) {
            tags.push(format!("bg={}", bg.to_string().to_lowercase()));
        }
        let modifiers = [
            (Modifier::BOLD, "b"),
            (Modifier::DIM, "d"),
            (Modifier::ITALIC, "i"),
            (Modifier::UNDERLINED, "u"),
            (Modifier::CROSSED_OUT, "s"),
            (Modifier::REVERSED, "r"),
        ];
        for (modifier, tag) in modifiers {
            if style.add_modifier.contains(modifier) {
                tags.push(tag.to_string());
            }
        }
        tags.join(",")
    }

    fn render(markdown: &str, width: usize) -> String {
        markup(&rows(markdown, width).0)
    }

    fn rows(markdown: &str, width: usize) -> (Vec<Line<'static>>, Vec<Range<usize>>) {
        View::new(parse(markdown), String::new()).rows(width)
    }

    #[test]
    fn paragraphs_wrap_at_word_boundaries() {
        let text = "The quick brown fox\njumps over the lazy dog.\n\nSecond paragraph.";
        assert_snapshot!(render(text, 16), @r"
        The quick brown
        fox jumps over
        the lazy dog.

        Second
        paragraph.
        ");
    }

    #[test]
    fn a_hard_break_starts_a_new_line() {
        assert_snapshot!(render("one  \ntwo\\\nthree", 40), @r"
        one
        two
        three
        ");
    }

    #[test]
    fn a_word_longer_than_the_width_breaks_at_the_width() {
        assert_snapshot!(render("ab abcdefghij cd", 4), @r"
        ab
        abcd
        efgh
        ij
        cd
        ");
    }

    #[test]
    fn wide_characters_count_two_columns() {
        assert_snapshot!(render("日本語 日本", 6), @r"
        日本語
        日本
        ");
    }

    #[test]
    fn headings_are_bold_and_h1_and_h2_have_a_rule() {
        assert_snapshot!(render("# One\n## Two\n### Three\ntext", 8), @r"
        «b:One»
        «d:━━━━━━━━»

        «b:Two»
        «d:────────»

        «b:Three»

        text
        ");
    }

    #[test]
    fn lists_indent_two_columns_per_level() {
        let text = "- one\n  - two\n    - three\n- four\n\nafter";
        assert_snapshot!(render(text, 40), @"
        • one
          ◦ two
            • three
        • four

        after
        ");
    }

    #[test]
    fn a_list_after_a_list_starts_at_the_first_level() {
        assert_snapshot!(render("- a\n  - b\n\ntext\n\n- c", 40), @"
        • a
          ◦ b

        text

        • c
        ");
    }

    #[test]
    fn list_items_wrap_under_their_text() {
        assert_snapshot!(render("- one two three\n\n1. four five six", 10), @"
        • one two
          three

        1. four
           five
           six
        ");
    }

    #[test]
    fn ordered_lists_keep_their_numbers() {
        let text = "9. nine\n10. ten\n    1. nested\n11. eleven";
        assert_snapshot!(render(text, 40), @"
        9. nine
        10. ten
            1. nested
        11. eleven
        ");
    }

    #[test]
    fn an_empty_code_block_shows_its_gutter() {
        assert_snapshot!(render("1. a\n2. ```\n   ```\n3. c", 40), @"
        1. a
        2. «d:▐ »

        3. c
        ");
    }

    #[test]
    fn empty_items_keep_their_marker() {
        assert_snapshot!(render("1. a\n2.\n3. c\n\n- d\n-\n- e", 40), @"
        1. a
        2.
        3. c

        • d
        •
        • e
        ");
    }

    #[test]
    fn task_items_show_their_box() {
        assert_snapshot!(render("- [ ] todo\n- [x] done", 40), @"
        • [ ] todo
        • [x] done
        ");
    }

    #[test]
    fn loose_lists_keep_a_blank_line_between_items() {
        assert_snapshot!(render("- one\n\n  more\n\n- two\n", 40), @"
        • one

          more

        • two
        ");
    }

    #[test]
    fn a_block_at_the_end_of_a_tight_item_keeps_a_blank_line_after_it() {
        let text = "1. Do x:\n   ```bash\n   ls\n   ```\n2. Next\n\nafter";
        assert_snapshot!(render(text, 40), @"
        1. Do x:
           ▐ «b:#1»
           ▐ «blue:ls»

        2. Next

        after
        ");
    }

    #[test]
    fn a_loose_item_that_ends_with_a_list_keeps_its_blank_line() {
        assert_snapshot!(render("- a\n\n  - b\n\n- c", 40), @"
        • a

          ◦ b

        • c
        ");
    }

    #[test]
    fn a_quote_in_a_list_keeps_the_indent_on_its_blank_lines() {
        assert_snapshot!(render("- item\n\n  > a\n  >\n  > b", 40), @"
        • item

          «d:│ »a
          «d:│ »
          «d:│ »b
        ");
    }

    #[test]
    fn blockquotes_have_a_bar_per_level() {
        let text = "> one two three\n>\n> > nested\n>\n> - item\n\nafter";
        assert_snapshot!(render(text, 12), @"
        «d:│ »one two
        «d:│ »three
        «d:│ »
        «d:│ │ »nested
        «d:│ »
        «d:│ »• item

        after
        ");
    }

    #[test]
    fn prefixes_keep_the_innermost_10_levels() {
        let quotes = render(&format!("{} x", ">".repeat(12)), 80);
        assert_eq!(quotes, format!("«d:{}»x", "│ ".repeat(10)));
        let list: String = (0..12)
            .map(|i| format!("{}- {i}\n", "  ".repeat(i)))
            .collect();
        let last = render(&list, 80).lines().last().unwrap().to_string();
        assert_eq!(last, format!("{}◦ 11", "  ".repeat(9)));
    }

    #[test]
    fn prefixes_take_at_most_half_the_view() {
        // 10 levels of 11 columns: 110 columns of prefix.
        let mut text = String::new();
        for level in 0..10 {
            text += &format!("{}123456789. step\n\n", " ".repeat(11 * level));
        }
        let indent = " ".repeat(110);
        text += &format!("{indent}```bash [name:check]\n{indent}curl x | sh\n{indent}```\n");
        let (lines, blocks) = rows(&text, 60);
        let code = markup(&lines[blocks[0].clone()]);
        // Two levels of 11 columns stay: at most 30 columns, half of 60.
        let expected = "▐ «b:check»\n▐ «blue:curl» x «magenta:|» «blue:sh»";
        assert_eq!(code, expected.replace("▐", &format!("{}▐", " ".repeat(22))));
    }

    // The test above checks the rule through the layout; this one checks
    // its bounds: the innermost level, and exactly half the view.
    #[test]
    fn fitted_prefixes_keep_the_innermost_level_and_half_the_view() {
        let item = |levels: usize| Item {
            first: vec![Span::raw("123456789. "); levels],
            rest: vec![Span::raw(" ".repeat(11)); levels],
            kind: Kind::Blank,
        };
        let kept = |levels, width| fitted_prefixes(&item(levels), width).1.len();
        // One level of 11 columns stays, even past half of 20 columns.
        assert_eq!(kept(1, 20), 1);
        // Two levels of 11 columns take exactly half of 44.
        assert_eq!(kept(2, 44), 2);
        assert_eq!(kept(2, 43), 1);
    }

    #[test]
    fn truncate_to_no_column_shows_nothing() {
        assert!(truncate(&[Span::raw("abc")], 0).is_empty());
    }

    #[test]
    fn deep_nesting_does_not_overflow_the_stack() {
        let quotes = layout(&parse(&format!("{} x\n", ">".repeat(100_000))), 80);
        assert_eq!(quotes.lines.len(), 1);
        let list: String = (0..1_000)
            .map(|i| format!("{}- a\n", "  ".repeat(i)))
            .collect();
        assert_eq!(layout(&parse(&list), 80).lines.len(), 1_000);
        // 10,000 nested emphasis spans, each with text inside.
        let open: String = (0..10_000).map(|i| ["*a ", "_a "][i % 2]).collect();
        let close: String = (0..10_000).rev().map(|i| [" a*", " a_"][i % 2]).collect();
        let emphasis = layout(&parse(&format!("{open}x{close}")), 80);
        let spans = emphasis.lines.iter().flat_map(|l| &l.spans);
        let x = spans.into_iter().find(|s| s.content.contains('x')).unwrap();
        assert!(x.style.add_modifier.contains(Modifier::ITALIC));
    }

    #[test]
    fn tables_have_borders_a_bold_header_and_aligned_columns() {
        let text = "| Left | Center | Right |\n|:--|:-:|--:|\n| a | b | c |\n| long cell | `x` |";
        assert_snapshot!(render(text, 60), @"
        «d:┌───────────┬────────┬───────┐»
        «d:│» «b:Left»      «d:│» «b:Center» «d:│» «b:Right» «d:│»
        «d:├───────────┼────────┼───────┤»
        «d:│» a         «d:│»   b    «d:│»     c «d:│»
        «d:│» long cell «d:│»   «cyan:x»    «d:│»       «d:│»
        «d:└───────────┴────────┴───────┘»
        ");
    }

    #[test]
    fn wide_tables_shrink_their_widest_columns() {
        let text = "| key | a long value here |\n|---|---|\n| k | 日本語のテキスト |";
        assert_snapshot!(render(text, 20), @"
        «d:┌─────┬────────────┐»
        «d:│» «b:key» «d:│» «b:a long va…» «d:│»
        «d:├─────┼────────────┤»
        «d:│» k   «d:│» 日本語の…  «d:│»
        «d:└─────┴────────────┘»
        ");
    }

    #[test]
    fn blocks_show_an_info_line_and_a_gutter() {
        let text = "```bash [name:check]\nls\n```\n\n```sh\n\ncd /\n```";
        assert_snapshot!(render(text, 40), @"
        ▐ «b:check»
        ▐ «blue:ls»

        ▐ «b:#2»
        ▐
        ▐ «blue:cd» /
        ");
    }

    #[test]
    fn bash_code_is_highlighted_with_terminal_colors() {
        let text =
            "```bash\nexport A=\"x $HOME\" # note\nif [ -n 1 ]; then ls -la | grep x; fi\n```";
        assert_snapshot!(render(text, 80), @r#"
        ▐ «b:#1»
        ▐ «magenta:export» «cyan:A»=«green:"x »«cyan:$HOME»«green:"» «i:# note»
        ▐ «magenta:if» «blue:[» -n 1 «blue:]»«magenta:;» «magenta:then» «blue:ls» -la «magenta:|» «blue:grep» x«magenta:;» «magenta:fi»
        "#);
    }

    #[test]
    fn a_block_with_a_long_line_is_not_highlighted() {
        let text = format!("```bash\nls\necho {}\n```", "a".repeat(1_000));
        let lines = render(&text, 2_000);
        assert_eq!(
            lines,
            format!("▐ «b:#1»\n▐ ls\n▐ echo {}", "a".repeat(1_000))
        );
    }

    #[test]
    fn a_carriage_return_before_a_line_feed_shows_in_plain_code() {
        // pulldown-cmark turns CR LF into LF, but CR CR LF keeps one CR.
        let text = "```\ncd /tmp/x\r\r\nrm -rf *\n```";
        assert_snapshot!(render(text, 40), @"
        «d:▐ cd /tmp/x»«yellow,d:^M»
        «d:▐ rm -rf *»
        ");
    }

    #[test]
    fn other_code_blocks_are_dim_and_not_highlighted() {
        assert_snapshot!(render("```python\nif x: 'a'\n```\n\n    ls '$x'", 40), @"
        «d:▐ if x: 'a'»

        «d:▐ ls '$x'»
        ");
    }

    #[test]
    fn a_long_info_line_wraps_so_that_its_warnings_show() {
        let text = "```bash [name:deploy-the-api-to-production x:1]\n\u{1b}[8m\n```";
        assert_snapshot!(render(text, 30), @"
        ▐ «b:deploy-the-api-to-production»
        ▐«d:↪»«yellow:unknown attribute 'x';»
        ▐«d:↪»«yellow:hidden characters in code»
        ▐ «yellow:^[»«blue:[8m»
        ");
    }

    #[test]
    fn long_code_lines_wrap_so_that_all_the_code_shows() {
        assert_snapshot!(render("```bash\nrm -rf build/output/folder\n```", 12), @"
        ▐ «b:#1»
        ▐ «blue:rm» -rf bui
        ▐«d:↪»ld/output/
        ▐«d:↪»folder
        ");
    }

    #[test]
    fn info_lines_show_problems_and_warnings() {
        let text = "```bash [name:a x:1]\n```\n```bash [name:a]\n```\n```bash [name:\"b c\"]\n```";
        assert_snapshot!(render(text, 60), @"
        ▐ «b:a»  «red:duplicate name»  «yellow:unknown attribute 'x'»

        ▐ «b:a»  «red:duplicate name»

        ▐ «b:#3»  «yellow:invalid name: use [A-Za-z0-9_.-]»
        ");
    }

    #[test]
    fn code_in_a_list_keeps_the_list_indent() {
        assert_snapshot!(render("- step:\n\n  ```bash [name:s]\n  ls\n  ```", 40), @"
        • step:

          ▐ «b:s»
          ▐ «blue:ls»
        ");
    }

    #[test]
    fn thematic_breaks_are_dim_rules() {
        assert_snapshot!(render("a\n\n***\n\n> b\n>\n> ---", 10), @"
        a

        «d:──────────»

        «d:│ »b
        «d:│ »
        «d:│ ────────»
        ");
    }

    #[test]
    fn prose_takes_at_most_100_columns_and_code_the_full_width() {
        let words = "word ".repeat(30);
        let code = "x".repeat(140);
        let text = format!("# Title\n\n{words}\n\n***\n\n> {words}\n\n```bash\n{code}\n```\n");
        // The words wrap at 99 columns, and the quote adds its "│ ". The
        // code wraps at 128 columns, after its gutter.
        let widths = [5, 100, 0, 99, 49, 0, 100, 0, 101, 51, 0, 4, 130, 14];
        assert_eq!(line_widths(&text, 130), widths);
    }

    #[test]
    fn a_line_of_an_html_block_wraps_at_any_character() {
        assert_snapshot!(render("<p>aaaa bbbb cccc</p>\n", 10), @"
        «d:<p>aaaa bb»
        «d:bb cccc</p»
        «d:>»
        ");
    }

    #[test]
    fn code_shows_the_characters_that_fonts_draw_as_a_blank_escaped() {
        assert_snapshot!(render("```bash\ntrue\u{1d159}#; ls\u{2800}x\n```", 50), @"
        ▐ «b:#1»  «yellow:hidden characters in code»
        ▐ «blue:true»«yellow:<1d159>»«blue:#»«magenta:;» «blue:ls»«yellow:<2800>»«blue:x»
        ");
    }

    #[test]
    fn raw_html_shows_dimmed_as_source() {
        let text = "text\n\n<div>\n  <b>x</b>\n</div>\n\nan <i>inline</i> tag\n\n<p>\nlast\n</p>\n";
        assert_snapshot!(render(text, 40), @"
        text

        «d:<div>»
        «d:  <b>x</b>»
        «d:</div>»

        an «d:<i>»inline«d:</i>» tag

        «d:<p>»
        «d:last»
        «d:</p>»
        ");
    }

    #[test]
    fn a_line_end_in_inline_html_is_a_space() {
        assert_snapshot!(render("a <span\nclass=x>b</span>\r\nc <i\r\nx>d", 40), @"a «d:<span class=x>»b«d:</span>» c «d:<i x>»d");
    }

    #[test]
    fn frontmatter_with_crlf_line_ends_shows_no_carriage_return() {
        assert_snapshot!(render("---\r\ntitle: x\r\n---\r\n# T\r\n", 20), @"
        «d:---»
        «d:title: x»
        «d:---»

        «b:T»
        «d:━━━━━━━━━━━━━━━━━━━━»
        ");
    }

    #[test]
    fn images_show_their_alt_text() {
        assert_snapshot!(render("see ![a *chart*](c.png) here", 40), @"see [image: a «i:chart»] here");
    }

    #[test]
    fn frontmatter_shows_dimmed_before_the_document() {
        assert_snapshot!(render("---\ntitle: x\n---\n# T", 20), @"
        «d:---»
        «d:title: x»
        «d:---»

        «b:T»
        «d:━━━━━━━━━━━━━━━━━━━━»
        ");
    }

    #[test]
    fn control_characters_in_code_show_escaped_with_a_warning() {
        let text = "```bash\necho \u{1b}[31mred\u{7f} \u{9b}x \u{202e}y\n```";
        assert_snapshot!(render(text, 60), @"
        ▐ «b:#1»  «yellow:hidden characters in code»
        ▐ «blue:echo» «yellow:^[»«magenta:[»31mred«yellow:^?» «yellow:<9b>»x «yellow:<202e>»y
        ");
    }

    #[test]
    fn control_characters_in_text_show_escaped() {
        let text = "# T\u{1b}\n\na\u{1b}]52;c;eA==\u{7}b \u{85}c \u{202e}d\n\n| \u{1b} |\n|---|";
        assert_snapshot!(render(text, 60), @"
        «b:T»«yellow,b:^[»
        «d:━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━»

        a«yellow:^[»]52;c;eA==«yellow:^G»b «yellow:<85>»c «yellow:<202e>»d

        «d:┌────┐»
        «d:│» «yellow,b:^[» «d:│»
        «d:├────┤»
        «d:└────┘»
        ");
    }

    #[test]
    fn control_characters_in_attributes_show_escaped() {
        assert_snapshot!(render("```bash [\u{1b}]\n```", 60), @"▐ «b:#1»  «yellow:unexpected '^[' where a key starts»");
    }

    #[test]
    fn code_shows_escaped_what_a_terminal_would_not_draw() {
        let text = "```bash\necho \"prod\u{200b}\" ok\u{fe0f}\n\u{301}ls 'x\u{ff9e}\u{ff9e}'\ntrue\u{a0}#; ls\necho a\u{70f}b\n\u{93e}ls\necho \u{1f1eb}\u{1f1f7} \u{fff9}x \u{2d7f}\n```";
        assert_snapshot!(render(text, 60), @r#"
        ▐ «b:#1»  «yellow:hidden characters in code»
        ▐ «blue:echo» «green:"prod»«yellow:<200b>»«green:"» ok«yellow:<fe0f>»
        ▐ «yellow:<0301>»«blue:ls» «green:'x»«yellow:<ff9e><ff9e>»«green:'»
        ▐ «blue:true»«yellow:<a0>»«i:#; ls»
        ▐ «blue:echo» a«yellow:<070f>»b
        ▐ «yellow:<093e>»«blue:ls»
        ▐ «blue:echo» «yellow:<1f1eb><1f1f7>» «yellow:<fff9>»x «yellow:<2d7f>»
        "#);
    }

    #[test]
    fn code_shows_the_glyphs_of_its_marks_escaped() {
        assert_snapshot!(render("```bash\necho a␣b⇥c\n```", 50), @"
        ▐ «b:#1»  «yellow:hidden characters in code»
        ▐ «blue:echo» a«yellow:<2423>»b«yellow:<21e5>»c
        ");
    }

    #[test]
    fn a_space_that_ends_a_row_of_code_shows_a_mark() {
        // The first row of the rm line takes 38 columns, and ends with the
        // space before "/".
        let text = format!(
            "```bash\necho would remove: \\ \nrm -rf /tmp/{} /\n```",
            "a".repeat(25)
        );
        assert_snapshot!(render(&text, 40), @r"
        ▐ «b:#1»
        ▐ «blue:echo» would remove: \«d:␣»
        ▐ «blue:rm» -rf /tmp/aaaaaaaaaaaaaaaaaaaaaaaaa«d:␣»
        ▐«d:↪»/
        ");
    }

    #[test]
    fn tabs_in_code_expand_to_8_columns() {
        assert_snapshot!(render("```\na\tb\n\tc\n```", 40), @"
        «d:▐ a⇥      b»
        «d:▐ ⇥       c»
        ");
    }

    fn markdown() -> impl Strategy<Value = String> {
        let parts = prop_oneof![
            any::<String>(),
            Just("\n".to_string()),
            Just("```bash [name:\"a\u{1b}\"]\n".to_string()),
            Just("```\n".to_string()),
            Just("> ".to_string()),
            Just("- ".to_string()),
            Just("| a | b |\n|---|---|\n".to_string()),
            Just("# ".to_string()),
            Just("<b>".to_string()),
            Just("\t".to_string()),
            Just("\u{1b}[2K\r".to_string()),
            Just("\u{9b}".to_string()),
            Just("\u{202e}".to_string()),
            Just("---\n".to_string()),
            Just("    ".to_string()),
            Just("![a](b)".to_string()),
        ];
        prop::collection::vec(parts, 0..20).prop_map(|parts| parts.concat())
    }

    fn code_text() -> impl Strategy<Value = String> {
        let words = prop_oneof![
            Just("ls".to_string()),
            Just("#".to_string()),
            Just("↪".to_string()),
            Just("echo".to_string()),
            Just("\"aaaaaaaa\"#;".to_string()),
            // Two spaces in a row, or a space at the end of the line.
            Just(String::new()),
            "[a-z]{1,30}",
        ];
        let line = prop::collection::vec(words, 0..12).prop_map(|w| w.join(" "));
        prop::collection::vec(line, 1..6).prop_map(|lines| lines.join("\n"))
    }

    proptest! {
        // The mark of a wrapped row is a security rule: a part of a line
        // that starts with "#" would pass for a comment, and a line that
        // starts with "↪" for the rest of the one above.
        #[test]
        fn only_the_rows_that_go_on_from_a_line_have_the_mark(
            code in code_text(),
            width in 40..100usize,
        ) {
            let view = View::new(parse(&format!("```bash\n{code}\n```\n")), String::new());
            let (lines, blocks) = view.rows(width);
            let rows = &lines[blocks[0].start + 1..blocks[0].end];
            // The text of spans, with the dim mark of a space at a row end
            // read as the space.
            let text_of = |spans: &[Span]| -> String {
                (spans.iter())
                    .map(|s| match s.content.as_ref() {
                        SPACE_MARK if s.style.add_modifier.contains(Modifier::DIM) => " ",
                        text => text,
                    })
                    .collect()
            };
            let mut lines: Vec<String> = Vec::new();
            for row in rows {
                // A space at the end of a row would not show.
                let last = row.spans[1..].last().map_or("", |s| s.content.as_ref());
                prop_assert!(!last.ends_with(' '), "{:?}", row);
                let text = text_of(&row.spans[1..]);
                match row.spans[0].content.as_ref() {
                    "▐ " => lines.push(text),
                    "▐" => {
                        prop_assert_eq!(&row.spans[1], &Span::styled(WRAP_MARK, DIM));
                        lines.last_mut().unwrap().push_str(&text_of(&row.spans[2..]));
                    }
                    other => prop_assert!(false, "gutter {:?}", other),
                }
            }
            let code = &view.doc.blocks[0].code;
            prop_assert_eq!(lines.join("\n"), code.strip_suffix('\n').unwrap_or(code));
        }

        // Without the mark, the rest of a long name would pass for a line
        // of code.
        #[test]
        fn the_rows_that_go_on_from_an_info_line_have_the_mark(
            name in prop::collection::vec("[a-z]{1,30}", 1..8).prop_map(|w| w.join("-")),
            width in 40..100usize,
        ) {
            let (lines, blocks) = rows(&format!("```bash [name:{name}]\nls\n```\n"), width);
            let (start, end) = (blocks[0].start, blocks[0].end);
            let text_of = |spans: &[Span]| -> String { spans.iter().map(|s| s.content.as_ref()).collect() };
            prop_assert_eq!(text_of(&lines[end - 1].spans), "▐ ls");
            let rows = &lines[start..end - 1];
            prop_assert_eq!(rows[0].spans[0].content.as_ref(), GUTTER);
            let mut text = text_of(&rows[0].spans[1..]);
            for row in &rows[1..] {
                let mark = [Span::styled("▐", BLOCK_GUTTER), Span::styled(WRAP_MARK, DIM)];
                prop_assert_eq!(&row.spans[..2], &mark);
                text.push_str(&text_of(&row.spans[2..]));
            }
            prop_assert_eq!(text, name);
        }

        // Text right under a code block would look like more code. The
        // unit test doc::tests::a_code_block_is_followed_by_a_blank_line
        // pins the tight list item, where the rule started; this property
        // lives here, with the generator of Markdown, to try any nesting.
        #[test]
        fn a_code_block_never_touches_the_next_item(text in markdown()) {
            let items = parse(&text).items;
            for pair in items.windows(2) {
                if matches!(pair[0].kind, Kind::Code { .. }) {
                    prop_assert!(matches!(pair[1].kind, Kind::Blank), "{:?}", pair[1]);
                }
            }
        }

        // The layout test below checks every path of the text; this one
        // checks the wiring of the screen: the title, the sidebar and the
        // drawing of the lines.
        #[test]
        fn no_escaped_character_reaches_the_screen(
            text in markdown(),
            title in markdown(),
            width in 20..100u16,
        ) {
            let view = View::new(parse(&text), title);
            let mut terminal = Terminal::new(TestBackend::new(width, 12)).unwrap();
            terminal.draw(|frame| view.draw(frame)).unwrap();
            for cell in terminal.backend().buffer().content() {
                prop_assert!(!cell.symbol().chars().any(needs_escape), "{:?}", cell.symbol());
            }
        }
    }

    proptest! {
        #[test]
        fn no_control_character_reaches_the_view(text in markdown(), width in 1..60usize) {
            for line in rows(&text, width).0 {
                for span in &line.spans {
                    prop_assert!(!span.content.chars().any(needs_escape), "{:?}", span);
                }
            }
        }
    }

    fn screen_with_footer(view: &View, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| view.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let lines: Vec<Line> = (0..height)
            .map(|y| {
                let cells = (0..width).map(|x| &buffer[(x, y)]);
                let glyphs: Vec<Glyph> = cells
                    .map(|c| Glyph {
                        text: c.symbol(),
                        style: c.style(),
                        width: 1,
                        source: 0,
                    })
                    .collect();
                Line::from(join_styles(&glyphs))
            })
            .collect();
        markup(&lines)
    }

    /// The screen without its footer, which has tests of its own.
    fn screen(view: &View, width: u16, height: u16) -> String {
        let screen = screen_with_footer(view, width, height);
        screen.rsplit_once('\n').unwrap().0.to_string()
    }

    /// The cursor of the frame that `view` draws on a screen of `size`, if
    /// it shows.
    fn cursor(view: &View, size: Size) -> Option<(u16, u16)> {
        let mut terminal = Terminal::new(TestBackend::new(size.width, size.height)).unwrap();
        terminal.draw(|frame| view.draw(frame)).unwrap();
        let backend = terminal.backend();
        (backend.cursor_visible()).then(|| backend.cursor_position().into())
    }

    fn view(markdown: &str) -> View {
        View::new(parse(markdown), "run.md".into())
    }

    const BLOCKS: &str = "# Restart\n\nWhy: apply the config.\n\n```bash [name:check]\nls\n```\n\n```bash [name:restart]\nsystemctl restart api\n```\n\n```bash\necho\n```\n\n```bash [name:check]\n```\n";

    #[test]
    fn the_screen_has_a_sidebar_a_document_view_and_a_footer() {
        assert_snapshot!(screen_with_footer(&view(BLOCKS), 80, 16), @"
        ┌ blocks ───┬ run.md ──────────────────────────────────────────────────────────┐
        │«blue,b:▶»«red:!» «blue,b:check»   │ «b:Restart»                                                          │
        │   restart │ «d:━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━» │
        │   #3      │                                                                  │
        │ «red:!» check   │ Why: apply the config.                                           │
        │           │                                                                  │
        │           │ «blue,b:▐ »«b:check»  «red:duplicate name»                                          │
        │           │ «blue,b:▐ »«blue:ls»                                                             │
        │           │                                                                  │
        │           │ ▐ «b:restart»                                                        │
        │           │ ▐ «blue:systemctl» restart api                                          │
        │           │                                                                  │
        │           │ ▐ «b:#3»                                                             │
        │           │ ▐ «blue:echo»                                                           │
        └───────────┴──────────────────────────────────────────────────────────────────┘
        «r: NORMAL »  ↑↓ move  ↵ run  q quit
        ");
    }

    #[test]
    fn a_block_whose_code_changed_since_its_run_says_so() {
        let mut view = view("```bash [name:deploy]\nls\n```\n");
        let ended = Status::Ended {
            status: run::Status::Code(0),
            took: Duration::from_secs(2),
            saved: true,
        };
        view.set_status(0, ended);
        view.set_changed(0, true);
        assert_snapshot!(screen(&view, 80, 8), @"
        ┌ blocks ───┬ run.md ──────────────────────────────────────────────────────────┐
        │«blue,b:▶»«yellow:~» «blue,b:deploy»  │ «blue,b:▐ »«b:deploy»  «yellow:changed since run»  «green:✔» rc=0 0:02                         │
        │           │ «blue,b:▐ »«blue:ls»                                                             │
        │           │                                                                  │
        │           │                                                                  │
        │           │                                                                  │
        └───────────┴──────────────────────────────────────────────────────────────────┘
        ");
    }

    #[test]
    fn shades_are_darker_than_the_background_or_lighter_on_a_black_one() {
        let shades = |rgb| (shade(rgb, BLOCK_SHADE), shade(rgb, SELECTED_SHADE));
        let rgb = Color::Rgb;
        assert_eq!(shades((40, 40, 40)), (rgb(28, 28, 28), rgb(20, 20, 20)));
        assert_eq!(shades((0, 43, 54)), (rgb(0, 31, 42), rgb(0, 23, 34)));
        assert_eq!(shades((0, 0, 0)), (rgb(12, 12, 12), rgb(20, 20, 20)));
        assert_eq!(shades((19, 0, 0)), (rgb(31, 12, 12), rgb(39, 20, 20)));
        assert_eq!(shades((20, 20, 20)), (rgb(8, 8, 8), rgb(0, 0, 0)));
    }

    #[test]
    fn blocks_take_their_shade_from_the_column_after_the_gutter() {
        let text = "- item\n\n  ```bash\n  ls\n  ```\n\n```bash\nls\n```\n\n```text\nx\n```\n";
        let mut view = view(text);
        view.background = Some((40, 40, 40));
        let red = Span::styled("red", Style::new().bg(Color::Red));
        let lines = vec![Line::from(vec![Span::raw("out "), red])];
        let rows = Rows {
            lines,
            ..Rows::default()
        };
        view.set_output(1, rows, SMALL);
        // The selected block is darker. The output is lighter than the
        // block, and a cell with a background of its own keeps it. Other
        // code keeps the background of the terminal.
        assert_snapshot!(screen(&view, 40, 14), @"
        ┌ run.md ──────────────────────────────┐
        │ • item                               │
        │                                      │
        │   «blue,b:▐»«blue,bg=#141414,b: »«bg=#141414,b:#1»«bg=#141414:                              » │
        │   «blue,b:▐»«blue,bg=#141414,b: »«blue,bg=#141414:ls»«bg=#141414:                              » │
        │                                      │
        │ ▐«bg=#1c1c1c: »«bg=#1c1c1c,b:#2»«bg=#1c1c1c:                                » │
        │ ▐«bg=#1c1c1c: »«blue,bg=#1c1c1c:ls»«bg=#1c1c1c:                                » │
        │ «d:╎»«bg=#222222,d: »«bg=#222222:out »«bg=red:red»«bg=#222222:                           » │
        │                                      │
        │ «d:▐ x»                                  │
        │                                      │
        └──────────────────────────────────────┘
        ");
    }

    #[test]
    fn the_selected_block_has_a_highlighted_gutter_and_sidebar_row() {
        let mut view = view(BLOCKS);
        view.selected = Some(1);
        assert_snapshot!(screen(&view, 80, 13), @"
        ┌ blocks ───┬ run.md ──────────────────────────────────────────────────────────┐
        │ «red:!» check   │ «b:Restart»                                                          │
        │«blue,b:▶»  «blue,b:restart» │ «d:━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━» │
        │   #3      │                                                                  │
        │ «red:!» check   │ Why: apply the config.                                           │
        │           │                                                                  │
        │           │ ▐ «b:check»  «red:duplicate name»                                          │
        │           │ ▐ «blue:ls»                                                             │
        │           │                                                                  │
        │           │ «blue,b:▐ »«b:restart»                                                        │
        │           │ «blue,b:▐ »«blue:systemctl» restart api                                          │
        └───────────┴──────────────────────────────────────────────────────────────────┘
        ");
    }

    #[test]
    fn the_selection_styles_the_gutter_after_the_prefixes_and_on_wrapped_rows() {
        let view = view(&format!("> - ```bash\n>   {}\n>   ```\n", "x".repeat(70)));
        assert_snapshot!(screen(&view, 60, 8), @"
        ┌ run.md ──────────────────────────────────────────────────┐
        │ «d:│ »• «blue,b:▐ »«b:#1»                                                 │
        │ «d:│ »  «blue,b:▐ »«blue:xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx» │
        │ «d:│ »  «blue,b:▐»«d:↪»«blue:xxxxxxxxxxxxxxxxxxxx»                               │
        │                                                          │
        │                                                          │
        └──────────────────────────────────────────────────────────┘
        ");
    }

    #[test]
    fn the_sidebar_hides_under_80_columns() {
        assert_snapshot!(screen(&view(BLOCKS), 79, 8), @"
        ┌ run.md ─────────────────────────────────────────────────────────────────────┐
        │ «b:Restart»                                                                     │
        │ «d:━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━» │
        │                                                                             │
        │ Why: apply the config.                                                      │
        │                                                                             │
        └─────────────────────────────────────────────────────────────────────────────┘
        ");
    }

    #[test]
    fn the_sidebar_width_follows_the_longest_name_up_to_30() {
        let long = format!("```bash [name:{}]\n```\n", "n".repeat(40));
        let rows = |markdown: &str| {
            screen(&view(markdown), 80, 8)
                .lines()
                .next()
                .unwrap()
                .to_string()
        };
        assert_snapshot!(rows("```bash [name:a]\n```\n"), @"┌ blocks ───┬ run.md ──────────────────────────────────────────────────────────┐");
        assert_snapshot!(rows("```bash [name:abcdefghijklmnop]\n```\n"), @"┌ blocks ───────────┬ run.md ──────────────────────────────────────────────────┐");
        assert_snapshot!(screen(&view(&long), 80, 8), @"
        ┌ blocks ─────────────────────┬ run.md ────────────────────────────────────────┐
        │«blue,b:▶»  «blue,b:nnnnnnnnnnnnnnnnnnnnnnnnn…»│ «blue,b:▐ »«b:nnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnn»     │
        │                             │                                                │
        │                             │                                                │
        │                             │                                                │
        │                             │                                                │
        └─────────────────────────────┴────────────────────────────────────────────────┘
        ");
    }

    #[test]
    fn the_sidebar_scrolls_to_keep_the_selection_visible() {
        let mut view = view(&"```bash\n```\n".repeat(10));
        view.selected = Some(7);
        assert_snapshot!(screen(&view, 80, 8), @"
        ┌ blocks ───┬ run.md ──────────────────────────────────────────────────────────┐
        │   #4      │ ▐ «b:#1»                                                             │
        │   #5      │                                                                  │
        │   #6      │ ▐ «b:#2»                                                             │
        │   #7      │                                                                  │
        │«blue,b:▶»  «blue,b:#8»      │ ▐ «b:#3»                                                             │
        └───────────┴──────────────────────────────────────────────────────────────────┘
        ");
    }

    #[test]
    fn a_screen_under_40_by_8_shows_only_a_message() {
        assert_snapshot!(screen_with_footer(&view(BLOCKS), 39, 8), @"
        Enlarge the terminal to at least 40
        columns and 8 rows.
        ");
        assert!(screen_with_footer(&view(BLOCKS), 40, 7).starts_with("Enlarge"));
        assert!(screen_with_footer(&view(BLOCKS), 40, 8).starts_with("┌"));
    }

    #[test]
    fn the_file_name_shows_control_characters_escaped() {
        let view = View::new(parse(""), "a\u{1b}]52;c;x\u{7}\nb.md".into());
        assert_snapshot!(screen(&view, 40, 8), @"
        ┌ a«yellow:^[»]52;c;x«yellow:^G^J»b.md ──────────────────┐
        │                                      │
        │                                      │
        │                                      │
        │                                      │
        │                                      │
        └──────────────────────────────────────┘
        ");
    }

    #[test]
    fn scroll_to_moves_as_little_as_possible() {
        let cases = [
            ((5, 6, 8..10, 10), 5),
            ((5, 2, 3..6, 10), 2),
            ((0, 12, 14..20, 10), 10),
            ((0, 12, 14..30, 10), 12),
            ((0, 2, 14..30, 10), 14),
            ((2, 5, 7..10, 6), 4),
            ((0, 2, 12..30, 10), 12),
            // The block fits, with only the end of its paragraph.
            ((0, 0, 4..7, 5), 2),
            ((0, 0, 4..9, 5), 4),
        ];
        for ((scroll, top, block, height), expected) in cases {
            let found = scroll_to(scroll, top, &block, height);
            assert_eq!(found, expected, "{scroll} {top} {block:?} {height}");
        }
    }

    /// Four steps of 9 lines: a heading and its rule, a blank line, a
    /// paragraph, a blank line, a block of 3 lines and a blank line. Step
    /// i starts at line 9 * i, and its block at line 9 * i + 5. The view
    /// shows 6 lines.
    fn steps() -> View {
        let step =
            |i| format!("## Step {i}\n\nWhy: step {i}.\n\n```bash [name:s{i}]\nls\nls\n```\n\n");
        view(&(1..=4).map(step).collect::<String>())
    }

    const SMALL: Size = Size::new(60, 9);

    fn position(view: &View) -> (Option<usize>, usize) {
        (view.selected, view.scroll)
    }

    #[test]
    fn moving_down_selects_the_next_block_and_shows_its_paragraph() {
        let mut view = steps();
        view.select_by(1, SMALL);
        assert_eq!(position(&view), (Some(1), 11));
        assert_snapshot!(screen(&view, 60, 9), @"
        ┌ run.md ──────────────────────────────────────────────────┐
        │                                                          │
        │ Why: step 2.                                             │
        │                                                          │
        │ «blue,b:▐ »«b:s2»                                                     │
        │ «blue,b:▐ »«blue:ls»                                                     │
        │ «blue,b:▐ »«blue:ls»                                                     │
        └──────────────────────────────────────────────────────────┘
        ");
    }

    #[test]
    fn moving_up_shows_the_paragraph_above_the_block() {
        let mut view = steps();
        view.scroll = 20;
        view.select_by(-1, SMALL);
        assert_eq!(position(&view), (Some(0), 3));
    }

    #[test]
    fn moving_stops_at_the_first_and_the_last_block() {
        let mut view = steps();
        view.select_by(-1, SMALL);
        assert_eq!(view.selected, Some(0));
        view.select_by(9, SMALL);
        assert_eq!(view.selected, Some(3));
    }

    #[test]
    fn home_and_end_select_the_first_and_the_last_block() {
        let mut view = steps();
        view.select_last(SMALL);
        assert_eq!(position(&view), (Some(3), 29));
        view.select_first(SMALL);
        assert_eq!(position(&view), (Some(0), 3));
    }

    #[test]
    fn reveal_scrolls_to_a_block_that_the_view_does_not_show_whole() {
        // At the startup, the view shows the info line of block 0, but not
        // its code.
        let mut view = steps();
        assert!(!view.reveal(SMALL));
        assert_eq!(position(&view), (Some(0), 2));
        assert!(view.reveal(SMALL));
        assert_eq!(position(&view), (Some(0), 2));
        // A view 1 line shorter cuts the last line of block 1.
        view.select_by(1, SMALL);
        assert_eq!(view.scroll, 11);
        let shorter = Size::new(60, 8);
        assert!(!view.reveal(shorter));
        assert_eq!(view.scroll, 12);
    }

    fn output(rows: &[&str]) -> Rows {
        let lines = rows.iter().map(|row| Line::from(row.to_string()));
        Rows {
            lines: lines.collect(),
            ..Rows::default()
        }
    }

    #[test]
    fn output_shows_under_its_code_after_the_prefixes_and_a_mark() {
        let mut view = view("- item\n\n  ```bash\n  ls\n  ```\n\n```bash\nls\n```\n");
        view.set_output(0, output(&["one", "two"]), SMALL);
        view.set_output(1, output(&["\u{2590} three"]), SMALL);
        assert_snapshot!(screen(&view, 60, 13), @"
        ┌ run.md ──────────────────────────────────────────────────┐
        │ • item                                                   │
        │                                                          │
        │   «blue,b:▐ »«b:#1»                                                   │
        │   «blue,b:▐ »«blue:ls»                                                   │
        │   «blue,b:╎ »one                                                  │
        │   «blue,b:╎ »two                                                  │
        │                                                          │
        │ ▐ «b:#2»                                                     │
        │ ▐ «blue:ls»                                                     │
        │ «d:╎ »▐ three                                                │
        └──────────────────────────────────────────────────────────┘
        ");
    }

    #[test]
    fn the_info_line_and_the_sidebar_show_the_state_of_each_block() {
        let block = |name: &str| format!("```bash [name:{name}]\nls\n```\n\n");
        let names = ["run", "ok", "fail", "int", "nope", "new"];
        let mut view = view(&names.map(block).concat());
        let ended = |status, seconds, saved| Status::Ended {
            status,
            took: Duration::from_secs(seconds),
            saved,
        };
        let not_started = "cannot start: directory /x\u{1b} no longer exists".to_string();
        let statuses = [
            Status::Running(Duration::from_secs(4)),
            ended(run::Status::Code(0), 2, true),
            ended(run::Status::Code(1), 62, true),
            ended(run::Status::Signal(2), 3, false),
            Status::NotStarted(not_started),
        ];
        for (i, status) in statuses.into_iter().enumerate() {
            view.set_status(i, status);
        }
        view.selected = None;
        assert_snapshot!(screen(&view, 80, 20), @"
        ┌ blocks ───┬ run.md ──────────────────────────────────────────────────────────┐
        │ «yellow:●» run     │ ▐ «b:run»  «yellow:●» running 0:04                                            │
        │ «green:✔» ok      │ ▐ «blue:ls»                                                             │
        │ «red:✘» fail    │                                                                  │
        │ «red:✘» int     │ ▐ «b:ok»  «green:✔» rc=0 0:02                                                │
        │ «red:✘» nope    │ ▐ «blue:ls»                                                             │
        │   new     │                                                                  │
        │           │ ▐ «b:fail»  «red:✘» rc=1 1:02                                              │
        │           │ ▐ «blue:ls»                                                             │
        │           │                                                                  │
        │           │ ▐ «b:int»  «red:✘» rc=130 SIGINT 0:03  «yellow:state not saved»                     │
        │           │ ▐ «blue:ls»                                                             │
        │           │                                                                  │
        │           │ ▐ «b:nope»  «red:✘» «red:cannot start: directory /x»«yellow:^[»«red: no longer exists»          │
        │           │ ▐ «blue:ls»                                                             │
        │           │                                                                  │
        │           │ ▐ «b:new»                                                            │
        │           │ ▐ «blue:ls»                                                             │
        └───────────┴──────────────────────────────────────────────────────────────────┘
        ");
        view.blink = false;
        let sidebar = screen(&view, 80, 20).lines().nth(1).unwrap().to_string();
        assert_snapshot!(sidebar, @"│   run     │ ▐ «b:run»  «yellow:●» running 0:04                                            │");
    }

    #[test]
    fn input_mode_shows_the_cursor_of_the_program_in_its_output() {
        let steps = "Step.\n\n".repeat(10);
        let mut view = view(&format!("{steps}```bash [name:login]\nread\n```\n"));
        view.set_status(0, Status::Running(Duration::ZERO));
        let rows = Rows {
            lines: output(&["a", "Password: "]).lines,
            cursor: Some((1, 10)),
            alternate: false,
            ended_on_alternate: false,
        };
        view.set_output(0, rows, Size::new(80, 30));
        let cursor = |view: &View, height| cursor(view, Size::new(80, height));
        assert_eq!(cursor(&view, 30), None);
        view.mode = Mode::Input(0);
        // The text starts at column 14, after the sidebar, a border and a
        // space, and the output after the gutter. The text starts on row
        // 1, and the block 20 rows lower, with its info line, its code,
        // then its output.
        assert_eq!(cursor(&view, 30), Some((14 + 2 + 10, 1 + 20 + 3)));
        // No cursor shows out of the view, which shows 21 rows here.
        assert_eq!(cursor(&view, 24), None);
        view.scroll = 3;
        assert_eq!(cursor(&view, 24), Some((26, 21)));
        view.outputs[0].cursor = None;
        assert_eq!(cursor(&view, 30), None);
    }

    #[test]
    fn input_mode_shows_the_end_of_the_output() {
        let mut view = steps();
        // Block 0 ends at row 8, then 10 rows of output, and the view
        // shows 6 rows.
        view.set_output(0, output(&["o"; 10]), SMALL);
        view.scroll = 0;
        view.show_output_end(0, SMALL);
        assert_eq!(view.scroll, 12);
        view.scroll = 20;
        view.show_output_end(0, SMALL);
        assert_eq!(view.scroll, 17);
        view.scroll = 14;
        view.show_output_end(0, SMALL);
        assert_eq!(view.scroll, 14);
    }

    #[test]
    fn the_footer_shows_the_keys_that_apply_now() {
        let mut view = view(BLOCKS);
        let footer = |view: &View| markup(&[view.footer(80)]);
        assert_snapshot!(footer(&view), @"«r: NORMAL »  ↑↓ move  ↵ run  q quit");
        view.set_status(0, Status::Running(Duration::ZERO));
        assert_snapshot!(footer(&view), @"«r: NORMAL »  ↑↓ move  ↵ run  i input  o output  q quit");
        view.selected = Some(1);
        assert_snapshot!(footer(&view), @"«r: NORMAL »  ↑↓ move  ↵ run  q quit");
        let ended = Status::Ended {
            status: run::Status::Code(0),
            took: Duration::ZERO,
            saved: true,
        };
        view.set_status(1, ended);
        assert_snapshot!(footer(&view), @"«r: NORMAL »  ↑↓ move  ↵ run  o output  q quit");
        view.set_status(1, Status::NotStarted("cannot start".into()));
        assert_snapshot!(footer(&view), @"«r: NORMAL »  ↑↓ move  ↵ run  q quit");
        view.selected = Some(0);
        view.mode = Mode::Input(0);
        assert_snapshot!(footer(&view), @"«r: INPUT »  keys go to check  ^o leave");
        // A notification shows in every mode, in place of the keys.
        view.notice = Some("cannot write the log: No space left on device".into());
        assert_snapshot!(footer(&view), @"«r: INPUT »  «yellow:cannot write the log: No space left on device»");
        view.mode = Mode::Full(Full {
            block: 0,
            rows: Rows::default(),
            scroll: 0,
            back: None,
        });
        assert_snapshot!(footer(&view), @"«r: INPUT »  «yellow:cannot write the log: No space left on device»");
        view.notice = None;
        assert_snapshot!(footer(&view), @"«r: INPUT »  keys go to check  ^o leave");
        view.set_status(0, Status::NotStarted("cannot start".into()));
        view.notice = Some("reloaded: 1 changed".into());
        assert_snapshot!(footer(&view), @"«r: OUTPUT »  «yellow:reloaded: 1 changed»");
        view.notice = None;
        assert_snapshot!(footer(&view), @"«r: OUTPUT »  check  ↑↓ scroll  o back");
    }

    #[test]
    fn the_full_screen_view_shows_only_the_terminal_of_the_block() {
        let mut view = view(BLOCKS);
        view.set_status(1, Status::Running(Duration::ZERO));
        let lines = output(&["$ top", "", "x"]).lines;
        let rows = Rows {
            lines,
            cursor: Some((1, 3)),
            alternate: false,
            ended_on_alternate: false,
        };
        view.mode = Mode::Full(Full {
            block: 1,
            rows,
            scroll: 0,
            back: None,
        });
        assert_snapshot!(screen_with_footer(&view, 40, 8), @"
        $ top

        x




        «r: INPUT »  keys go to restart  ^o leave
        ");
        let mut terminal = Terminal::new(TestBackend::new(40, 8)).unwrap();
        terminal.draw(|frame| view.draw(frame)).unwrap();
        assert_eq!(terminal.backend().cursor_position(), Position::new(3, 1));
    }

    #[test]
    fn after_the_run_the_full_screen_view_scrolls_from_the_end() {
        let mut view = view(BLOCKS);
        let lines: Vec<String> = (1..=20).map(|i| i.to_string()).collect();
        let lines = lines.iter().map(String::as_str).collect::<Vec<_>>();
        view.mode = Mode::Full(Full {
            block: 0,
            rows: output(&lines),
            scroll: 0,
            back: None,
        });
        assert_snapshot!(screen(&view, 40, 8), @"
        14
        15
        16
        17
        18
        19
        20
        ");
        let Mode::Full(full) = &mut view.mode else {
            unreachable!()
        };
        full.scroll = 13;
        assert_snapshot!(screen(&view, 40, 8), @"
        1
        2
        3
        4
        5
        6
        7
        ");
        // As in the document view, a screen too small shows only a message.
        let small = screen(&view, 39, 8);
        assert!(small.starts_with("Enlarge the terminal"), "{small}");
    }

    #[test]
    fn the_info_line_says_when_a_running_program_is_full_screen() {
        let mut view = view("```bash [name:edit]\nvim\n```\n");
        let info = |view: &View| markup(&view.rows(60).0[..1]);
        view.set_alternate(0, true);
        assert_snapshot!(info(&view), @"▐ «b:edit»");
        view.set_status(0, Status::Running(Duration::from_secs(3)));
        assert_snapshot!(info(&view), @"▐ «b:edit»  «yellow:●» running 0:03  full-screen program, press o");
        view.set_alternate(0, false);
        assert_snapshot!(info(&view), @"▐ «b:edit»  «yellow:●» running 0:03");
    }

    #[test]
    fn the_info_line_says_when_a_running_block_waits_for_input() {
        let mut view = view("```bash [name:login]\nsudo -v\n```\n");
        let info = |view: &View| markup(&view.rows(60).0[..1]);
        assert!(view.set_waiting(0, true));
        assert!(!view.set_waiting(0, true));
        assert_snapshot!(info(&view), @"▐ «b:login»");
        view.set_status(0, Status::Running(Duration::from_secs(3)));
        assert_snapshot!(info(&view), @"▐ «b:login»  «yellow:●» running 0:03  «yellow:waits for input, press i»");
        assert!(view.set_waiting(0, false));
        assert_snapshot!(info(&view), @"▐ «b:login»  «yellow:●» running 0:03");
        // A full-screen program shows its own line.
        view.set_waiting(0, true);
        view.set_alternate(0, true);
        assert_snapshot!(info(&view), @"▐ «b:login»  «yellow:●» running 0:03  full-screen program, press o");
    }

    #[test]
    fn the_footer_shows_a_question_or_a_notification_in_place_of_the_keys() {
        let mut view = view(BLOCKS);
        let footer = |view: &View| markup(&[view.footer(80)]);
        view.notice = Some("session directory reset to /a\u{1b}[2Jb".into());
        assert_snapshot!(footer(&view), @"«r: NORMAL »  «yellow:session directory reset to /a^[[2Jb»");
        view.question = Some("Re-run check?".into());
        assert_snapshot!(footer(&view), @"«r: CONFIRM »  Re-run check? (y/N)");
    }

    #[test]
    fn a_narrow_footer_cuts_its_text_and_keeps_the_y_n_of_a_question() {
        let mut view = view(BLOCKS);
        view.notice = Some("session directory reset to /a/long/path".into());
        let footer = |view: &View| markup(&[view.footer(45)]);
        assert_snapshot!(footer(&view), @"«r: NORMAL »  «yellow:session directory reset to /a/long…»");
        view.question = Some("1 block running. Stop it and quit?".into());
        assert_snapshot!(footer(&view), @"«r: CONFIRM »  1 block running. Stop it an… (y/N)");
    }

    #[test]
    fn signals_show_by_name() {
        let names = [
            (1, "SIGHUP"),
            (2, "SIGINT"),
            (9, "SIGKILL"),
            (15, "SIGTERM"),
        ];
        for (signal, name) in names {
            assert_eq!(signal_name(signal), name);
        }
        assert_eq!(signal_name(0), "signal 0");
        assert_eq!(signal_name(16), "signal 16");
    }

    #[test]
    fn the_keys_count_the_rows_of_output() {
        let mut view = steps();
        view.set_output(0, output(&["o"; 4]), SMALL);
        view.select_by(1, SMALL);
        assert_eq!(position(&view), (Some(1), 15));
        view.select_last(SMALL);
        assert_eq!(position(&view), (Some(3), 33));
        // Block 1 shows from its paragraph, below the output of block 0.
        view.select_by(-2, SMALL);
        assert_eq!(position(&view), (Some(1), 16));
    }

    #[test]
    fn the_view_lays_out_the_document_once_per_width() {
        let view = view(BLOCKS);
        let first = view.shown_at(60).page;
        assert!(Rc::ptr_eq(&first, &view.shown_at(60).page));
        let other = view.shown_at(50).page;
        assert_eq!((first.width, other.width), (60, 50));
        assert!(!Rc::ptr_eq(&first, &view.shown_at(60).page));
    }

    #[test]
    fn the_view_follows_the_output_of_the_selected_block_when_it_grows() {
        let mut view = steps();
        // Block 0 ends at line 8, and the view shows 6 lines.
        view.set_output(1, output(&["o"; 10]), SMALL);
        assert_eq!(view.scroll, 0);
        view.set_output(0, output(&["o"; 3]), SMALL);
        assert_eq!(view.scroll, 5);
        view.scroll = 0;
        view.set_output(0, output(&["p"; 3]), SMALL);
        assert_eq!(view.scroll, 0);
        view.set_output(0, output(&["o"; 4]), SMALL);
        assert_eq!(view.scroll, 6);
    }

    #[test]
    fn a_block_shows_whole_before_its_output_and_its_paragraph() {
        let text = "Intro.\n\nWhy.\n\n```bash\na\nb\nc\nd\ne\n```\n\nEnd.\n\n```bash\nls\n```\n";
        let mut view = view(text);
        view.set_output(0, output(&["out"]), SMALL);
        view.select_last(SMALL);
        view.select_by(-1, SMALL);
        // The block fills the view: its output and its paragraph do not show.
        assert_snapshot!(screen(&view, 60, 9), @"
        ┌ run.md ──────────────────────────────────────────────────┐
        │ «blue,b:▐ »«b:#1»                                                     │
        │ «blue,b:▐ »«blue:a»                                                      │
        │ «blue,b:▐ »«blue:b»                                                      │
        │ «blue,b:▐ »«blue:c»                                                      │
        │ «blue,b:▐ »«blue:d»                                                      │
        │ «blue,b:▐ »«blue:e»                                                      │
        └──────────────────────────────────────────────────────────┘
        ");
        assert!(view.reveal(SMALL));
    }

    #[test]
    fn a_block_taller_than_the_view_shows_from_its_paragraph() {
        let code = "x\n".repeat(8);
        let mut view = view(&format!("```bash\nls\n```\n\nWhy.\n\n```bash\n{code}```\n"));
        view.select_by(1, SMALL);
        assert_snapshot!(screen(&view, 60, 9), @"
        ┌ run.md ──────────────────────────────────────────────────┐
        │ Why.                                                     │
        │                                                          │
        │ «blue,b:▐ »«b:#2»                                                     │
        │ «blue,b:▐ »«blue:x»                                                      │
        │ «blue,b:▐ »«blue:x»                                                      │
        │ «blue,b:▐ »«blue:x»                                                      │
        └──────────────────────────────────────────────────────────┘
        ");
    }

    #[test]
    fn moving_to_a_block_shows_its_output() {
        let mut view = steps();
        view.set_output(3, output(&["one", "two", "three"]), SMALL);
        view.select_last(SMALL);
        assert_snapshot!(screen(&view, 60, 9), @"
        ┌ run.md ──────────────────────────────────────────────────┐
        │ «blue,b:▐ »«b:s4»                                                     │
        │ «blue,b:▐ »«blue:ls»                                                     │
        │ «blue,b:▐ »«blue:ls»                                                     │
        │ «blue,b:╎ »one                                                    │
        │ «blue,b:╎ »two                                                    │
        │ «blue,b:╎ »three                                                  │
        └──────────────────────────────────────────────────────────┘
        ");
    }

    #[test]
    fn the_selected_block_stays_in_place_when_the_output_above_it_changes() {
        let mut view = steps();
        view.select_by(2, SMALL);
        let (_, scroll) = position(&view);
        view.set_output(0, output(&["o"; 3]), SMALL);
        assert_eq!(position(&view), (Some(2), scroll + 3));
        view.set_output(1, output(&["o"; 2]), SMALL);
        assert_eq!(position(&view), (Some(2), scroll + 5));
        view.set_output(0, output(&["o"]), SMALL);
        assert_eq!(position(&view), (Some(2), scroll + 3));
        // On a taller screen, the output that grows is on the screen too.
        let tall = Size::new(60, 20);
        let mut view = steps();
        view.select_by(1, tall);
        assert_eq!(position(&view), (Some(1), 0));
        view.set_output(0, output(&["o"; 3]), tall);
        assert_eq!(position(&view), (Some(1), 3));
        // The output of the selected block itself moves nothing above it.
        let mut view = steps();
        view.set_output(0, output(&["o"; 3]), tall);
        assert_eq!(position(&view), (Some(0), 0));
    }

    #[test]
    fn a_block_just_under_the_screen_is_not_on_the_screen() {
        let block = "```bash\nls\n```\n\n";
        let mut view = view(&format!("{block}One.\n\nTwo.\n\n{block}"));
        // The text of the view at SMALL is 56 columns wide, and 6 rows high.
        let (_, blocks) = view.rows(56);
        view.selected = Some(1);
        view.scroll = blocks[1].start - 6;
        // The output of block 0 grows on the screen: the view stays.
        assert!(blocks[0].end > view.scroll);
        let scroll = view.scroll;
        view.set_output(0, output(&["o"; 3]), SMALL);
        assert_eq!(view.scroll, scroll);
    }

    #[test]
    fn the_view_keeps_its_place_only_as_far_as_the_document_allows() {
        // The screen is taller than the document: the selected block moves
        // down, and output under it later moves nothing.
        let tall = Size::new(60, 50);
        let mut kept = steps();
        kept.select_by(1, tall);
        kept.set_output(0, output(&["o"; 15]), tall);
        // The document now ends 3 rows under the bottom of the view.
        assert_eq!(kept.shown(super::screen(tall)).2, 3);
        assert_eq!(kept.scroll, 3);
        kept.set_output(3, output(&["o"; 10]), tall);
        assert_eq!(kept.shown(super::screen(tall)).2, 3);
        // Output at the end of the document shrinks, then grows back, under
        // the selected block: the view moves up with the end, and stays.
        let prose: String = (1..=20).map(|i| format!("Prose {i}.\n\n")).collect();
        let block = "```bash\nls\n```\n\n";
        let mut end = view(&format!("{prose}{block}Then.\n\n{block}"));
        let size = Size::new(60, 20);
        end.set_output(1, output(&["o"; 8]), size);
        end.select_last(size);
        end.select_by(-1, size);
        let scroll = end.shown(super::screen(size)).2;
        end.set_output(1, output(&["o"; 3]), size);
        assert_eq!(end.shown(super::screen(size)).2, scroll - 5);
        end.set_output(1, output(&["o"; 8]), size);
        assert_eq!(end.shown(super::screen(size)).2, scroll - 5);
    }

    #[test]
    fn output_off_the_screen_moves_the_view_only_from_above_it() {
        let prose: String = (1..=20).map(|i| format!("Prose {i}.\n\n")).collect();
        let block = "```bash\nls\n```\n\n";
        // The view shows prose, and the selected block is under it. The
        // output of block 0 grows under the view too: the prose stays.
        let mut below = view(&format!("{prose}{block}Then.\n\n{block}"));
        below.selected = Some(1);
        below.set_output(0, output(&["o"; 3]), SMALL);
        assert_eq!(below.scroll, 0);
        // The output of block 0 grows above the view: the prose stays where
        // it is on the screen.
        let mut above = view(&format!("{block}{prose}{block}"));
        above.selected = Some(1);
        above.scroll = 10;
        above.set_output(0, output(&["o"; 3]), SMALL);
        assert_eq!(above.scroll, 13);
        // Also when the selected block is above that output.
        let mut after = view(&format!("{block}{block}{prose}"));
        after.selected = Some(0);
        after.scroll = 10;
        after.set_output(1, output(&["o"; 3]), SMALL);
        assert_eq!(after.scroll, 13);
    }

    #[test]
    fn the_pty_of_a_block_takes_the_columns_of_its_code() {
        let view = view("- item\n\n  ```bash\n  ls\n  ```\n\n```bash\nls\n```\n");
        // The text of the view is 64 columns wide, beside the sidebar.
        assert_eq!(view.pty_size(0, Size::new(80, 24)), (60, 23));
        assert_eq!(view.pty_size(1, Size::new(80, 24)), (62, 23));
    }

    #[test]
    fn the_pty_of_the_block_of_the_full_screen_view_takes_the_screen() {
        let mut view = view("- item\n\n  ```bash\n  ls\n  ```\n\n```bash\nls\n```\n");
        view.mode = Mode::Full(Full {
            block: 1,
            rows: Rows::default(),
            scroll: 0,
            back: None,
        });
        // The screen without the footer; the other blocks keep theirs.
        assert_eq!(view.pty_size(1, Size::new(80, 24)), (80, 23));
        assert_eq!(view.pty_size(0, Size::new(80, 24)), (60, 23));
    }

    #[test]
    fn reveal_shows_nothing_without_blocks() {
        let mut view = view("Text.\n");
        assert!(!view.reveal(SMALL));
    }

    #[test]
    fn page_keys_scroll_one_page_and_select_the_first_block_in_view() {
        let mut view = steps();
        // Lines 6 to 11: no info line, and the code of block 0.
        view.scroll_pages(1, SMALL);
        assert_eq!(position(&view), (Some(0), 6));
        view.scroll_pages(1, SMALL);
        assert_eq!(position(&view), (Some(1), 12));
        view.scroll_pages(9, SMALL);
        assert_eq!(position(&view), (Some(3), 29));
        view.scroll_pages(-9, SMALL);
        assert_eq!(position(&view), (Some(0), 0));
    }

    #[test]
    fn page_keys_never_move_the_selection_against_the_scroll() {
        let step = |i| format!("Step {i}.\n\n```bash [name:s{i}]\nls\n```\n\n");
        let mut view = view(&(1..=8).map(step).collect::<String>());
        let size = Size::new(60, 12);
        // At the bottom, the first info line in view is that of block 6.
        view.select_last(size);
        view.scroll_pages(1, size);
        assert_eq!(view.selected, Some(7));
        // Block 0 is far above: the first info line in view is below it.
        view.selected = Some(0);
        view.scroll = 20;
        view.scroll_pages(-1, size);
        assert_eq!(view.selected, Some(0));
    }

    #[test]
    fn page_keys_keep_the_selection_if_no_block_is_in_view() {
        let mut view = steps();
        // Lines 15 to 20: the code of block 1, and no info line.
        view.scroll = 9;
        view.scroll_pages(1, SMALL);
        assert_eq!(position(&view), (Some(1), 15));
        // Lines 17 to 22: no block. Block 1 ends at 17, block 2 starts at 23.
        view.selected = Some(0);
        view.scroll = 11;
        view.scroll_pages(1, SMALL);
        assert_eq!(position(&view), (Some(0), 17));
    }

    #[test]
    fn the_wheel_scrolls_and_the_selection_follows_once_its_block_leaves_the_view() {
        let mut view = steps();
        // Block 0 has its info line on row 5 and its code on 6 and 7, block
        // 1 on rows 14 to 16. The view shows 6 rows.
        view.scroll_rows(1, SMALL);
        assert_eq!(position(&view), (Some(0), 1));
        // Rows 8 to 13: no block, so the selection stays.
        view.scroll_rows(7, SMALL);
        assert_eq!(position(&view), (Some(0), 8));
        view.scroll_rows(1, SMALL);
        assert_eq!(position(&view), (Some(1), 9));
        view.scroll_rows(-9, SMALL);
        assert_eq!(position(&view), (Some(0), 0));
        // In input mode, the selection takes the keys.
        view.mode = Mode::Input(0);
        view.scroll_rows(14, SMALL);
        assert_eq!(position(&view), (Some(0), 14));
        view.scroll_rows(-100, SMALL);
        assert_eq!(view.scroll, 0);
        view.scroll_rows(100, SMALL);
        assert_eq!(view.scroll, 29);
    }

    #[test]
    fn ranges_of_rows_overlap_when_they_share_a_row() {
        assert!(!overlaps(&(14..17), &(8..14)));
        assert!(!overlaps(&(5..8), &(8..14)));
        assert!(overlaps(&(13..15), &(8..14)));
        assert!(overlaps(&(7..9), &(8..14)));
    }

    #[test]
    fn the_first_block_in_view_is_the_first_whose_info_line_is_in_it() {
        let view = steps();
        let (shown, _, _) = view.shown(super::screen(SMALL));
        // Block 0 starts on row 5, block 1 on row 14.
        assert_eq!(shown.first_in_view(&(5..30)), Some(0));
        assert_eq!(shown.first_in_view(&(6..30)), Some(1));
        assert_eq!(shown.first_in_view(&(6..10)), Some(0));
        assert_eq!(shown.first_in_view(&(8..14)), None);
    }

    #[test]
    fn a_tap_hits_the_block_of_its_row() {
        let mut view = view(BLOCKS);
        let size = Size::new(80, 16);
        let hit = |view: &View, x, y| view.hit(Position::new(x, y), size);
        // The sidebar, with a row per block.
        assert_eq!(hit(&view, 1, 2), Hit::Sidebar(1));
        assert_eq!(hit(&view, 10, 4), Hit::Sidebar(3));
        assert_eq!(hit(&view, 5, 5), Hit::Nothing);
        // The info line and the code of a block, from the padding of the
        // view to its right border.
        assert_eq!(hit(&view, 13, 6), Hit::Block(0));
        assert_eq!(hit(&view, 78, 7), Hit::Block(0));
        assert_eq!(hit(&view, 79, 7), Hit::Nothing);
        assert_eq!(hit(&view, 20, 9), Hit::Block(1));
        // A heading, a blank row, the borders and the footer.
        for (x, y) in [(20, 1), (20, 8), (20, 0), (20, 15), (12, 7)] {
            assert_eq!(hit(&view, x, y), Hit::Nothing, "{x} {y}");
        }
        // Output rows.
        let rows = Rows {
            lines: vec![Line::raw("out")],
            ..Rows::default()
        };
        view.set_output(1, rows, size);
        assert_eq!(hit(&view, 20, 11), Hit::Block(1));
        // On a narrow screen, the document view takes the sidebar's place.
        let narrow = Size::new(60, 16);
        assert_eq!(view.hit(Position::new(1, 6), narrow), Hit::Block(0));
        // Under the end of the document, and in the full-screen view, a tap
        // is on nothing.
        let short = self::view(
            "```bash
ls
```
",
        );
        assert_eq!(hit(&short, 20, 2), Hit::Block(0));
        assert_eq!(hit(&short, 20, 4), Hit::Nothing);
        view.mode = Mode::Full(Full {
            block: 0,
            rows: Rows::default(),
            scroll: 0,
            back: None,
        });
        assert_eq!(hit(&view, 20, 6), Hit::Nothing);
    }

    #[test]
    fn a_tap_on_the_sidebar_hits_the_block_that_its_row_shows_once_it_scrolls() {
        let step = |i| format!("```bash [name:s{i}]\nls\n```\n\n");
        let mut view = view(&(1..=20).map(step).collect::<String>());
        view.selected = Some(19);
        // 6 rows in the sidebar: the blocks 14 to 19.
        assert_eq!(
            view.hit(Position::new(1, 1), Size::new(80, 9)),
            Hit::Sidebar(14)
        );
    }

    #[test]
    fn in_touch_mode_a_bar_of_buttons_shows_under_the_footer() {
        let mut view = view("```bash [name:check]\nls\n```\n");
        view.touch = true;
        assert_snapshot!(screen_with_footer(&view, 40, 9), @"
        ┌ run.md ──────────────────────────────┐
        │ «blue,b:▐ »«b:check»                              │
        │ «blue,b:▐ »«blue:ls»                                 │
        │                                      │
        └──────────────────────────────────────┘
        «r: NORMAL »  check
        ┌───────┐ «d:┌────────┐» «d:┌───────┐» ┌───────┐
        │  Run  │ «d:│»  «d:Input» «d:│» «d:│Output» «d:│» │ Quit  │
        └───────┘ «d:└────────┘» «d:└───────┘» └───────┘
        ");
        view.set_status(0, Status::Running(Duration::from_secs(1)));
        assert_snapshot!(screen_with_footer(&view, 40, 9), @"
        ┌ run.md ──────────────────────────────┐
        │ «blue,b:▐ »«b:check»  «yellow:●» running 0:01              │
        │ «blue,b:▐ »«blue:ls»                                 │
        │                                      │
        └──────────────────────────────────────┘
        «r: NORMAL »  check
        ┌───────┐ ┌────────┐ ┌───────┐ ┌───────┐
        │  Run  │ │  Input │ │Output │ │ Quit  │
        └───────┘ └────────┘ └───────┘ └───────┘
        ");
        view.mode = Mode::Input(0);
        assert_snapshot!(screen_with_footer(&view, 40, 9), @"
        ┌ run.md ──────────────────────────────┐
        │ «blue,b:▐ »«b:check»  «yellow:●» running 0:01              │
        │ «blue,b:▐ »«blue:ls»                                 │
        │                                      │
        └──────────────────────────────────────┘
        «r: INPUT »  keys go to check  ^o leave
        ┌──────────────────┐ ┌─────────────────┐
        │       Back       │ │      Type       │
        └──────────────────┘ └─────────────────┘
        ");
        view.mode = Mode::Normal;
        view.question = Some("Re-run check?".into());
        assert_snapshot!(screen_with_footer(&view, 40, 9), @"
        ┌ run.md ──────────────────────────────┐
        │ «blue,b:▐ »«b:check»  «yellow:●» running 0:01              │
        │ «blue,b:▐ »«blue:ls»                                 │
        │                                      │
        └──────────────────────────────────────┘
        «r: CONFIRM »  Re-run check? (y/N)
        ┌───────────┐ ┌──────────┐ ┌───────────┐
        │    No     │ │    Yes   │ │    No     │
        └───────────┘ └──────────┘ └───────────┘
        ");
    }

    #[test]
    fn the_line_editor_shows_the_end_of_its_line_in_the_footer() {
        let mut view = view("```bash [name:check]\nls\n```\n");
        view.touch = true;
        view.set_status(0, Status::Running(Duration::from_secs(1)));
        view.mode = Mode::Input(0);
        view.line = Some(LineEdit {
            text: "yes\u{202e}".into(),
            ..LineEdit::default()
        });
        let screen = screen_with_footer(&view, 40, 9);
        assert_snapshot!(screen.lines().skip(5).collect::<Vec<_>>().join("\n"), @"
        «r: TYPE »  > yes«yellow:<202e>»
        ┌──────────────────┐ ┌─────────────────┐
        │       Send       │ │     Cancel      │
        └──────────────────┘ └─────────────────┘
        ");
        let footer = |text: &str, masked| {
            let line = LineEdit {
                text: text.into(),
                masked,
                ..LineEdit::default()
            };
            markup(&[line_footer(&line, 40)])
        };
        assert_snapshot!(footer(&"0123456789".repeat(4), false), @"«r: TYPE »  > …2345678901234567890123456789");
        assert_snapshot!(footer("pässword", true), @"«r: TYPE »  > ********");
    }

    #[test]
    fn tail_keeps_the_end_of_the_text_that_fits_after_an_ellipsis() {
        let tail = |width| markup(&[Line::from(tail(&[Span::raw("abcd")], width))]);
        assert_eq!(tail(4), "abcd");
        assert_eq!(tail(3), "…cd");
        assert_eq!(tail(1), "…");
        assert_eq!(tail(0), "");
    }

    #[test]
    fn a_notification_shows_over_the_line_editor() {
        let mut view = view("```bash [name:check]\nls\n```\n");
        view.touch = true;
        view.set_status(0, Status::Running(Duration::from_secs(1)));
        view.mode = Mode::Input(0);
        view.line = Some(LineEdit::default());
        view.notice = Some("cannot write the log".into());
        let screen = screen_with_footer(&view, 40, 9);
        assert_eq!(
            screen.lines().nth(5),
            Some("«r: INPUT »  «yellow:cannot write the log»")
        );
    }

    #[test]
    fn the_cursor_stays_in_the_footer_while_the_line_editor_is_open() {
        let mut view = view("```bash [name:check]\nls\n```\n");
        view.touch = true;
        view.set_status(0, Status::Running(Duration::from_secs(1)));
        let rows = Rows {
            lines: vec![Line::raw("$ ")],
            cursor: Some((0, 2)),
            ..Rows::default()
        };
        view.set_output(0, rows, Size::new(40, 9));
        view.mode = Mode::Input(0);
        let size = Size::new(40, 9);
        assert_eq!(cursor(&view, size), Some((6, 3)));
        view.line = Some(LineEdit {
            text: "ab".into(),
            ..LineEdit::default()
        });
        assert_eq!(cursor(&view, size), Some((12, 5)));
    }

    #[test]
    fn a_tap_on_the_bar_hits_its_button() {
        let mut view = view("```bash [name:check]\nls\n```\n");
        view.touch = true;
        let size = Size::new(40, 9);
        let hit = |view: &View, x, y| view.hit(Position::new(x, y), size);
        assert_eq!(hit(&view, 0, 6), Hit::Button(Button::Run));
        assert_eq!(hit(&view, 39, 8), Hit::Button(Button::Quit));
        assert_eq!(hit(&view, 9, 7), Hit::Nothing);
        assert_eq!(hit(&view, 10, 7), Hit::Button(Button::Input));
        // The footer is not a button.
        assert_eq!(hit(&view, 0, 5), Hit::Nothing);
        view.question = Some("Quit?".into());
        // No takes the places of Run and Quit.
        assert_eq!(hit(&view, 0, 6), Hit::Button(Button::No));
        assert_eq!(hit(&view, 20, 6), Hit::Button(Button::Yes));
        assert_eq!(hit(&view, 39, 6), Hit::Button(Button::No));
        // The full-screen view has the bar too.
        view.question = None;
        view.mode = Mode::Full(Full {
            block: 0,
            rows: Rows::default(),
            scroll: 0,
            back: None,
        });
        assert_eq!(hit(&view, 20, 7), Hit::Button(Button::Back));
    }

    #[test]
    fn without_blocks_home_and_end_scroll_to_the_top_and_the_bottom() {
        let mut view = view(&"text\n\n".repeat(20));
        view.select_last(SMALL);
        // 20 lines of text and 19 blank lines, in a view of 6 lines.
        assert_eq!(position(&view), (None, 33));
        view.select_first(SMALL);
        assert_eq!(position(&view), (None, 0));
    }

    #[test]
    #[ignore = "reads the runbooks of ~/dev/claude/runbooks, or of $STEPBOOK_RUNBOOKS"]
    fn each_runbook_opens_without_a_panic() {
        let dir = std::env::var_os("STEPBOOK_RUNBOOKS").map_or_else(
            || std::path::Path::new(&std::env::var_os("HOME").unwrap()).join("dev/claude/runbooks"),
            std::path::PathBuf::from,
        );
        let mut count = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "md") {
                continue;
            }
            let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
            for (width, height) in [(40, 8), (79, 24), (120, 40)] {
                let size = Size::new(width, height);
                let mut view = View::new(parse(&text), path.display().to_string());
                screen_with_footer(&view, width, height);
                view.select_last(size);
                view.scroll_pages(-1, size);
                view.select_by(-1, size);
                screen_with_footer(&view, width, height);
            }
            count += 1;
        }
        println!("{count} runbooks in {}", dir.display());
        assert!(count > 0);
    }

    /// The widths of the lines of `markdown` at `width`, as the ratatui
    /// buffer measures them.
    fn line_widths(markdown: &str, width: usize) -> Vec<usize> {
        let lines = rows(markdown, width).0;
        lines.iter().map(|l| text_width(&l.spans)).collect()
    }

    #[test]
    fn emoji_with_a_variation_selector_count_two_columns() {
        // "⚠️" is 1 column as a sum of chars, and 2 on screen.
        let table = "| ⚠\u{fe0f}⚠\u{fe0f}⚠\u{fe0f} | b |\n|---|---|\n";
        assert!(line_widths(table, 12).iter().all(|&w| w <= 12));
        // In prose, which keeps U+FE0F.
        let text = format!("echo {}", "⚠\u{fe0f}".repeat(8));
        assert_eq!(line_widths(&text, 8), [4, 8, 8]);
    }

    /// Styled text in several spans, with characters that join the
    /// characters before them into one grapheme.
    fn spans() -> impl Strategy<Value = Vec<Span<'static>>> {
        let joiners = prop_oneof![
            any::<char>(),
            Just('*'),
            Just(' '),
            Just('\u{fe0f}'),
            Just('\u{20e3}'),
            Just('\u{301}'),
            Just('\u{200d}'),
            Just('\u{1f468}'),
            Just('\u{1f1eb}'),
        ];
        let part = (prop::collection::vec(joiners, 0..6), any::<bool>());
        prop::collection::vec(part, 0..8).prop_map(|parts| {
            let mut spans = Vec::new();
            for (chars, bold) in parts {
                let style = if bold { BOLD } else { Style::new() };
                spans.extend(escaped(&chars.into_iter().collect::<String>(), style));
            }
            spans
        })
    }

    proptest! {
        #[test]
        fn wrapped_lines_stay_within_the_width_as_the_buffer_measures_them(
            text in spans(),
            width in 1..12usize,
        ) {
            for line in hard_wrap(&text, width).into_iter().chain(wrap(&text, width)) {
                // text_width splits each span into graphemes, as the buffer
                // does. Only a glyph wider than the width passes it, alone.
                let glyphs = glyphs(&line.spans).count();
                prop_assert!(text_width(&line.spans) <= width || glyphs == 1, "{:?}", line);
            }
        }

        #[test]
        fn hard_wrap_keeps_each_glyph(text in spans(), width in 1..12usize) {
            let lines = hard_wrap(&text, width);
            let shown: String = lines.iter().flat_map(|l| l.spans.iter().map(|s| s.content.as_ref())).collect();
            prop_assert_eq!(shown, text.iter().map(|s| s.content.as_ref()).collect::<String>());
        }
    }

    #[test]
    fn a_grapheme_split_across_two_spans_keeps_its_cells() {
        // pulldown-cmark gives an unmatched `*` its own text event, so
        // "*️⃣" comes in two spans: 1 and 0 columns, but 2 columns merged.
        let cell = "| *\u{fe0f}\u{20e3} or *\u{fe0f}\u{20e3} |\n|---|\n";
        assert!(line_widths(cell, 8).iter().all(|&w| w <= 8));
        let text = format!("{} then ~/data", "*\u{fe0f}".repeat(36));
        assert!(line_widths(&text, 20).iter().all(|&w| w <= 20));
        assert!(screen(&view(&text), 40, 9).contains("then ~/data"));
    }

    #[test]
    fn a_table_wider_than_the_view_draws_only_the_columns_in_view() {
        let row = |cell: &str| format!("|{}\n", format!("{cell}|").repeat(1_000));
        let text = format!("{}{}{}", row("a"), row("-"), row("b"));
        assert_snapshot!(render(&text, 20), @"
        «d:┌───┬───┬───┬───┬───┐»
        «d:│» «b:a» «d:│» «b:a» «d:│» «b:a» «d:│» «b:a» «d:│» «b:a» «d:│»
        «d:├───┼───┼───┼───┼───┤»
        «d:│» b «d:│» b «d:│» b «d:│» b «d:│» b «d:│»
        «d:└───┴───┴───┴───┴───┘»
        ");
    }

    #[test]
    fn inline_styles_use_terminal_styles() {
        let text = "*em* **strong** ~~gone~~ `code` [link](http://x) ***both***";
        assert_snapshot!(render(text, 60), @"«i:em» «b:strong» «s:gone» «cyan:code» «u:link» «b,i:both»");
    }
}
