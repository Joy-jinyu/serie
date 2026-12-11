//! Scrolling the commit list scrolls the terminal and sends only the graph rows it brings in.
//! Every frame must leave the screen a full redraw of the same state would.

use ratatui::{
    crossterm::event::{KeyCode, KeyModifiers},
    Terminal,
};
use rstest::rstest;

use super::{
    clear_fullscreen,
    detail_redraw_tests::{
        build_linear_repository, differing_cells, frame, press, FrameOutput, RecordingBackend,
        Screen, Shown, HEIGHT, RESIZE_AT, TERM_HEIGHT,
    },
    refs_list_tests::{with_app_configured, with_app_using, Session, TestResult},
};
use crate::{
    config::UiConfig, event::AppEvent, protocol::ImageProtocol, ref_filter_tests::load,
    test_support::git::GitRepository,
};

const ITERM2: ImageProtocol = ImageProtocol::Iterm2 { tmux: false };
/// The list fills the screen over the 2 status rows.
const LIST_ROWS: u16 = HEIGHT - 2;

const NONE: KeyModifiers = KeyModifiers::NONE;
const CTRL: KeyModifiers = KeyModifiers::CONTROL;
const SHIFT: KeyModifiers = KeyModifiers::SHIFT;

fn date(i: usize) -> String {
    format!(
        "{}-{:02}-{:02}",
        2000 + i / 336,
        i / 28 % 12 + 1,
        i % 28 + 1
    )
}

/// Many branches left open, so the graph is wider than the list leaves room for and its lane
/// window moves while scrolling, then a round of branches merged back one by one. Commits on
/// lane 0 between them make a lane limit pin lane 0.
fn build_branchy_repository(path: &std::path::Path) {
    let git = GitRepository::new(path);
    git.init();
    let mut i = 0;
    let mut next = || {
        i += 1;
        date(i)
    };
    git.commit("base", &next());
    for (round, (count, merged)) in [(24, 0), (8, 8)].into_iter().enumerate() {
        let branches: Vec<String> = (0..count).map(|b| format!("r{round}b{b}")).collect();
        for branch in &branches {
            git.checkout_b(branch);
            git.checkout("master");
        }
        for branch in &branches {
            git.checkout(branch);
            git.commit(&format!("{branch} one"), &next());
            git.commit(&format!("{branch} two"), &next());
            git.checkout("master");
            git.commit(&format!("after {branch}"), &next());
        }
        git.checkout("master");
        git.commit(&format!("master {round}"), &next());
        for branch in &branches[..merged] {
            git.merge(&[branch], &next());
        }
    }
}

/// The screen a full redraw of the current state leaves, drawn on a fresh terminal.
fn fully_redrawn(s: &mut Session) -> Vec<Vec<Shown>> {
    // Without the last frame the app cannot scroll, so it draws everything.
    let last = s.app.last_frame.take();
    let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
    let mut screen = Screen::new(ITERM2);
    clear_fullscreen(&mut terminal).unwrap();
    frame(s, &mut terminal, &mut screen);
    s.app.last_frame = last;
    screen.cells
}

fn image_rows_and_heights(out: &FrameOutput) -> Vec<(u16, u16)> {
    out.images.iter().map(|i| (i.y, i.height)).collect()
}

/// Presses the keys, then draws one frame and checks the screen against a full redraw.
fn step(
    s: &mut Session,
    terminal: &mut Terminal<RecordingBackend>,
    screen: &mut Screen,
    keys: &[(KeyCode, KeyModifiers)],
) -> FrameOutput {
    for &(code, modifiers) in keys {
        press(s, code, modifiers);
    }
    let out = frame(s, terminal, screen);
    // tmux sends a scroll up on only when something flushes it, like ending the region.
    assert_eq!(screen.region, (0, HEIGHT), "a frame leaves a scroll region");
    let expected = fully_redrawn(s);
    assert_eq!(
        differing_cells(&screen.cells, &expected),
        vec![],
        "after {keys:?}"
    );
    out
}

