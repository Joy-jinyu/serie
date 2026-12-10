//! Opening and closing the commit detail writes only the rows the panel covers.

use std::{
    cell::RefCell,
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    io::Write,
    rc::Rc,
};

use ratatui::{
    backend::{Backend, ClearType, CrosstermBackend, WindowSize},
    buffer::Cell,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::{Position, Size},
    Terminal,
};
use rstest::rstest;

use super::{
    clear_fullscreen,
    refs_list_tests::{with_app_using, Session, TestResult},
};
use crate::{
    event::AppEvent, protocol::ImageProtocol, ref_filter_tests::load,
    test_support::git::GitRepository,
};

const WIDTH: u16 = 80;
const HEIGHT: u16 = 30;
/// The view is 28 rows over the 2 status rows; the detail panel takes its last 20 rows.
const LIST_ROWS: u16 = 8;
const VIEW_ROWS: u16 = 28;

#[derive(Default, Clone)]
struct SharedBytes(Rc<RefCell<Vec<u8>>>);

impl Write for SharedBytes {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Records the bytes a real terminal of a fixed size receives.
struct RecordingBackend {
    output: SharedBytes,
    bytes: CrosstermBackend<SharedBytes>,
    cursor: Position,
}

impl RecordingBackend {
    fn new() -> Self {
        let output = SharedBytes::default();
        RecordingBackend {
            bytes: CrosstermBackend::new(output.clone()),
            output,
            cursor: Position::ORIGIN,
        }
    }

    fn take_output(&self) -> Vec<u8> {
        std::mem::take(&mut self.output.0.borrow_mut())
    }
}

impl Backend for RecordingBackend {
    type Error = std::io::Error;

    fn draw<'a, I>(&mut self, content: I) -> std::io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        self.bytes.draw(content)
    }

    fn hide_cursor(&mut self) -> std::io::Result<()> {
        self.bytes.hide_cursor()
    }

    fn show_cursor(&mut self) -> std::io::Result<()> {
        self.bytes.show_cursor()
    }

    fn get_cursor_position(&mut self) -> std::io::Result<Position> {
        Ok(self.cursor)
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> std::io::Result<()> {
        self.cursor = position.into();
        self.bytes.set_cursor_position(self.cursor)
    }

    fn clear(&mut self) -> std::io::Result<()> {
        self.bytes.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> std::io::Result<()> {
        self.bytes.clear_region(clear_type)
    }

    fn size(&self) -> std::io::Result<Size> {
        Ok(Size::new(WIDTH, HEIGHT))
    }

    fn window_size(&mut self) -> std::io::Result<WindowSize> {
        Ok(WindowSize {
            columns_rows: Size::new(WIDTH, HEIGHT),
            pixels: Size::default(),
        })
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Backend::flush(&mut self.bytes)
    }
}

/// What a terminal cell shows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shown {
    Text(char),
    /// A part of an image: the image's hash and the cell's offset in it.
    Image(u64, u16, u16),
}

/// An image a frame placed: its top-left cell and its size in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Placed {
    x: u16,
    y: u16,
    width: u16,
    height: u16,
}

/// A terminal showing images. An image covers `width` x `height` cells from the cursor. With
/// iTerm2 it replaces their text, and text written later replaces that part of the image. Kitty
/// draws images over the text, which stays and shows through, so only the text is kept for it.
struct Screen {
    cells: Vec<Vec<Shown>>,
    cursor: (u16, u16),
    saved: (u16, u16),
    images_replace_text: bool,
}

/// What one frame sent to the terminal.
#[derive(Debug, Default)]
struct FrameOutput {
    cleared_screen: bool,
    images: Vec<Placed>,
    /// Cells text was written to, in order.
    text: Vec<(u16, u16)>,
}

impl FrameOutput {
    fn image_rows(&self) -> Vec<u16> {
        self.images.iter().map(|image| image.y).collect()
    }

    /// Rows outside `rows` that got text, other than at the cell an image starts.
    fn text_rows_outside(&self, rows: std::ops::Range<u16>) -> Vec<u16> {
        let mut text_rows: Vec<u16> = self
            .text
            .iter()
            .filter(|(x, y)| {
                !rows.contains(y) && !self.images.iter().any(|i| (i.x, i.y) == (*x, *y))
            })
            .map(|&(_, y)| y)
            .collect();
        text_rows.dedup();
        text_rows
    }
}

fn hash(s: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

/// `key=value` from an image's parameters, separated by `;` or `,`.
fn param(params: &str, key: &str) -> u16 {
    params
        .split([';', ',', ':'])
        .find_map(|p| p.strip_prefix(key)?.strip_prefix('='))
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| panic!("no {key} in {params}"))
}

