//! OIOF over OPCP. A [`Party`] publishes itself; it can offer ports, use
//! those of others, or both.

mod canvas;
mod data;
mod link;
mod messages;
mod party;

pub use canvas::{Canvas, Painting, Source};
pub use data::{Data, Mapping, Mappings, Memory};
pub use link::{Delivery, End, Input, Link, Output};
pub use messages::{Address, Reason};
pub use oiof;
pub use opcp_core::{Destination, Object, ProgramId};
pub use opcp_desktop::{Desktop, Env};
pub use party::{now, Offer, Opened, Party, Refused, Request};