#[test]
fn scrolling_sends_only_the_graph_rows_scrolled_in() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_linear_repository(dir.path());
    let repository = load(dir.path(), None)?;

    with_app_using(&repository, None, ITERM2, |s| {
        s.app.scroll_moves_images = true;
        let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
        let mut screen = Screen::new(ITERM2);
        let first = step(s, &mut terminal, &mut screen, &[]);
        assert_eq!(image_rows_and_heights(&first), vec![(0, LIST_ROWS)]);

        // Moving within the screen sends no image and does not scroll.
        let down = [(KeyCode::Char('j'), NONE)];
        for _ in 1..LIST_ROWS {
            let out = step(s, &mut terminal, &mut screen, &down);
            assert_eq!((out.images.len(), out.scrolls.len()), (0, 0));
        }
        // At the bottom each line scrolls the list up and brings in one graph row.
        for _ in 0..5 {
            let out = step(s, &mut terminal, &mut screen, &down);
            assert_eq!(out.scrolls, vec![(0, LIST_ROWS, 1)]);
            assert_eq!(image_rows_and_heights(&out), vec![(LIST_ROWS - 1, 1)]);
            // Text goes only to the row scrolled in and the row the selection left.
            let mut rows: Vec<u16> = out.text.iter().map(|&(_, y)| y).collect();
            rows.dedup();
            assert_eq!(rows, vec![LIST_ROWS - 2, LIST_ROWS - 1]);
        }
        // Keys queued behind each other scroll once, by all their lines.
        let out = step(s, &mut terminal, &mut screen, &[down[0]; 3]);
        assert_eq!(out.scrolls, vec![(0, LIST_ROWS, 3)]);
        assert_eq!(image_rows_and_heights(&out), vec![(LIST_ROWS - 3, 3)]);

        // Scrolling down the list moves the rows the other way.
        let up = [(KeyCode::Char('k'), NONE)];
        for _ in 1..LIST_ROWS {
            step(s, &mut terminal, &mut screen, &up);
        }
        let out = step(s, &mut terminal, &mut screen, &up);
        assert_eq!(out.scrolls, vec![(0, LIST_ROWS, -1)]);
        assert_eq!(image_rows_and_heights(&out), vec![(0, 1)]);

        let half_page = [(KeyCode::Char('d'), CTRL)];
        let out = step(s, &mut terminal, &mut screen, &half_page);
        assert_eq!(out.scrolls, vec![(0, LIST_ROWS, (LIST_ROWS / 2) as i32)]);
        assert_eq!(
            image_rows_and_heights(&out),
            vec![(LIST_ROWS - LIST_ROWS / 2, LIST_ROWS / 2)]
        );

        // A whole page keeps no row, so the column is sent again. Near the end of the list a page
        // moves less and scrolls.
        step(s, &mut terminal, &mut screen, &[(KeyCode::Char('g'), NONE)]);
        let out = step(s, &mut terminal, &mut screen, &[(KeyCode::Char('f'), CTRL)]);
        assert_eq!(out.scrolls, vec![]);
        assert_eq!(image_rows_and_heights(&out), vec![(0, LIST_ROWS)]);
    });
    Ok(())
}

#[rstest]
fn every_frame_matches_a_full_redraw(
    #[values(
        &[('j', NONE)][..],
        &[('k', NONE)][..],
        &[('j', NONE), ('j', NONE)][..],
        &[('e', CTRL)][..],
        &[('y', CTRL)][..],
        &[('d', CTRL)][..],
        &[('u', CTRL)][..],
    )]
    keys: &[(char, KeyModifiers)],
    // Unlimited, or few enough lanes that lane 0 is pinned in front of the window.
    #[values(0, 6)] max_lanes: u16,
) -> TestResult {
    let dir = tempfile::tempdir()?;
    build_branchy_repository(dir.path());
    let repository = load(dir.path(), None)?;
    let mut ui_config = UiConfig::default();
    ui_config.list.graph_max_lanes = max_lanes;

    with_app_configured(&repository, None, ITERM2, ui_config, |s| {
        s.app.scroll_moves_images = true;
        let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
        let mut screen = Screen::new(ITERM2);
        step(s, &mut terminal, &mut screen, &[]);
        let keys: Vec<(KeyCode, KeyModifiers)> =
            keys.iter().map(|&(c, m)| (KeyCode::Char(c), m)).collect();
        // From the top down the list, then from the bottom back up.
        let mut scrolled = 0;
        for start in [(KeyCode::Char('g'), NONE), (KeyCode::Char('G'), SHIFT)] {
            step(s, &mut terminal, &mut screen, &[start]);
            for _ in 0..40 {
                let out = step(s, &mut terminal, &mut screen, &keys);
                scrolled += out.scrolls.len();
            }
        }
        assert!(scrolled > 0);
    });
    Ok(())
}