impl Screen {
    fn new(protocol: ImageProtocol) -> Self {
        Screen {
            cells: vec![vec![Shown::Text(' '); WIDTH as usize]; HEIGHT as usize],
            cursor: (0, 0),
            saved: (0, 0),
            images_replace_text: matches!(protocol, ImageProtocol::Iterm2 { .. }),
        }
    }

    fn place(&mut self, id: u64, width: u16, height: u16, out: &mut FrameOutput) {
        let (x, y) = self.cursor;
        let covered = if self.images_replace_text { height } else { 0 };
        for dy in 0..covered.min(HEIGHT - y) {
            for dx in 0..width.min(WIDTH - x) {
                self.cells[(y + dy) as usize][(x + dx) as usize] = Shown::Image(id, dx, dy);
            }
        }
        out.images.push(Placed {
            x,
            y,
            width,
            height,
        });
    }

    /// Applies the bytes of one frame.
    fn apply(&mut self, bytes: &[u8]) -> FrameOutput {
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        let mut out = FrameOutput::default();
        // A kitty image is sent in chunks; it is placed once its last chunk arrives.
        let mut kitty: Option<(String, u16, u16)> = None;
        let mut rest = text.as_str();
        while let Some(c) = rest.chars().next() {
            if c != '\x1b' {
                let (x, y) = self.cursor;
                if x < WIDTH && y < HEIGHT {
                    self.cells[y as usize][x as usize] = Shown::Text(c);
                    out.text.push((x, y));
                }
                self.cursor.0 += 1;
                rest = &rest[c.len_utf8()..];
                continue;
            }
            let seq = &rest[1..];
            if let Some(csi) = seq.strip_prefix('[') {
                let end = csi.find(|c: char| ('@'..='~').contains(&c)).unwrap();
                let params = &csi[..end];
                match &csi[end..=end] {
                    "H" => {
                        let (row, col) = params.split_once(';').unwrap_or(("1", "1"));
                        self.cursor = (
                            col.parse::<u16>().unwrap() - 1,
                            row.parse::<u16>().unwrap() - 1,
                        );
                    }
                    "C" => self.cursor.0 += params.parse::<u16>().unwrap_or(1),
                    "J" if params == "2" => {
                        self.cells = Screen::new(ImageProtocol::Kitty).cells;
                        out.cleared_screen = true;
                    }
                    _ => {}
                }
                rest = &csi[end + 1..];
            } else if let Some(osc) = seq.strip_prefix(']') {
                let end = osc.find('\x07').unwrap();
                let body = &osc[..end];
                if let Some(params) = body.strip_prefix("1337;File=") {
                    let (params, _) = params.split_once(':').unwrap();
                    let (width, height) = (param(params, "width"), param(params, "height"));
                    self.place(hash(body), width, height, &mut out);
                }
                rest = &osc[end + 1..];
            } else if let Some(apc) = seq.strip_prefix("_G") {
                let end = apc.find("\x1b\\").unwrap();
                let body = &apc[..end];
                let (params, payload) = body.split_once(';').unwrap_or((body, ""));
                if params.contains("a=T") {
                    kitty = Some((String::new(), param(params, "c"), param(params, "r")));
                }
                if let Some((data, width, height)) = kitty.as_mut() {
                    data.push_str(payload);
                    if params.contains("m=0") {
                        let (id, width, height) = (hash(data), *width, *height);
                        self.place(id, width, height, &mut out);
                        self.cursor.0 += width;
                        kitty = None;
                    }
                }
                rest = &apc[end + 2..];
            } else if let Some(after) = seq.strip_prefix('7') {
                self.saved = self.cursor;
                rest = after;
            } else if let Some(after) = seq.strip_prefix('8') {
                self.cursor = self.saved;
                rest = after;
            } else {
                panic!("unexpected escape {:?}", &seq[..seq.len().min(8)]);
            }
        }
        out
    }
}

fn build_linear_repository(path: &std::path::Path) {
    let git = GitRepository::new(path);
    git.init();
    for i in 0..60 {
        let date = format!("2024-{:02}-{:02}", i / 28 + 1, i % 28 + 1);
        git.commit(&format!("c{i}"), &date);
    }
}

fn press(s: &mut Session, code: KeyCode, modifiers: KeyModifiers) {
    let mut next = Some(AppEvent::Key(KeyEvent::new(code, modifiers)));
    while let Some(event) = next {
        assert!(s.app.handle_app_event(event).unwrap().is_none());
        next = s.ec.try_recv();
    }
}

