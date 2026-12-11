use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rustc_hash::FxHashMap;
use serde::{de::Deserializer, Deserialize};

use crate::event::UserEvent;

const DEFAULT_KEY_BIND: &str = include_str!("../assets/default-keybind.toml");

/// Where a key is pressed, which decides the bindings it is looked up in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyScope {
    Global,
    /// The ref filter panel, where the input box takes every key but the panel's own keys,
    /// `confirm`, `cancel` and `force_quit`: those keys come back as `UserEvent::Unknown`.
    RefFilterPanel,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct KeyBind {
    global: FxHashMap<KeyEvent, UserEvent>,
    /// Events for which `UserEvent::is_ref_filter_panel_only` holds.
    ref_filter_panel: FxHashMap<KeyEvent, UserEvent>,
}

impl KeyBind {
    pub fn new(custom_keybind_patch: Option<KeyBind>) -> Self {
        let mut keybind: KeyBind =
            toml::from_str(DEFAULT_KEY_BIND).expect("default key bind should be correct");

        if let Some(custom_keybind_patch) = custom_keybind_patch {
            // A key the user binds drops its default in the map it is bound in, so the panel keeps
            // its defaults when the same key is bound to a global event.
            for (key_event, user_event) in custom_keybind_patch.iter() {
                keybind.map_for_mut(user_event).remove(key_event);
            }
            for (key_event, user_event) in custom_keybind_patch.into_bindings() {
                keybind.insert(key_event, user_event);
            }
        }

        keybind
    }

    /// The event bound to the key in `scope`.
    pub fn get(&self, key_event: &KeyEvent, scope: KeyScope) -> Option<&UserEvent> {
        match scope {
            KeyScope::Global => self.global.get(key_event),
            KeyScope::RefFilterPanel => self.ref_filter_panel.get(key_event).or_else(|| match self
                .global
                .get(key_event)
            {
                Some(event @ (UserEvent::Confirm | UserEvent::Cancel | UserEvent::ForceQuit)) => {
                    Some(event)
                }
                _ => Some(&UserEvent::Unknown),
            }),
        }
    }

    fn map_for_mut(&mut self, user_event: &UserEvent) -> &mut FxHashMap<KeyEvent, UserEvent> {
        if user_event.is_ref_filter_panel_only() {
            &mut self.ref_filter_panel
        } else {
            &mut self.global
        }
    }

    fn insert(&mut self, key_event: KeyEvent, user_event: UserEvent) -> Option<UserEvent> {
        self.map_for_mut(&user_event).insert(key_event, user_event)
    }

    fn iter(&self) -> impl Iterator<Item = (&KeyEvent, &UserEvent)> {
        self.global.iter().chain(self.ref_filter_panel.iter())
    }

    fn into_bindings(self) -> impl Iterator<Item = (KeyEvent, UserEvent)> {
        self.global.into_iter().chain(self.ref_filter_panel)
    }

    pub fn keys_for_event(&self, user_event: UserEvent) -> Vec<String> {
        let mut key_events: Vec<KeyEvent> = self
            .iter()
            .filter(|(_, ue)| **ue == user_event)
            .map(|(ke, _)| *ke)
            .collect();
        key_events.sort_by(|a, b| a.partial_cmp(b).unwrap()); // At least when used for key bindings, it doesn't seem to be a problem...
        key_events.into_iter().map(key_event_to_string).collect()
    }

    pub fn user_command_event_numbers(&self) -> Vec<usize> {
        let mut numbers: Vec<usize> = self
            .iter()
            .filter_map(|(_, ue)| {
                if let UserEvent::UserCommand(n) = ue {
                    Some(*n)
                } else {
                    None
                }
            })
            .collect();
        numbers.sort_unstable();
        numbers
    }
}

impl<'de> Deserialize<'de> for KeyBind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let parsed_map = FxHashMap::<UserEvent, Vec<String>>::deserialize(deserializer)?;
        let mut key_map = KeyBind::default();
        for (user_event, key_events) in parsed_map {
            for key_event_str in key_events {
                let key_event = match parse_key_event(&key_event_str) {
                    Ok(e) => e,
                    Err(s) => {
                        let msg = format!("{key_event_str:?} is not a valid key event: {s:}");
                        return Err(serde::de::Error::custom(msg));
                    }
                };
                if let Some(conflict_user_event) = key_map.insert(key_event, user_event) {
                    let msg = format!(
                        "{key_event:?} map to multiple events: {user_event:?}, {conflict_user_event:?}"
                    );
                    return Err(serde::de::Error::custom(msg));
                }
            }
        }

        Ok(key_map)
    }
}