#[test]
fn kitty_does_not_scroll() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_linear_repository(dir.path());
    let repository = load(dir.path(), None)?;

    with_app_using(&repository, None, ImageProtocol::Kitty, |s| {
        s.app.scroll_moves_images = true;
        let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
        let mut screen = Screen::new(ImageProtocol::Kitty);
        frame(s, &mut terminal, &mut screen);
        for _ in 0..LIST_ROWS + 5 {
            press(s, KeyCode::Char('j'), NONE);
            let out = frame(s, &mut terminal, &mut screen);
            assert_eq!(out.scrolls, vec![]);
        }
    });
    Ok(())
}

/// The rows of `screen` within the terminal's current height that differ from a full redraw.
fn differing_rows_within(s: &mut Session, screen: &Screen, height: u16) -> Vec<usize> {
    let expected = fully_redrawn(s);
    let mut rows: Vec<usize> = differing_cells(&screen.cells, &expected)
        .into_iter()
        .map(|(_, y, _, _)| y)
        .filter(|&y| y < height as usize)
        .collect();
    rows.dedup();
    rows
}

#[test]
fn a_new_height_keeping_the_list_area_redraws_its_graph() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_linear_repository(dir.path());
    let repository = load(dir.path(), None)?;

    with_app_using(&repository, None, ITERM2, |s| {
        s.app.scroll_moves_images = true;
        // The detail panel leaves the list one row at either height.
        TERM_HEIGHT.set(23);
        let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
        let mut screen = Screen::new(ITERM2);
        frame(s, &mut terminal, &mut screen);
        assert!(s.app.handle_app_event(AppEvent::OpenDetail)?.is_none());
        frame(s, &mut terminal, &mut screen);
        frame(s, &mut terminal, &mut screen);

        TERM_HEIGHT.set(22);
        assert!(s.app.handle_app_event(AppEvent::Resize(80, 22))?.is_none());
        frame(s, &mut terminal, &mut screen);
        assert_eq!(differing_rows_within(s, &screen, 22), Vec::<usize>::new());
        TERM_HEIGHT.set(HEIGHT);
        Ok::<_, std::io::Error>(())
    })?;
    Ok(())
}

#[test]
fn a_resize_after_planning_a_scroll_redraws_everything() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_linear_repository(dir.path());
    let repository = load(dir.path(), None)?;

    with_app_using(&repository, None, ITERM2, |s| {
        s.app.scroll_moves_images = true;
        TERM_HEIGHT.set(HEIGHT);
        let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
        let mut screen = Screen::new(ITERM2);
        frame(s, &mut terminal, &mut screen);
        for _ in 0..LIST_ROWS {
            press(s, KeyCode::Char('j'), NONE);
        }
        // The terminal shrinks after the frame is planned, before it is drawn.
        s.app.prepare_render(&mut terminal)?;
        TERM_HEIGHT.set(20);
        s.app.draw(&mut terminal)?;
        let out = screen.apply(&terminal.backend().take_output());
        assert_eq!(out.scrolls, vec![]);
        assert_eq!(differing_rows_within(s, &screen, 20), Vec::<usize>::new());
        TERM_HEIGHT.set(HEIGHT);
        Ok::<_, std::io::Error>(())
    })?;
    Ok(())
}

#[test]
fn a_resize_while_drawing_a_scroll_redraws_everything_next() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_linear_repository(dir.path());
    let repository = load(dir.path(), None)?;

    with_app_using(&repository, None, ITERM2, |s| {
        s.app.scroll_moves_images = true;
        TERM_HEIGHT.set(HEIGHT);
        let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
        let mut screen = Screen::new(ITERM2);
        frame(s, &mut terminal, &mut screen);
        for _ in 0..LIST_ROWS {
            press(s, KeyCode::Char('j'), NONE);
        }
        s.app.prepare_render(&mut terminal)?;
        // The draw checks the size twice before scrolling; the frame's own resize sees it shrunk.
        RESIZE_AT.set(Some((3, 20)));
        s.app.draw(&mut terminal)?;
        screen.apply(&terminal.backend().take_output());
        assert_eq!(TERM_HEIGHT.get(), 20);
        assert!(s.app.handle_app_event(AppEvent::Resize(80, 20))?.is_none());
        frame(s, &mut terminal, &mut screen);
        assert_eq!(differing_rows_within(s, &screen, 20), Vec::<usize>::new());
        TERM_HEIGHT.set(HEIGHT);
        Ok::<_, std::io::Error>(())
    })?;
    Ok(())
}