/// Draws one frame like the app loop does and applies what it sent to `screen`.
fn frame(
    s: &mut Session,
    terminal: &mut Terminal<RecordingBackend>,
    screen: &mut Screen,
) -> FrameOutput {
    s.app.prepare_render(terminal).unwrap();
    s.app.draw(terminal).unwrap();
    screen.apply(&terminal.backend().take_output())
}

/// The screen a full redraw of the current state leaves.
fn fully_redrawn_screen(s: &mut Session, protocol: ImageProtocol) -> Vec<Vec<Shown>> {
    let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
    let mut screen = Screen::new(protocol);
    clear_fullscreen(&mut terminal).unwrap();
    frame(s, &mut terminal, &mut screen);
    screen.cells
}

/// The cells where `actual` differs from `expected`, as `(x, y, actual, expected)`.
fn differing_cells(
    actual: &[Vec<Shown>],
    expected: &[Vec<Shown>],
) -> Vec<(usize, usize, Shown, Shown)> {
    let mut cells = Vec::new();
    for (y, (a, e)) in actual.iter().zip(expected).enumerate() {
        for (x, (a, e)) in a.iter().zip(e).enumerate() {
            if a != e {
                cells.push((x, y, a.clone(), e.clone()));
            }
        }
    }
    cells
}

fn top_row_text(screen: &Screen) -> String {
    screen.cells[0]
        .iter()
        .filter_map(|cell| match cell {
            Shown::Text(c) => Some(*c),
            Shown::Image(..) => None,
        })
        .collect()
}

/// With iTerm2 the visible graph rows are one image; with kitty each row is an image.
fn expected_images(protocol: ImageProtocol, rows: std::ops::Range<u16>) -> Vec<(u16, u16)> {
    match protocol {
        ImageProtocol::Iterm2 { .. } => vec![(rows.start, rows.len() as u16)],
        _ => rows.map(|y| (y, 1)).collect(),
    }
}

fn image_rows_and_heights(out: &FrameOutput) -> Vec<(u16, u16)> {
    out.images.iter().map(|i| (i.y, i.height)).collect()
}

#[rstest]
fn closing_the_detail_sends_only_the_images_it_covered(
    #[values(ImageProtocol::Iterm2 { tmux: false }, ImageProtocol::Kitty)] protocol: ImageProtocol,
    #[values(false, true)] scrolled: bool,
) -> TestResult {
    let dir = tempfile::tempdir()?;
    build_linear_repository(dir.path());
    let repository = load(dir.path(), None)?;

    with_app_using(&repository, None, protocol, |s| {
        let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
        let mut screen = Screen::new(protocol);
        let first = frame(s, &mut terminal, &mut screen);
        assert_eq!(
            image_rows_and_heights(&first),
            expected_images(protocol, 0..VIEW_ROWS)
        );
        if scrolled {
            press(s, KeyCode::Char('f'), KeyModifiers::CONTROL);
            press(s, KeyCode::Char('H'), KeyModifiers::SHIFT);
            frame(s, &mut terminal, &mut screen);
        }
        let top_row = top_row_text(&screen);
        assert_eq!(top_row.contains("c59"), !scrolled, "{top_row}");

        press(s, KeyCode::Enter, KeyModifiers::NONE);
        let opened = frame(s, &mut terminal, &mut screen);
        assert!(!opened.cleared_screen);
        // The list rows keep their text. iTerm2 sends the shorter column again.
        assert_eq!(
            opened.text_rows_outside(LIST_ROWS..VIEW_ROWS),
            Vec::<u16>::new()
        );
        match protocol {
            ImageProtocol::Iterm2 { .. } => assert_eq!(
                image_rows_and_heights(&opened),
                expected_images(protocol, 0..LIST_ROWS)
            ),
            _ => assert_eq!(opened.image_rows(), Vec::<u16>::new()),
        }
        let expected = fully_redrawn_screen(s, protocol);
        assert_eq!(differing_cells(&screen.cells, &expected), vec![]);

        press(s, KeyCode::Esc, KeyModifiers::NONE);
        let closed = frame(s, &mut terminal, &mut screen);
        assert!(!closed.cleared_screen);
        assert_eq!(
            closed.text_rows_outside(LIST_ROWS..VIEW_ROWS),
            Vec::<u16>::new()
        );
        let expected = match protocol {
            ImageProtocol::Iterm2 { .. } => expected_images(protocol, 0..VIEW_ROWS),
            _ => expected_images(protocol, LIST_ROWS..VIEW_ROWS),
        };
        assert_eq!(image_rows_and_heights(&closed), expected);
        // Every image is whole and no panel text is left.
        let expected = fully_redrawn_screen(s, protocol);
        assert_eq!(differing_cells(&screen.cells, &expected), vec![]);
    });
    Ok(())
}