fn parse_key_event(raw: &str) -> Result<KeyEvent, String> {
    let raw_lower = raw.to_ascii_lowercase().replace(' ', "");
    let (remaining, modifiers) = extract_modifiers(&raw_lower);
    parse_key_code_with_modifiers(remaining, modifiers)
}

fn extract_modifiers(raw: &str) -> (&str, KeyModifiers) {
    let mut modifiers = KeyModifiers::empty();
    let mut current = raw;

    loop {
        match current {
            rest if rest.starts_with("ctrl-") => {
                modifiers.insert(KeyModifiers::CONTROL);
                current = &rest[5..];
            }
            rest if rest.starts_with("alt-") => {
                modifiers.insert(KeyModifiers::ALT);
                current = &rest[4..];
            }
            rest if rest.starts_with("shift-") => {
                modifiers.insert(KeyModifiers::SHIFT);
                current = &rest[6..];
            }
            _ => break, // break out of the loop if no known prefix is detected
        };
    }

    (current, modifiers)
}

fn parse_key_code_with_modifiers(
    raw: &str,
    mut modifiers: KeyModifiers,
) -> Result<KeyEvent, String> {
    let c = match raw {
        "esc" => KeyCode::Esc,
        "enter" => KeyCode::Enter,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        "backtab" => {
            modifiers.insert(KeyModifiers::SHIFT);
            KeyCode::BackTab
        }
        "backspace" => KeyCode::Backspace,
        "delete" => KeyCode::Delete,
        "insert" => KeyCode::Insert,
        "f1" => KeyCode::F(1),
        "f2" => KeyCode::F(2),
        "f3" => KeyCode::F(3),
        "f4" => KeyCode::F(4),
        "f5" => KeyCode::F(5),
        "f6" => KeyCode::F(6),
        "f7" => KeyCode::F(7),
        "f8" => KeyCode::F(8),
        "f9" => KeyCode::F(9),
        "f10" => KeyCode::F(10),
        "f11" => KeyCode::F(11),
        "f12" => KeyCode::F(12),
        "space" => KeyCode::Char(' '),
        "hyphen" => KeyCode::Char('-'),
        "minus" => KeyCode::Char('-'),
        "tab" => KeyCode::Tab,
        c if c.len() == 1 => {
            let mut c = c.chars().next().unwrap();
            if modifiers.contains(KeyModifiers::SHIFT) {
                c = c.to_ascii_uppercase();
            }
            KeyCode::Char(c)
        }
        _ => return Err(format!("Unable to parse {raw}")),
    };
    Ok(KeyEvent::new(c, modifiers))
}

