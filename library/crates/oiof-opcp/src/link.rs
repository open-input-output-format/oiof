//! The two ends of a link, as those that use them have them.

use crate::canvas::{Reading, Source};
use crate::messages::Reason;
use crate::party::Shared;
use crate::{Address, Data};
use oiof::{Datum, Item, Kind, Port, SendQueue};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::{mpsc, oneshot, watch, Notify};

/// Why there is no more in a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// One of the parties said so.
    Closed(Reason),
    /// The other party ended or cannot be reached.
    Lost,
}

/// A link, from the side where it was opened: an output of the program is an
/// input of its client.
#[derive(Debug)]
pub enum Link {
    Input(Input),
    Output(Output),
}

/// What waits to be sent through a link.
#[derive(Debug)]
pub(crate) struct Queue {
    pub waiting: Mutex<State>,
    pub news: Notify,
}

/// A canvas that is given through a link.
#[derive(Debug)]
pub(crate) struct Shown {
    source: Source,
    /// The version that was delivered last.
    seen: u64,
    /// The one on its way.
    reading: Option<Reading>,
    failed_before: bool,
}

#[derive(Debug)]
pub(crate) struct State {
    pub items: SendQueue<Data>,
    /// Where the value is, if it is not sent piece by piece.
    pub shown: Option<Shown>,
    /// Some are on their way.
    pub sending: bool,
    /// End the link when nothing waits.
    pub closing: Option<Reason>,
}

impl State {
    /// What goes next in one call: the oldest that wait while `fits` says so,
    /// or what is on the canvas now.
    pub fn take(&mut self, fits: impl FnMut(&Data) -> bool) -> Vec<Item<Data>> {
        let items = match &mut self.shown {
            None => self.items.take(fits),
            Some(shown) => {
                shown.reading = shown.source.read(shown.seen);
                let item = |reading: &Reading| Item { time: reading.time, data: reading.data.clone(), samples: None };
                shown.reading.iter().map(item).collect()
            }
        };
        self.sending = !items.is_empty();
        items
    }

    /// What was taken last was delivered.
    pub fn delivered(&mut self) {
        match &mut self.shown {
            None => self.items.delivered(),
            Some(shown) => {
                if let Some(reading) = shown.reading.take() {
                    shown.seen = reading.version;
                }
                shown.failed_before = false;
            }
        }
    }

    /// What was taken last was not delivered: whether it can go on.
    pub fn failed(&mut self) -> bool {
        match &mut self.shown {
            None => self.items.failed(),
            Some(shown) => {
                shown.reading = None;
                !std::mem::replace(&mut shown.failed_before, true)
            }
        }
    }

    /// The link ended: nobody reads the canvas through it.
    pub fn stop(&mut self) {
        self.shown = None;
    }

    fn is_idle(&self) -> bool {
        let waits = match &self.shown {
            None => !self.items.is_empty(),
            Some(shown) => shown.source.has_other_than(shown.seen),
        };
        !self.sending && !waits
    }
}

impl Queue {
    pub fn new(port: &Port, limit: u64) -> Self {
        let state = State { items: SendQueue::new(port.kind, limit), shown: None, sending: false, closing: None };
        Self { waiting: Mutex::new(state), news: Notify::new() }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Gives what is on a canvas from now on.
    fn show(self: &Arc<Self>, source: &Source) {
        let shown = Shown { source: source.clone(), seen: 0, reading: None, failed_before: false };
        self.state().shown = Some(shown);
        source.tell(self);
    }

    pub fn close(&self, reason: Reason) {
        self.state().closing.get_or_insert(reason);
        self.news.notify_waiters();
        self.news.notify_one();
    }
}

/// The end of a link through which data is sent. Dropping it ends the link
/// once all is delivered.
#[derive(Debug)]
pub struct Output {
    pub(crate) shared: Arc<Shared>,
    pub(crate) link: String,
    pub(crate) port: Port,
    pub(crate) other: Address,
    pub(crate) queue: Arc<Queue>,
    pub(crate) end: watch::Receiver<Option<End>>,
}

impl Output {
    pub fn port(&self) -> &Port {
        &self.port
    }

    /// Who is at the other end.
    pub fn other(&self) -> &Address {
        &self.other
    }

    /// Leaves it to be delivered by the rules of the kind of the port.
    pub fn send(&self, datum: Datum<Data>) -> Result<(), End> {
        if let Some(end) = self.end.borrow().clone() {
            return Err(end);
        }
        if self.queue.state().items.push(datum).is_err() {
            self.shared.close(&self.link, Reason::Overflow);
            return Err(End::Closed(Reason::Overflow));
        }
        self.queue.news.notify_one();
        Ok(())
    }

    /// Gives what is on a canvas, now and every time it is painted, instead
    /// of what is sent. Only in a port of `state`; whether it is.
    pub fn show(&self, source: &Source) -> bool {
        let is_state = self.port.kind == Kind::State;
        if is_state {
            self.queue.show(source);
        }
        is_state
    }

    /// Some samples were missing already when they came here.
    pub fn skip(&self, count: u64) {
        self.queue.state().items.skip(count);
    }

    /// Waits until nothing waits nor is on its way, or the link ends: the
    /// memory that was sent can be written again.
    pub async fn idle(&self) {
        let mut end = self.end.clone();
        loop {
            let changed = self.shared.delivered.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let state = self.queue.state();
                if state.is_idle() || end.borrow().is_some() {
                    return;
                }
            }
            tokio::select! {
                () = changed => {}
                _ = end.changed() => {}
            }
        }
    }

    /// Waits until the link ends.
    pub async fn ended(&self) -> End {
        ended(self.end.clone()).await
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.queue.close(Reason::Done);
    }
}

pub(crate) async fn ended(mut end: watch::Receiver<Option<End>>) -> End {
    match end.wait_for(Option::is_some).await {
        Ok(end) => end.clone().unwrap_or(End::Lost),
        Err(_) => End::Lost,
    }
}

/// The end of a link through which data comes. Dropping it ends the link.
#[derive(Debug)]
pub struct Input {
    pub(crate) shared: Arc<Shared>,
    pub(crate) link: String,
    pub(crate) port: Port,
    pub(crate) other: Address,
    pub(crate) deliveries: mpsc::UnboundedReceiver<Delivery>,
    pub(crate) end: watch::Receiver<Option<End>>,
}

impl Input {
    pub fn port(&self) -> &Port {
        &self.port
    }

    pub fn other(&self) -> &Address {
        &self.other
    }

    /// What comes next, or why nothing more will.
    pub async fn next(&mut self) -> Result<Delivery, End> {
        match self.deliveries.recv().await {
            Some(delivery) => Ok(delivery),
            None => Err(ended(self.end.clone()).await),
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.shared.close(&self.link, Reason::Done);
    }
}

/// Some data. The sender sends no more until this is dropped, and does not
/// change what it shared.
#[derive(Debug)]
pub struct Delivery {
    pub items: Vec<Item<Data>>,
    pub(crate) answer: Option<oneshot::Sender<bool>>,
}

impl Delivery {
    /// The data is not what the definition of its type says.
    pub fn refuse(mut self) {
        if let Some(answer) = self.answer.take() {
            let _ = answer.send(false);
        }
    }
}

impl Drop for Delivery {
    fn drop(&mut self) {
        if let Some(answer) = self.answer.take() {
            let _ = answer.send(true);
        }
    }
}
