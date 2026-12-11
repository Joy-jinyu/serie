//! Opening and closing the commit detail writes only the rows the panel covers.
//! The terminal model here is shared with the scrolling tests.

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

pub(super) const WIDTH: u16 = 80;
pub(super) const HEIGHT: u16 = 30;

thread_local! {
    /// The terminal height the backend reports; the model screen stays `HEIGHT` rows.
    pub(super) static TERM_HEIGHT: std::cell::Cell<u16> = const { std::cell::Cell::new(HEIGHT) };
    /// `(n, height)`: the `n`th size query from now reports `height`, and every later one too.
    pub(super) static RESIZE_AT: std::cell::Cell<Option<(u32, u16)>> = const { std::cell::Cell::new(None) };
}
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
pub(super) struct RecordingBackend {
    output: SharedBytes,
    bytes: CrosstermBackend<SharedBytes>,
    cursor: Position,
}

impl RecordingBackend {
    pub(super) fn new() -> Self {
        let output = SharedBytes::default();
        RecordingBackend {
            bytes: CrosstermBackend::new(output.clone()),
            output,
            cursor: Position::ORIGIN,
        }
    }

    pub(super) fn take_output(&self) -> Vec<u8> {
        std::mem::take(&mut self.output.0.borrow_mut())
    }
}

impl Write for RecordingBackend {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.bytes.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Write::flush(&mut self.bytes)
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
        if let Some((n, height)) = RESIZE_AT.get() {
            if n <= 1 {
                TERM_HEIGHT.set(height);
                RESIZE_AT.set(None);
            } else {
                RESIZE_AT.set(Some((n - 1, height)));
            }
        }
        Ok(Size::new(WIDTH, TERM_HEIGHT.get()))
    }

    fn window_size(&mut self) -> std::io::Result<WindowSize> {
        Ok(WindowSize {
            columns_rows: Size::new(WIDTH, TERM_HEIGHT.get()),
            pixels: Size::default(),
        })
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Backend::flush(&mut self.bytes)
    }
}

/// What a terminal cell shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Shown {
    Text(char),
    /// A part of an image: the hash of the pixels it shows. A fully transparent part shows the
    /// background, so it is a blank `Text(' ')`.
    Image(u64),
}

/// An image a frame placed: its top-left cell and its size in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Placed {
    pub(super) x: u16,
    pub(super) y: u16,
    pub(super) width: u16,
    pub(super) height: u16,
}

/// A terminal showing images. An image covers `width` x `height` cells from the cursor. With
/// iTerm2 it replaces their text, and text written later replaces that part of the image. Kitty
/// draws images over the text, which stays and shows through, so only the text is kept for it.
/// Scrolling a region moves image parts with the text, as iTerm2 does.
pub(super) struct Screen {
    pub(super) cells: Vec<Vec<Shown>>,
    cursor: (u16, u16),
    saved: (u16, u16),
    /// Scroll region rows `top..bottom`.
    pub(super) region: (u16, u16),
    images_replace_text: bool,
}

/// What one frame sent to the terminal.
#[derive(Debug, Default)]
pub(super) struct FrameOutput {
    pub(super) cleared_screen: bool,
    pub(super) images: Vec<Placed>,
    /// Cells text was written to, in order.
    pub(super) text: Vec<(u16, u16)>,
    /// Each scroll: the region rows and the lines, up when positive.
    pub(super) scrolls: Vec<(u16, u16, i32)>,
}

impl FrameOutput {
    fn image_rows(&self) -> Vec<u16> {
        self.images.iter().map(|image| image.y).collect()
    }

