//! Opening and closing the commit detail writes only the rows the panel covers.

use std::{cell::RefCell, io::Write, rc::Rc};

use ratatui::{
    backend::{Backend, ClearType, CrosstermBackend, TestBackend, WindowSize},
    buffer::{Buffer, Cell},
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::{Position, Size},
    Terminal,
};
use rstest::rstest;

use super::{
    clear_fullscreen,
    refs_list_tests::{with_app, Session, TestResult},
};
use crate::{event::AppEvent, ref_filter_tests::load, test_support::git::GitRepository};

const WIDTH: u16 = 80;
const HEIGHT: u16 = 30;
/// The view is 28 rows over the 2 status rows; the detail panel takes its last 20 rows.
const PANEL_ROWS: std::ops::Range<u16> = 8..28;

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

/// Records the bytes a real terminal receives, and keeps the screen they leave in a `TestBackend`.
struct RecordingBackend {
    output: SharedBytes,
    bytes: CrosstermBackend<SharedBytes>,
    screen: TestBackend,
}

impl RecordingBackend {
    fn new() -> Self {
        let output = SharedBytes::default();
        RecordingBackend {
            bytes: CrosstermBackend::new(output.clone()),
            output,
            screen: TestBackend::new(WIDTH, HEIGHT),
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
        let content: Vec<_> = content.collect();
        let _ = self.screen.draw(content.iter().copied());
        self.bytes.draw(content.into_iter())
    }

    fn hide_cursor(&mut self) -> std::io::Result<()> {
        self.bytes.hide_cursor()
    }

    fn show_cursor(&mut self) -> std::io::Result<()> {
        self.bytes.show_cursor()
    }

    fn get_cursor_position(&mut self) -> std::io::Result<Position> {
        Ok(self.screen.get_cursor_position().unwrap())
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> std::io::Result<()> {
        let position = position.into();
        let _ = self.screen.set_cursor_position(position);
        self.bytes.set_cursor_position(position)
    }

    fn clear(&mut self) -> std::io::Result<()> {
        let _ = self.screen.clear();
        self.bytes.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> std::io::Result<()> {
        let _ = self.screen.clear_region(clear_type);
        self.bytes.clear_region(clear_type)
    }

    fn size(&self) -> std::io::Result<Size> {
        Ok(Size::new(WIDTH, HEIGHT))
    }

    fn window_size(&mut self) -> std::io::Result<WindowSize> {
        Ok(self.screen.window_size().unwrap())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Backend::flush(&mut self.bytes)
    }
}

/// What one frame sent to the terminal.
#[derive(Debug)]
struct FrameOutput {
    cleared_screen: bool,
    /// The 0-based row of every image sent, in order.
    image_rows: Vec<u16>,
}

fn parse_output(bytes: &[u8]) -> FrameOutput {
    let text = String::from_utf8_lossy(bytes);
    let mut image_rows = Vec::new();
    let mut row = 0;
    let mut rest = text.as_ref();
    while let Some(esc) = rest.find('\x1b') {
        rest = &rest[esc + 1..];
        if rest.starts_with("]1337;File=") {
            image_rows.push(row);
        } else if let Some(params) = rest.strip_prefix('[') {
            // Cursor moves are `ESC [ row ; col H`, 1-based.
            let end = params.find(|c: char| !c.is_ascii_digit() && c != ';');
            if let Some(end) = end.filter(|&end| params[end..].starts_with('H')) {
                if let Some((r, _)) = params[..end].split_once(';') {
                    row = r.parse::<u16>().unwrap() - 1;
                }
            }
        }
    }
    FrameOutput {
        cleared_screen: text.contains("\x1b[2J"),
        image_rows,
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

/// Draws one frame like the app loop does and returns what it sent.
fn frame(s: &mut Session, terminal: &mut Terminal<RecordingBackend>) -> FrameOutput {
    s.app.prepare_render(terminal).unwrap();
    s.app.draw(terminal).unwrap();
    parse_output(&terminal.backend().take_output())
}

/// Text of a screen row, without image cells.
fn screen_line(terminal: &Terminal<RecordingBackend>, y: u16) -> String {
    let buffer = terminal.backend().screen.buffer();
    (0..WIDTH)
        .map(|x| buffer[(x, y)].symbol())
        .filter(|symbol| !symbol.starts_with('\x1b'))
        .collect()
}

/// The screen a full redraw of the current state leaves.
fn fully_redrawn_screen(s: &mut Session) -> Buffer {
    let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
    clear_fullscreen(&mut terminal).unwrap();
    frame(s, &mut terminal);
    terminal.backend().screen.buffer().clone()
}

#[rstest]
#[case::first_screen(&[])]
#[case::scrolled(&[(KeyCode::Char('f'), KeyModifiers::CONTROL), (KeyCode::Char('H'), KeyModifiers::SHIFT)])]
fn closing_the_detail_sends_only_the_images_it_covered(
    #[case] keys_before: &[(KeyCode, KeyModifiers)],
) -> TestResult {
    let dir = tempfile::tempdir()?;
    build_linear_repository(dir.path());
    let repository = load(dir.path(), None)?;

    with_app(&repository, None, |s| {
        let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
        let first = frame(s, &mut terminal);
        assert_eq!(first.image_rows, (0..28).collect::<Vec<_>>());
        for &(code, modifiers) in keys_before {
            press(s, code, modifiers);
            frame(s, &mut terminal);
        }
        let top_row = screen_line(&terminal, 0);
        assert_eq!(top_row.contains("c59"), keys_before.is_empty(), "{top_row}");

        press(s, KeyCode::Enter, KeyModifiers::NONE);
        let opened = frame(s, &mut terminal);
        assert!(!opened.cleared_screen);
        assert_eq!(opened.image_rows, Vec::<u16>::new());

        press(s, KeyCode::Esc, KeyModifiers::NONE);
        let closed = frame(s, &mut terminal);
        assert!(!closed.cleared_screen);
        assert_eq!(closed.image_rows, PANEL_ROWS.collect::<Vec<_>>());
        // No panel text is left under the images.
        assert_eq!(terminal.backend().screen.buffer(), &fully_redrawn_screen(s));
    });
    Ok(())
}
