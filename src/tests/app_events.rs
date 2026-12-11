//! Keys queued while a frame is drawn are handled together before the next frame.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{
    refs_list_tests::{with_app, Session, TestResult},
    Ret,
};
use crate::{
    color::ColorTheme,
    event::AppEvent,
    ref_filter_tests::{build_fixture, load},
};

fn key(c: char) -> AppEvent {
    AppEvent::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
}

/// Rendered text of the highlighted commit list row.
fn selected_row(s: &mut Session) -> String {
    let lines = s.render();
    let buffer = s.terminal.backend().buffer();
    let selected_bg = ColorTheme::default().list_selected_bg;
    let y = (0..buffer.area.height)
        .find(|&y| buffer[(buffer.area.width - 1, y)].bg == selected_bg)
        .expect("a selected row");
    lines[y as usize].clone()
}

#[test]
fn keys_queued_during_a_frame_are_all_handled_before_the_next() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), None)?;

    with_app(&repository, None, |s| {
        let rows = s.render();
        assert_eq!(selected_row(s), rows[0]);
        for _ in 0..3 {
            s.ec.send(key('j'));
        }

        assert!(s.app.handle_pending_events().unwrap().is_none());
        assert!(s.ec.try_recv().is_none());
        assert_eq!(selected_row(s), rows[3]);
    });
    Ok(())
}

#[test]
fn events_caused_by_queued_keys_follow_after_the_frame() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), None)?;

    with_app(&repository, None, |s| {
        let rows = s.render();
        s.ec.send(key('j'));
        s.ec.send(key('j'));
        s.ec.send(key('q'));

        assert!(s.app.handle_pending_events().unwrap().is_none());
        assert_eq!(selected_row(s), rows[2]);
        let ret = s.app.handle_pending_events().unwrap();
        assert!(matches!(ret, Some(Ret::Quit)));
    });
    Ok(())
}

#[test]
fn an_error_queued_between_keys_is_drawn_before_the_next_key() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), None)?;

    with_app(&repository, None, |s| {
        let rows = s.render();
        s.ec.send(key('j'));
        s.ec.send(AppEvent::NotifyError("boom".into()));
        s.ec.send(key('j'));

        assert!(s.app.handle_pending_events().unwrap().is_none());
        assert_eq!(selected_row(s), rows[1]);
        assert!(s.app.handle_pending_events().unwrap().is_none());
        assert!(s.render().last().unwrap().contains("ERROR: boom"));
        // The key after the error only dismisses it, as when each event had its own frame.
        assert!(s.app.handle_pending_events().unwrap().is_none());
        assert!(!s.render().last().unwrap().contains("ERROR"));
        assert_eq!(selected_row(s), rows[1]);
    });
    Ok(())
}

#[test]
fn keys_in_the_help_view_wait_for_a_frame_each() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), None)?;

    with_app(&repository, None, |s| {
        s.ec.send(AppEvent::OpenHelp);
        assert!(s.app.handle_pending_events().unwrap().is_none());
        s.render();
        s.ec.send(key('G'));
        s.ec.send(key('k'));

        // Help clamps its scroll position only when drawn, so `k` must come after a frame.
        assert!(s.app.handle_pending_events().unwrap().is_none());
        let bottom = s.render();
        let k = s.ec.try_recv().expect("k still queued");
        assert!(s.app.handle_app_event(k).unwrap().is_none());
        assert_ne!(s.render(), bottom);
    });
    Ok(())
}