fn key_event_to_string(key_event: KeyEvent) -> String {
    if let KeyCode::Char(c) = key_event.code {
        if key_event.modifiers == KeyModifiers::SHIFT {
            return c.to_ascii_uppercase().into();
        }
    }

    let char;
    let key_code = match key_event.code {
        KeyCode::Backspace => "Backspace",
        KeyCode::Enter => "Enter",
        KeyCode::Left => "Left",
        KeyCode::Right => "Right",
        KeyCode::Up => "Up",
        KeyCode::Down => "Down",
        KeyCode::Home => "Home",
        KeyCode::End => "End",
        KeyCode::PageUp => "PageUp",
        KeyCode::PageDown => "PageDown",
        KeyCode::Tab => "Tab",
        KeyCode::BackTab => "BackTab",
        KeyCode::Delete => "Delete",
        KeyCode::Insert => "Insert",
        KeyCode::F(n) => {
            char = format!("F{n}");
            &char
        }
        KeyCode::Char(' ') => "Space",
        KeyCode::Char(c) => {
            char = c.to_string();
            &char
        }
        KeyCode::Esc => "Esc",
        KeyCode::Null => "",
        KeyCode::CapsLock => "",
        KeyCode::Menu => "",
        KeyCode::ScrollLock => "",
        KeyCode::Media(_) => "",
        KeyCode::NumLock => "",
        KeyCode::PrintScreen => "",
        KeyCode::Pause => "",
        KeyCode::KeypadBegin => "",
        KeyCode::Modifier(_) => "",
    };

    let mut modifiers = Vec::with_capacity(3);

    if key_event.modifiers.intersects(KeyModifiers::CONTROL) {
        modifiers.push("Ctrl");
    }

    if key_event.modifiers.intersects(KeyModifiers::SHIFT) {
        modifiers.push("Shift");
    }

    if key_event.modifiers.intersects(KeyModifiers::ALT) {
        modifiers.push("Alt");
    }

    let mut key = modifiers.join("-");

    if !key.is_empty() {
        key.push('-');
    }
    key.push_str(key_code);

    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[rustfmt::skip]
    #[test]
    fn test_deserialize_keybind() {
        let toml = r#"
            navigate_up = ["k"]
            navigate_down = ["j", "down"]
            navigate_left = ["ctrl-h", "shift-h", "alt-h"]
            navigate_right = ["ctrl-shift-l", "alt-shift-ctrl-l"]
            quit = ["esc", "f12"]
            user_command_1 = ["d"]
            user_command_view_toggle_10 = ["e"]
        "#;

        let expected = KeyBind {
            global: [
                (
                    KeyEvent::new(KeyCode::Char('k'), KeyModifiers::empty()),
                    UserEvent::NavigateUp,
                ),
                (
                    KeyEvent::new(KeyCode::Char('j'), KeyModifiers::empty()),
                    UserEvent::NavigateDown,
                ),
                (
                    KeyEvent::new(KeyCode::Down, KeyModifiers::empty()),
                    UserEvent::NavigateDown,
                ),
                (
                    KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL),
                    UserEvent::NavigateLeft,
                ),
                (
                    KeyEvent::new(KeyCode::Char('h'), KeyModifiers::SHIFT),
                    UserEvent::NavigateLeft,
                ),
                (
                    KeyEvent::new(KeyCode::Char('h'), KeyModifiers::ALT),
                    UserEvent::NavigateLeft,
                ),
                (
                    KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL | KeyModifiers::SHIFT),
                    UserEvent::NavigateRight,
                ),
                (
                    KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL | KeyModifiers::SHIFT | KeyModifiers::ALT),
                    UserEvent::NavigateRight,
                ),
                (
                    KeyEvent::new(KeyCode::Esc, KeyModifiers::empty()),
                    UserEvent::Quit,
                ),
                (
                    KeyEvent::new(KeyCode::F(12), KeyModifiers::empty()),
                    UserEvent::Quit,
                ),
                (
                    KeyEvent::new(KeyCode::Char('d'), KeyModifiers::empty()),
                    UserEvent::UserCommand(1),
                ),
                (
                    KeyEvent::new(KeyCode::Char('e'), KeyModifiers::empty()),
                    UserEvent::UserCommand(10),
                ),
            ]
            .into_iter()
            .collect(),
            ref_filter_panel: FxHashMap::default(),
        };

        let actual: KeyBind = toml::from_str(toml).unwrap();

        assert_eq!(actual, expected);
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn test_panel_keys_win_in_the_panel_and_other_keys_are_typed() {
        let keybind = KeyBind::new(None);
        let panel = KeyScope::RefFilterPanel;
        let space = key(KeyCode::Char(' '), KeyModifiers::empty());

        assert_eq!(
            keybind.get(&space, KeyScope::Global),
            Some(&UserEvent::PageDown)
        );
        assert_eq!(keybind.get(&space, panel), Some(&UserEvent::RefFilterCheck));
        let ctrl_t = key(KeyCode::Char('t'), KeyModifiers::CONTROL);
        assert_eq!(
            keybind.get(&ctrl_t, panel),
            Some(&UserEvent::RefFilterTagsToggle)
        );
        for (code, modifiers, event) in [
            (KeyCode::Up, KeyModifiers::empty(), UserEvent::RefFilterUp),
            (
                KeyCode::Char('p'),
                KeyModifiers::CONTROL,
                UserEvent::RefFilterUp,
            ),
            (
                KeyCode::Down,
                KeyModifiers::empty(),
                UserEvent::RefFilterDown,
            ),
            (
                KeyCode::Char('n'),
                KeyModifiers::CONTROL,
                UserEvent::RefFilterDown,
            ),
            (KeyCode::Enter, KeyModifiers::empty(), UserEvent::Confirm),
            (KeyCode::Esc, KeyModifiers::empty(), UserEvent::Cancel),
            (
                KeyCode::Char('c'),
                KeyModifiers::CONTROL,
                UserEvent::ForceQuit,
            ),
        ] {
            assert_eq!(keybind.get(&key(code, modifiers), panel), Some(&event));
        }
        // Letters, Backspace and `q` edit the input.
        for (code, modifiers) in [
            (KeyCode::Char('j'), KeyModifiers::empty()),
            (KeyCode::Char('q'), KeyModifiers::empty()),
            (KeyCode::Char('B'), KeyModifiers::SHIFT),
            (KeyCode::Char('1'), KeyModifiers::empty()),
            (KeyCode::Backspace, KeyModifiers::empty()),
        ] {
            assert_eq!(
                keybind.get(&key(code, modifiers), panel),
                Some(&UserEvent::Unknown)
            );
        }
        let b = key(KeyCode::Char('b'), KeyModifiers::empty());
        assert_eq!(
            keybind.get(&b, KeyScope::Global),
            Some(&UserEvent::RefFilter)
        );
        let shift_b = key(KeyCode::Char('B'), KeyModifiers::SHIFT);
        assert_eq!(
            keybind.get(&shift_b, KeyScope::Global),
            Some(&UserEvent::RefFilterClear)
        );
    }

    #[test]
    fn test_custom_keybind_adds_a_panel_key() {
        let patch: KeyBind = toml::from_str(r#"ref_filter_check = ["alt-x"]"#).unwrap();
        let keybind = KeyBind::new(Some(patch));
        let alt_x = key(KeyCode::Char('x'), KeyModifiers::ALT);
        let space = key(KeyCode::Char(' '), KeyModifiers::empty());

        assert_eq!(
            keybind.get(&alt_x, KeyScope::RefFilterPanel),
            Some(&UserEvent::RefFilterCheck)
        );
        assert_eq!(keybind.get(&alt_x, KeyScope::Global), None);
        // Like the other events, the default key stays bound too.
        assert_eq!(
            keybind.get(&space, KeyScope::RefFilterPanel),
            Some(&UserEvent::RefFilterCheck)
        );
    }

    #[test]
    fn test_binding_a_panel_key_globally_keeps_it_in_the_panel() {
        let patch: KeyBind = toml::from_str(r#"navigate_up = ["up"]"#).unwrap();
        let keybind = KeyBind::new(Some(patch));
        let up = key(KeyCode::Up, KeyModifiers::empty());

        assert_eq!(
            keybind.get(&up, KeyScope::Global),
            Some(&UserEvent::NavigateUp)
        );
        assert_eq!(
            keybind.get(&up, KeyScope::RefFilterPanel),
            Some(&UserEvent::RefFilterUp)
        );
    }

    #[rustfmt::skip]
    #[test]
    fn test_key_event_to_string() {
        let key_event = KeyEvent::new(KeyCode::Char('k'), KeyModifiers::empty());
        assert_eq!(key_event_to_string(key_event), "k");

        let key_event = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::empty());
        assert_eq!(key_event_to_string(key_event), "j");

        let key_event = KeyEvent::new(KeyCode::Down, KeyModifiers::empty());
        assert_eq!(key_event_to_string(key_event), "Down");

        let key_event = KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL);
        assert_eq!(key_event_to_string(key_event), "Ctrl-h");

        let key_event = KeyEvent::new(KeyCode::Char('h'), KeyModifiers::SHIFT);
        assert_eq!(key_event_to_string(key_event), "H");

        let key_event = KeyEvent::new(KeyCode::Char('H'), KeyModifiers::SHIFT);
        assert_eq!(key_event_to_string(key_event), "H");

        let key_event = KeyEvent::new(KeyCode::Left, KeyModifiers::SHIFT);
        assert_eq!(key_event_to_string(key_event), "Shift-Left");

        let key_event = KeyEvent::new(KeyCode::Char('h'), KeyModifiers::ALT);
        assert_eq!(key_event_to_string(key_event), "Alt-h");

        let key_event = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL | KeyModifiers::SHIFT);
        assert_eq!(key_event_to_string(key_event), "Ctrl-Shift-l");

        let key_event = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL | KeyModifiers::SHIFT | KeyModifiers::ALT);
        assert_eq!(key_event_to_string(key_event), "Ctrl-Shift-Alt-l");

        let key_event = KeyEvent::new(KeyCode::Esc, KeyModifiers::empty());
        assert_eq!(key_event_to_string(key_event), "Esc");

        let key_event = KeyEvent::new(KeyCode::F(12), KeyModifiers::empty());
        assert_eq!(key_event_to_string(key_event), "F12");
    }
}
