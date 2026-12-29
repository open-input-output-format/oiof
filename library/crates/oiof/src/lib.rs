//! OIOF, Open Input/Output Format: how a program declares its inputs and
//! outputs, what each piece of data carries, and what is delivered when the
//! receiver is slower than the sender. Nothing here knows how data travels.

mod port;
mod positions;
mod send_queue;

pub use port::{Direction, Kind, Port};
pub use positions::Positions;
pub use send_queue::{Overflow, SendQueue};

/// The version of the format.
pub const VERSION: u64 = 1;

/// A piece of data to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datum<Data> {
    /// Microseconds of a monotonic clock of the sender.
    pub time: u64,
    pub data: Data,
    /// How many samples it has; only in `samples`.
    pub count: u64,
    /// Whether it can be read without those before; only in `samples`.
    pub independent: bool,
}

impl<Data> Datum<Data> {
    /// Of a port of `state` or `events`.
    pub fn new(time: u64, data: Data) -> Self {
        Self { time, data, count: 1, independent: true }
    }

    pub fn samples(time: u64, data: Data, count: u64, independent: bool) -> Self {
        Self { time, data, count, independent }
    }
}

/// A piece of data as it is delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item<Data> {
    pub time: u64,
    pub data: Data,
    /// Only in `samples`.
    pub samples: Option<Samples>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Samples {
    /// The number of the first one since the delivery started, counting
    /// those that were discarded.
    pub position: u64,
    pub count: u64,
    pub independent: bool,
}