/// Waits for events like the app loop does; with none queued this is the idle timeout. Without
/// a pieced column the app would wait for an event forever. An event sent long after the timeout
/// ends the wait anyway, so a missing timeout fails the test instead of hanging it.
fn idle(s: &mut Session) {
    assert!(s.app.view.graph_pieced());
    let tx = s.ec.sender();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        tx.send(AppEvent::ClearStatusLine);
    });
    assert!(s.app.handle_pending_events().unwrap().is_none());
}

#[test]
fn stopping_sends_the_pieced_column_as_one_image() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_linear_repository(dir.path());
    let repository = load(dir.path(), None)?;

    with_app_using(&repository, None, ITERM2, |s| {
        s.app.scroll_moves_images = true;
        let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
        let mut screen = Screen::new(ITERM2);
        step(s, &mut terminal, &mut screen, &[]);
        let down = [(KeyCode::Char('j'), NONE)];
        // Moving within the screen keeps one image: nothing to send when it stops.
        for _ in 1..LIST_ROWS {
            step(s, &mut terminal, &mut screen, &down);
        }
        assert!(!s.app.view.graph_pieced());

        // Comparing with a full redraw draws the column whole, so just draw these frames.
        for _ in 0..5 {
            press(s, KeyCode::Char('j'), NONE);
            frame(s, &mut terminal, &mut screen);
        }
        // Moving within the screen before the column is sent again keeps it pieced.
        press(s, KeyCode::Char('k'), NONE);
        let out = frame(s, &mut terminal, &mut screen);
        assert_eq!((out.images.len(), out.scrolls.len()), (0, 0));
        assert!(s.app.view.graph_pieced());
        let before = screen.cells.clone();
        idle(s);
        let out = step(s, &mut terminal, &mut screen, &[]);
        assert_eq!(out.scrolls, vec![]);
        assert_eq!(image_rows_and_heights(&out), vec![(0, LIST_ROWS)]);
        // No text changes; only blanks next to the graph may be written again.
        let text_changed = out
            .text
            .iter()
            .filter(|&&(x, y)| {
                let (x, y) = (x as usize, y as usize);
                matches!(before[y][x], Shown::Text(_)) && before[y][x] != screen.cells[y][x]
            })
            .count();
        assert_eq!(text_changed, 0);
        assert!(!s.app.view.graph_pieced());
    });
    Ok(())
}

#[test]
fn stopping_brings_back_images_a_redrawn_region_lost() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_linear_repository(dir.path());
    let repository = load(dir.path(), None)?;

    with_app_using(&repository, None, ITERM2, |s| {
        s.app.scroll_moves_images = true;
        let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
        let mut screen = Screen::new(ITERM2);
        step(s, &mut terminal, &mut screen, &[]);
        for _ in 0..LIST_ROWS + 3 {
            press(s, KeyCode::Char('j'), NONE);
            frame(s, &mut terminal, &mut screen);
        }
        // tmux redrew the list rows from its own grid instead of scrolling: every image is gone.
        for row in &mut screen.cells[..LIST_ROWS as usize] {
            for cell in row.iter_mut() {
                if matches!(cell, Shown::Image(_)) {
                    *cell = Shown::Text(' ');
                }
            }
        }
        idle(s);
        step(s, &mut terminal, &mut screen, &[]);
    });
    Ok(())
}

#[test]
fn kitty_never_waits_to_regather() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_linear_repository(dir.path());
    let repository = load(dir.path(), None)?;

    with_app_using(&repository, None, ImageProtocol::Kitty, |s| {
        s.app.scroll_moves_images = true;
        let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
        let mut screen = Screen::new(ImageProtocol::Kitty);
        frame(s, &mut terminal, &mut screen);
        for _ in 0..LIST_ROWS + 5 {
            press(s, KeyCode::Char('j'), NONE);
            frame(s, &mut terminal, &mut screen);
            assert!(!s.app.view.graph_pieced());
        }
    });
    Ok(())
}
