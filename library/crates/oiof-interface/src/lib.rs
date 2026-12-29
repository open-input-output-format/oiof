//! The interface types of OIOF, as `types/interface.md` and
//! `types/sound.md` define them: their names, their ports and their bytes.

mod image;
mod input;

pub use image::{Header, HEADER};
pub use input::{At, Button, InputEvent, Key, Modifiers};

use oiof::{Direction, Kind, Port};
use serde::{Deserialize, Serialize};

macro_rules! defined_in {
    ($file:literal, $name:literal) => {
        concat!("https://github.com/open-input-output-format/oiof/blob/main/types/", $file, "#", $name)
    };
}

pub const IMAGE: &str = defined_in!("interface.md", "image");
pub const IMAGE_SIZE: &str = defined_in!("interface.md", "image-size");
pub const INPUT: &str = defined_in!("interface.md", "input");
pub const CURSOR: &str = defined_in!("interface.md", "cursor");
pub const CARET: &str = defined_in!("interface.md", "caret");
pub const COPIED: &str = defined_in!("interface.md", "copy");
pub const SOUND: &str = defined_in!("sound.md", "sound");

/// The room there is for an image.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Size {
    pub width: u32,
    pub height: u32,
    /// Pixels per logical pixel.
    pub scale: f64,
}

impl Size {
    /// Whether it can be: from 1, and of a scale that is a number.
    pub fn is_valid(&self) -> bool {
        self.width > 0 && self.height > 0 && self.scale.is_finite() && self.scale > 0.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    /// The CSS name of the shape.
    pub cursor: String,
}

/// Where text is being written, for an input method to be next to it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Caret {
    /// None, no text is being written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<Area>,
}

/// A part of an image, in its pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Copied {
    pub text: String,
}

/// The bytes of any of the types that are JSON.
pub fn write(value: &impl Serialize) -> Vec<u8> {
    serde_json::to_vec(value).expect("the types can be written")
}

/// The value of those bytes, or why they are not one.
pub fn read<'a, Value: Deserialize<'a>>(bytes: &'a [u8]) -> Result<Value, String> {
    serde_json::from_slice(bytes).map_err(|error| error.to_string())
}

/// The ports of an image and of what goes with it, named after it.
pub fn image_ports(name: &str) -> [Port; 5] {
    let with_it = |suffix: &str, direction, kind, type_url| {
        Port::new(&format!("{name}_{suffix}"), direction, kind, type_url).with("image", name)
    };
    [
        Port::new(name, Direction::Out, Kind::State, IMAGE),
        with_it("size", Direction::In, Kind::State, IMAGE_SIZE),
        with_it("input", Direction::In, Kind::Events, INPUT),
        with_it("cursor", Direction::Out, Kind::State, CURSOR),
        with_it("caret", Direction::Out, Kind::State, CARET),
    ]
}

/// The port of `ports` that goes with an image, by its type.
pub fn port_of<'a>(ports: &'a [Port], type_url: &str, image: &str) -> Option<&'a Port> {
    ports.iter().find(|port| {
        port.type_url == type_url && port.params.get("image").and_then(|image| image.as_str()) == Some(image)
    })
}

pub fn sound_port(name: &str, direction: Direction, rate: u32, channels: u32) -> Port {
    Port::new(name, direction, Kind::Samples, SOUND).with("rate", rate).with("channels", channels)
}

/// The samples of a second and the channels of a port of sound.
pub fn sound_of(port: &Port) -> Option<(u32, u32)> {
    let number = |name: &str| {
        let number = u32::try_from(port.params.get(name)?.as_u64()?).ok()?;
        (number > 0).then_some(number)
    };
    (port.type_url == SOUND).then(|| Some((number("rate")?, number("channels")?)))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ports_of_an_image_say_which() {
        let mut ports = image_ports("left").to_vec();
        ports.extend(image_ports("right"));
        assert_eq!(port_of(&ports, INPUT, "right").unwrap().name, "right_input");
        assert_eq!(port_of(&ports, INPUT, "other"), None);
    }

    #[test]
    fn a_size_starts_at_one() {
        let size = |width, scale| Size { width, height: 1, scale };
        assert!(size(1, 1.0).is_valid());
        assert!(!size(0, 1.0).is_valid());
        assert!(!size(1, 0.0).is_valid());
        assert!(!size(1, f64::NAN).is_valid());
    }

    #[test]
    fn a_port_of_sound_says_its_rate_and_channels() {
        assert_eq!(sound_of(&sound_port("sound", Direction::Out, 48000, 2)), Some((48000, 2)));
        assert_eq!(sound_of(&sound_port("sound", Direction::Out, 0, 2)), None);
        assert_eq!(sound_of(&image_ports("main")[0]), None);
    }
}
