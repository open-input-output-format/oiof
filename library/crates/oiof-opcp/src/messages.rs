//! The operations and their arguments, as `transports/opcp.md` says.

use crate::Data;
use oiof::{Item, Kind, Port, Samples};
use opcp_core::call::Marked;
use opcp_core::{Call, Content, Error, MediaType, Name, Object, Pointer, ProgramId};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::os::fd::OwnedFd;
use std::sync::Arc;

pub const LIST: &str = "port_list";
pub const CONNECT: &str = "port_connect";
pub const PUT: &str = "port_put";
pub const CLOSE: &str = "port_close";
pub const HOLD: &str = "port_hold";

pub const UNSUPPORTED_VERSION: &str = "unsupported_port_version";
pub const UNKNOWN_PORT: &str = "unknown_port";
pub const UNKNOWN_LINK: &str = "unknown_link";
pub const BUSY: &str = "busy";

/// What every receiver takes in one call.
pub const MAX_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_HANDLES: usize = 253;

/// An instance of a program.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Address {
    pub program: String,
    pub instance: String,
}

impl Address {
    pub fn destination(&self) -> Result<opcp_core::Destination, Error> {
        let program = ProgramId::new(self.program.clone()).map_err(|error| Error::invalid(error.to_string()))?;
        Ok(opcp_core::Destination::instance(program, self.instance.clone()))
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct List {
    pub version: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Listed {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ports: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub versions: Option<Vec<u64>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Connect {
    pub version: u64,
    pub link: String,
    pub port: String,
    pub to: Address,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Hold {
    pub to: Address,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Close {
    pub link: String,
    pub reason: Reason,
}

/// Why a link ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Done,
    Exiting,
    Replaced,
    PortRemoved,
    Overflow,
    Failed,
    #[serde(untagged)]
    Other(String),
}

impl Reason {
    /// Whether all the events, or the last value, were delivered before.
    pub fn is_complete(&self) -> bool {
        matches!(self, Self::Done | Self::Exiting)
    }
}

/// An item of `port_put`; `data` is a position in `attachments`.
#[derive(Debug, Serialize, Deserialize)]
struct Written {
    time: u64,
    data: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    position: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    independent: Option<bool>,
}

pub fn put(link: &str, items: &[Item<Data>]) -> std::io::Result<Call<bytes::Bytes, OwnedFd>> {
    let written: Vec<Written> = items
        .iter()
        .enumerate()
        .map(|(data, item)| Written {
            time: item.time,
            data,
            position: item.samples.map(|samples| samples.position),
            count: item.samples.map(|samples| samples.count),
            independent: item.samples.map(|samples| samples.independent),
        })
        .collect();
    let attachments = vec![Value::Null; items.len()];
    let mut call = request(PUT, &json!({"link": link, "items": written, "attachments": attachments}));
    for (index, item) in items.iter().enumerate() {
        let media_type = MediaType::parse("application/octet-stream").expect("a valid type");
        let content = match &item.data {
            Data::Copied(bytes) => Content::data(media_type, bytes.clone()),
            Data::Shared(file) => Content::handle(media_type, file.try_clone()?),
        };
        let place = Pointer::root().push("attachments").push(index.to_string());
        call = call.attach(place, content.expect("bytes are enough")).expect("the place is there");
    }
    Ok(call)
}

/// A `port_put` that came: the link and its items, whose kind is that of the
/// port.
pub fn items(
    mut arguments: Object,
    marked: Vec<Marked<bytes::Bytes, OwnedFd>>,
    kind: Kind,
) -> Result<Vec<Item<Data>>, Error> {
    let written: Vec<Written> = read(arguments.shift_remove("items").unwrap_or_default())?;
    if written.is_empty() || (kind == Kind::State && written.len() != 1) {
        return Err(Error::invalid("not that many items"));
    }
    let mut attached = BTreeMap::new();
    for Marked { pointer, content } in marked {
        if let [list, index] = pointer.tokens() {
            if list == "attachments" {
                let data = match content.into_bytes() {
                    Some(opcp_core::Bytes::Data(bytes)) => Data::Copied(bytes),
                    Some(opcp_core::Bytes::Handle(file)) => Data::Shared(Arc::new(file)),
                    _ => return Err(Error::invalid("an attachment without its bytes")),
                };
                attached.insert(index.to_string(), data);
            }
        }
    }
    let mut items = Vec::with_capacity(written.len());
    for item in written {
        let data = attached.get(&item.data.to_string()).cloned();
        let data = data.ok_or_else(|| Error::invalid("there is no such attachment"))?;
        let samples = match (kind, item.position, item.count, item.independent) {
            (Kind::Samples, Some(position), Some(count), Some(independent)) => {
                Some(Samples { position, count, independent })
            }
            (Kind::Samples, ..) => return Err(Error::invalid("samples say their position, count and independent")),
            _ => None,
        };
        items.push(Item { time: item.time, data, samples });
    }
    Ok(items)
}

pub fn read<Read: serde::de::DeserializeOwned>(value: Value) -> Result<Read, Error> {
    serde_json::from_value(value).map_err(|error| Error::invalid(error.to_string()))
}

pub fn request(operation: &str, arguments: &impl Serialize) -> Call<bytes::Bytes, OwnedFd> {
    let Ok(Value::Object(arguments)) = serde_json::to_value(arguments) else {
        unreachable!("the arguments are an object")
    };
    let name = Name::new(operation).expect("the names of the operations are valid");
    Call::new(name, arguments).expect("the fields are names")
}

/// An error of the program, by its code.
pub fn error(code: &str, why: &str) -> Error {
    Error::program(code, why).expect("the codes are names")
}

pub fn ports(listed: Vec<Value>) -> Vec<Port> {
    // One that is not understood does not hide the others.
    listed.into_iter().filter_map(|port| serde_json::from_value(port).ok()).collect()
}

/// `manifest` with the operations of a program that offers ports.
pub fn with_operations(mut manifest: Value) -> Value {
    let describe =
        |name: &str, what: &str| json!({"name": name, "description": what, "input_schema": {"type": "object"}});
    let mut all = vec![
        describe(LIST, "The inputs and outputs of the program, in OIOF."),
        describe(CONNECT, "Opens a link with a port."),
        describe(PUT, "Delivers data of a link."),
        describe(CLOSE, "Ends a link."),
        describe(HOLD, "Stays pending while the caller has links, so that each party knows when the other ends."),
    ];
    if let Some(Value::Array(own)) = manifest.get_mut("operations").map(Value::take) {
        // Its manifest can have them already, for when it is not running.
        let ours: Vec<Value> = all.iter().map(|operation| operation["name"].clone()).collect();
        all.extend(own.into_iter().filter(|operation| !ours.contains(&operation["name"])));
    }
    manifest["operations"] = all.into();
    manifest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_are_written_by_their_names_and_others_are_kept() {
        assert_eq!(serde_json::to_value(Reason::PortRemoved).unwrap(), json!("port_removed"));
        assert_eq!(serde_json::from_value::<Reason>(json!("exiting")).unwrap(), Reason::Exiting);
        let later = serde_json::from_value::<Reason>(json!("moved")).unwrap();
        assert_eq!(later, Reason::Other("moved".into()));
        assert!(!later.is_complete());
    }

    #[test]
    fn a_manifest_has_the_operations_once() {
        let own = json!({"id": "org.example.App", "operations": [{"name": "play"}]});
        let once = with_operations(own);
        assert_eq!(once["operations"].as_array().unwrap().len(), 6);
        assert_eq!(with_operations(once.clone()), once);
    }

    #[test]
    fn a_put_reads_as_it_was_written() {
        let samples = Samples { position: 2000, count: 100, independent: true };
        let sent = [Item { time: 5, data: Data::from("bytes"), samples: Some(samples) }];
        let (_, arguments, marked) = put("link", &sent).unwrap().into_parts();
        let came = items(arguments, marked, Kind::Samples).unwrap();
        assert_eq!((came[0].time, came[0].samples), (5, Some(samples)));
        assert_eq!(came[0].data.read().unwrap(), "bytes");
    }

    #[test]
    fn what_does_not_have_the_form_of_the_port_is_refused() {
        let item = || Item { time: 0, data: Data::from("a"), samples: None };
        let parts = |items: &[Item<Data>]| put("link", items).unwrap().into_parts();
        let (_, arguments, marked) = parts(&[item(), item()]);
        assert!(items(arguments, marked, Kind::State).is_err());
        let (_, arguments, marked) = parts(&[item()]);
        assert!(items(arguments, marked, Kind::Samples).is_err());
        let (_, arguments, _) = parts(&[item()]);
        assert!(items(arguments, Vec::new(), Kind::Events).is_err(), "its attachment did not come");
    }
}
