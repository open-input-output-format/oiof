use serde::{Deserialize, Serialize};

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Modifiers {
    #[serde(skip_serializing_if = "is_false")]
    pub shift: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub ctrl: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub alt: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub meta: bool,
}

/// A place of an image, in its pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct At {
    pub frame: u32,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Button {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

/// A key, by its names in W3C UI Events.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Key {
    pub key: String,
    pub code: String,
    #[serde(flatten)]
    pub modifiers: Modifiers,
}

/// An event of `input`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputEvent {
    Move {
        #[serde(flatten)]
        at: At,
        #[serde(flatten)]
        modifiers: Modifiers,
    },
    Leave,
    Press {
        #[serde(flatten)]
        at: At,
        button: Button,
        #[serde(flatten)]
        modifiers: Modifiers,
    },
    Release {
        #[serde(flatten)]
        at: At,
        button: Button,
        #[serde(flatten)]
        modifiers: Modifiers,
    },
    /// In lines, to the right and down.
    Wheel {
        #[serde(flatten)]
        at: At,
        dx: f64,
        dy: f64,
        #[serde(flatten)]
        modifiers: Modifiers,
    },
    KeyPress(Key),
    KeyRelease(Key),
    Text {
        text: String,
    },
    /// What an input method is composing, in place of what it was before, and
    /// the caret in it, in characters. Empty, nothing is any more.
    Compose {
        text: String,
        #[serde(default)]
        caret: usize,
    },
    Paste {
        text: String,
    },
    Focus {
        focused: bool,
    },
}

/// What tells an event that comes from a later definition from one that is
/// wrong.
#[derive(Deserialize)]
struct Known {
    r#type: String,
    #[serde(default)]
    button: Option<String>,
}

const TYPES: [&str; 11] =
    ["move", "leave", "press", "release", "wheel", "key_press", "key_release", "text", "compose", "paste", "focus"];
const BUTTONS: [&str; 5] = ["left", "middle", "right", "back", "forward"];

impl InputEvent {
    /// The event of these bytes; none if it is of a type, or a button, that
    /// is not known, which is ignored.
    pub fn read(bytes: &[u8]) -> Result<Option<Self>, String> {
        let known: Known = crate::read(bytes)?;
        let is_known = TYPES.contains(&known.r#type.as_str())
            && known.button.is_none_or(|button| BUTTONS.contains(&button.as_str()));
        is_known.then(|| crate::read(bytes)).transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(event: serde_json::Value) -> Result<Option<InputEvent>, String> {
        InputEvent::read(event.to_string().as_bytes())
    }

    #[test]
    fn they_are_written_as_the_document_says() {
        let at = At { frame: 41, x: 40.0, y: 12.0 };
        let modifiers = Modifiers { ctrl: true, ..Modifiers::default() };
        let press = InputEvent::Press { at, button: Button::Left, modifiers };
        let written = json!({"type": "press", "frame": 41, "x": 40.0, "y": 12.0, "button": "left", "ctrl": true});
        assert_eq!(serde_json::to_value(&press).unwrap(), written);
        assert_eq!(read(written), Ok(Some(press)));
        let key = InputEvent::KeyPress(Key { key: "a".into(), code: "KeyA".into(), ..Key::default() });
        assert_eq!(serde_json::to_value(&key).unwrap(), json!({"type": "key_press", "key": "a", "code": "KeyA"}));
        assert_eq!(read(json!({"type": "leave"})), Ok(Some(InputEvent::Leave)));
    }

    #[test]
    fn whole_numbers_are_places_too() {
        let moved = read(json!({"type": "move", "frame": 1, "x": 4, "y": 5})).unwrap();
        assert_eq!(
            moved,
            Some(InputEvent::Move { at: At { frame: 1, x: 4.0, y: 5.0 }, modifiers: Modifiers::default() })
        );
    }

    #[test]
    fn what_is_not_known_is_ignored_and_what_is_wrong_is_not() {
        assert_eq!(read(json!({"type": "touch", "contact": 1})), Ok(None));
        assert_eq!(read(json!({"type": "press", "frame": 1, "x": 0, "y": 0, "button": "sixth"})), Ok(None));
        assert_eq!(
            read(json!({"type": "focus", "focused": true, "why": "x"})),
            Ok(Some(InputEvent::Focus { focused: true }))
        );
        assert!(read(json!({"type": "focus"})).is_err());
        assert!(InputEvent::read(b"no").is_err());
    }
}
