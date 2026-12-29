//! A `state` that lives in shared memory, such as an image: the program
//! writes on it in place, and the clients read that same memory.
//!
//! The program never waits for a client. If one is still reading,
//! [`Canvas::paint`] goes on in a copy and [`Canvas::try_paint`] gives
//! nothing. What was painted does not queue: a client that becomes free gets
//! what there is then, so one that hangs costs one copy and no more.

use crate::link::Queue;
use crate::{now, Data, Memory};
use std::io;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use tokio::sync::Notify;

/// The side that paints.
#[derive(Debug)]
pub struct Canvas {
    source: Source,
    /// The memory, while it is painted.
    painting: Option<Memory>,
}

/// What [`crate::Output::show`] takes, to give what is on a [`Canvas`].
#[derive(Debug, Clone)]
pub struct Source(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    /// A client stopped reading.
    freed: Notify,
}

#[derive(Debug)]
struct State {
    /// Taken away while it is being painted, so nobody starts reading it.
    current: Option<Memory>,
    /// Those reading what is current.
    readers: usize,
    /// What it was, and is still being read by some; by its number.
    old: Vec<(u64, Memory, usize)>,
    /// One that nobody reads, for the next copy: new memory is slower.
    spare: Option<Memory>,
    /// Which memory is current.
    number: u64,
    /// How many times it was painted.
    version: u64,
    /// It was not painted since it has this size.
    blank: bool,
    time: u64,
    copies: u64,
    queues: Vec<Weak<Queue>>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Canvas {
    /// Of this many bytes, all 0. Clients get nothing until it is painted.
    pub fn new(size: usize) -> io::Result<Self> {
        let state = State {
            current: Some(Memory::new(size)?),
            readers: 0,
            old: Vec::new(),
            spare: None,
            number: 0,
            version: 0,
            blank: true,
            time: 0,
            copies: 0,
            queues: Vec::new(),
        };
        let source = Source(Arc::new(Shared { state: Mutex::new(state), freed: Notify::new() }));
        Ok(Self { source, painting: None })
    }

    pub fn source(&self) -> &Source {
        &self.source
    }

    /// To paint on what there is. If a client is still reading it, on a copy.
    pub fn paint(&mut self) -> io::Result<Painting<'_>> {
        self.start()?;
        Ok(Painting(self))
    }

    /// To paint on what there is, unless a client is still reading it.
    /// [`Source::free`] says when it can be. With several clients, one that
    /// hangs would leave the others without anything new.
    pub fn try_paint(&mut self) -> Option<Painting<'_>> {
        if !self.source.is_free() {
            return None;
        }
        // Nobody reads it, so there is nothing to copy, and nothing fails.
        self.start().ok()?;
        Some(Painting(self))
    }

    /// As [`Canvas::paint`], for a caller that cannot keep a [`Painting`]: what is
    /// painted on [`Canvas::bytes`] is given with [`Canvas::finish`].
    pub fn start(&mut self) -> io::Result<()> {
        if self.painting.is_some() {
            return Ok(());
        }
        let mut state = self.source.0.state();
        let Some(mut memory) = state.current.take() else { return Err(io::Error::other("there is no memory")) };
        if state.readers > 0 {
            let spare = state.spare.take().filter(|spare| spare.size() == memory.size());
            let mut copy = match spare.map_or_else(|| Memory::new(memory.size()), Ok) {
                Ok(copy) => copy,
                Err(error) => {
                    state.current = Some(memory);
                    return Err(error);
                }
            };
            // The readers do not write, and nobody else paints.
            copy.bytes().copy_from_slice(memory.bytes());
            state.copies += 1;
            state.retire(memory);
            memory = copy;
        }
        drop(state);
        self.painting = Some(memory);
        Ok(())
    }

    /// Where to paint, between [`Canvas::start`] and [`Canvas::finish`].
    pub fn bytes(&mut self) -> Option<&mut [u8]> {
        self.painting.as_mut().map(Memory::bytes)
    }

    /// Gives the clients what was painted.
    pub fn finish(&mut self) {
        let Some(memory) = self.painting.take() else { return };
        let mut state = self.source.0.state();
        state.current = Some(memory);
        state.painted();
    }

    /// Changes its size: all of it is 0, and has to be painted whole.
    pub fn resize(&mut self, size: usize) -> io::Result<()> {
        let memory = Memory::new(size)?;
        self.painting = None;
        let mut state = self.source.0.state();
        if let Some(before) = state.current.replace(memory) {
            if state.readers > 0 {
                state.retire(before);
            }
        }
        state.spare = None;
        state.blank = true;
        Ok(())
    }

    /// How many times a client was still reading and it had to be copied.
    pub fn copies(&self) -> u64 {
        self.source.0.state().copies
    }
}

impl State {
    /// What was current is not any more, though some still read it.
    fn retire(&mut self, memory: Memory) {
        self.old.push((self.number, memory, self.readers));
        self.number += 1;
        self.readers = 0;
    }
}

/// What is being painted. The clients get it when this is dropped.
#[derive(Debug)]
pub struct Painting<'a>(&'a mut Canvas);

impl Deref for Painting<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.0.painting.as_ref().map_or(&[], Memory::as_slice)
    }
}

impl DerefMut for Painting<'_> {
    fn deref_mut(&mut self) -> &mut [u8] {
        self.0.bytes().unwrap_or_default()
    }
}

impl Drop for Painting<'_> {
    fn drop(&mut self) {
        self.0.finish();
    }
}

impl State {
    fn painted(&mut self) {
        self.version += 1;
        self.blank = false;
        self.time = now();
        self.queues.retain(|queue| {
            let queue = queue.upgrade();
            if let Some(queue) = &queue {
                queue.news.notify_one();
            }
            queue.is_some()
        });
    }
}

impl Source {
    /// Whether no client reads what there is.
    pub fn is_free(&self) -> bool {
        self.0.state().readers == 0
    }

    /// Waits until no client reads what there is.
    pub async fn free(&self) {
        loop {
            let freed = self.0.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            if self.is_free() {
                return;
            }
            freed.await;
        }
    }

    pub(crate) fn tell(&self, queue: &Arc<Queue>) {
        self.0.state().queues.push(Arc::downgrade(queue));
        queue.news.notify_one();
    }

    /// What there is, if it is not `seen`; it is not painted until the
    /// reading is dropped.
    pub(crate) fn read(&self, seen: u64) -> Option<Reading> {
        let mut state = self.0.state();
        if state.blank || state.version == seen {
            return None;
        }
        let data = state.current.as_ref()?.data();
        state.readers += 1;
        let (number, version, time) = (state.number, state.version, state.time);
        Some(Reading { shared: self.0.clone(), number, version, time, data })
    }

    pub(crate) fn has_other_than(&self, seen: u64) -> bool {
        let state = self.0.state();
        !state.blank && state.version != seen
    }
}

/// A client reads a memory of the canvas.
#[derive(Debug)]
pub(crate) struct Reading {
    shared: Arc<Shared>,
    number: u64,
    pub version: u64,
    pub time: u64,
    pub data: Data,
}

impl Drop for Reading {
    fn drop(&mut self) {
        let mut state = self.shared.state();
        if self.number == state.number {
            state.readers -= 1;
        } else if let Some(index) = state.old.iter().position(|(number, ..)| *number == self.number) {
            state.old[index].2 -= 1;
            if state.old[index].2 == 0 {
                let (_, memory, _) = state.old.swap_remove(index);
                state.spare = Some(memory);
            }
        }
        drop(state);
        self.shared.freed.notify_waiters();
    }
}