    /// Rows outside `rows` that got text, other than at the cell an image starts.
    pub(super) fn text_rows_outside(&self, rows: std::ops::Range<u16>) -> Vec<u16> {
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

fn hash(s: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

/// The parts of a base64 PNG that a `width` x `height` cell image shows, row by row.
fn image_parts(base64: &str, width: u16, height: u16) -> Vec<Vec<Shown>> {
    use base64::Engine;
    let png = base64::engine::general_purpose::STANDARD
        .decode(base64)
        .unwrap();
    let image = image::load_from_memory(&png).unwrap().to_rgba8();
    let (cell_w, cell_h) = (image.width() / width as u32, image.height() / height as u32);
    assert_eq!(
        (cell_w * width as u32, cell_h * height as u32),
        image.dimensions()
    );
    (0..height as u32)
        .map(|row| {
            (0..width as u32)
                .map(|col| {
                    let pixels: Vec<[u8; 4]> = (0..cell_h)
                        .flat_map(|y| (0..cell_w).map(move |x| (x, y)))
                        .map(|(x, y)| image.get_pixel(col * cell_w + x, row * cell_h + y).0)
                        .collect();
                    if pixels.iter().all(|p| p[3] == 0) {
                        Shown::Text(' ')
                    } else {
                        Shown::Image(hash(&pixels))
                    }
                })
                .collect()
        })
        .collect()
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
    pub(super) fn new(protocol: ImageProtocol) -> Self {
        Screen {
            cells: vec![vec![Shown::Text(' '); WIDTH as usize]; HEIGHT as usize],
            cursor: (0, 0),
            saved: (0, 0),
            region: (0, HEIGHT),
            images_replace_text: matches!(protocol, ImageProtocol::Iterm2 { .. }),
        }
    }

    fn place(&mut self, base64: &str, width: u16, height: u16, out: &mut FrameOutput) {
        let (x, y) = self.cursor;
        if self.images_replace_text {
            let parts = image_parts(base64, width, height);
            for dy in 0..height.min(HEIGHT - y) {
                for dx in 0..width.min(WIDTH - x) {
                    self.cells[(y + dy) as usize][(x + dx) as usize] =
                        parts[dy as usize][dx as usize].clone();
                }
            }
        }
        out.images.push(Placed {
            x,
            y,
            width,
            height,
        });
    }

    /// Scrolls the region `lines` up (down when negative); the rows moved in are blank.
    fn scroll(&mut self, lines: i32, out: &mut FrameOutput) {
        let (top, bottom) = self.region;
        let rows = &mut self.cells[top as usize..bottom as usize];
        let n = (lines.unsigned_abs() as usize).min(rows.len());
        let blank = vec![Shown::Text(' '); WIDTH as usize];
        if lines > 0 {
            rows.rotate_left(n);
            let len = rows.len();
            rows[len - n..].fill(blank);
        } else {
            rows.rotate_right(n);
            rows[..n].fill(blank);
        }
        out.scrolls.push((top, bottom, lines));
    }

    /// Applies the bytes of one frame.
    pub(super) fn apply(&mut self, bytes: &[u8]) -> FrameOutput {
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
                    "r" => {
                        self.region = match params.split_once(';') {
                            Some((top, bottom)) => {
                                (top.parse::<u16>().unwrap() - 1, bottom.parse().unwrap())
                            }
                            None => (0, HEIGHT),
                        };
                        self.cursor = (0, 0);
                    }
                    "S" => self.scroll(params.parse().unwrap_or(1), &mut out),
                    "T" => self.scroll(-params.parse().unwrap_or(1), &mut out),
                    _ => {}
                }
                rest = &csi[end + 1..];
            } else if let Some(osc) = seq.strip_prefix(']') {
                let end = osc.find('\x07').unwrap();
                let body = &osc[..end];
                if let Some(params) = body.strip_prefix("1337;File=") {
                    let (params, data) = params.split_once(':').unwrap();
                    let (width, height) = (param(params, "width"), param(params, "height"));
                    self.place(data, width, height, &mut out);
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
                        let (data, width, height) = (data.clone(), *width, *height);
                        self.place(&data, width, height, &mut out);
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

pub(super) fn build_linear_repository(path: &std::path::Path) {
    let git = GitRepository::new(path);
    git.init();
    for i in 0..60 {
        let date = format!("2024-{:02}-{:02}", i / 28 + 1, i % 28 + 1);
        git.commit(&format!("c{i}"), &date);
    }
}

pub(super) fn press(s: &mut Session, code: KeyCode, modifiers: KeyModifiers) {
    let mut next = Some(AppEvent::Key(KeyEvent::new(code, modifiers)));
    while let Some(event) = next {
        assert!(s.app.handle_app_event(event).unwrap().is_none());
        next = s.ec.try_recv();
    }
}

/// Draws one frame like the app loop does and applies what it sent to `screen`.
pub(super) fn frame(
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
pub(super) fn differing_cells(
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
