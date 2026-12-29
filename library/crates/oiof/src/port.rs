use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Where the data goes, seen from the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    In,
    Out,
}

/// What is delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// The current value.
    State,
    /// All of them, in order.
    Events,
    /// Those that would not come late, in order.
    Samples,
}

/// An input or an output of a program. Fields that are not known are ignored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Port {
    pub name: String,
    pub direction: Direction,
    pub kind: Kind,
    /// What the data is: the URL of its definition.
    #[serde(rename = "type")]
    pub type_url: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub params: Map<String, Value>,
}

impl Port {
    pub fn new(name: &str, direction: Direction, kind: Kind, type_url: &str) -> Self {
        Self { name: name.into(), direction, kind, type_url: type_url.into(), params: Map::new() }
    }

    pub fn with(mut self, param: &str, value: impl Into<Value>) -> Self {
        self.params.insert(param.into(), value.into());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_port_is_written_as_the_format_says() {
        let port = Port::new("vibration", Direction::Out, Kind::Samples, "https://example.org/types/acceleration")
            .with("rate", 1000);
        let written = json!({"name": "vibration", "direction": "out", "kind": "samples",
            "type": "https://example.org/types/acceleration", "params": {"rate": 1000}});
        assert_eq!(serde_json::to_value(&port).unwrap(), written);
        assert_eq!(serde_json::from_value::<Port>(written).unwrap(), port);
    }

    #[test]
    fn a_field_that_is_not_known_is_ignored() {
        let written = json!({"name": "log", "direction": "in", "kind": "events", "type": "t", "later": 1});
        assert_eq!(
            serde_json::from_value::<Port>(written).unwrap(),
            Port::new("log", Direction::In, Kind::Events, "t")
        );
    }
}
