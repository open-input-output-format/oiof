//! The side of the program that is seen. It takes what happens with
//! [`Program::next`], when [`Program::ready`] says so, in the thread where it
//! does the rest, and never waits for the viewer.

use crate::in_a_thread;
use crate::sound::SoundRing;
use oiof::{Datum, Direction, Kind, Port};
use oiof_interface::{self as interface, Area, Caret, Cursor, Header, Size, HEADER};
pub use oiof_opcp::Request;
use oiof_opcp::{now, Canvas, Data, Delivery, Desktop, Input, Link, Offer, Output, Party, Source};
use rustix::event::{eventfd, poll, EventfdFlags, PollFd, PollFlags};
use serde_json::Value;
use std::collections::VecDeque;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, watch};

/// The names of its ports.
const IMAGE: &str = "main";
const COPY: &str = "copy";
const SOUND: &str = "sound";
/// Most pixels on a side.
pub const MAX_SIDE: u32 = 16384;
/// While the viewer is still reading, no more than one image in this
/// time: painting more would be for nobody.
const PACE: Duration = Duration::from_millis(16);
/// How long the program waits, when it ends, for what it sent to be taken.
const PATIENCE: Duration = Duration::from_secs(1);
/// How much sound waits for the listener, in parts of a second.
const SOUND_WAITS: u32 = 5;
/// How often what has been made of the sound is given.
const SOUND_LOOKED_FOR: Duration = Duration::from_millis(2);

/// What happens to the program.
#[derive(Debug)]
pub enum Event {
    /// Someone looks at it, with this room; or the room changed.
    Show(Size),
    /// Nobody looks at it any more: there is no need to paint.
    Hide,
    Input(interface::InputEvent),
    /// [`Program::begin`] gave nothing before, and now it can be tried again.
    CanPaint,
    /// Whether someone listens: while they do, the program does not play its
    /// sound by itself.
    Listening(bool),
    /// One of its own operations.
    Request(Request),
}

#[derive(Debug, Default)]
struct State {
    /// Each with the delivery that brought it, which is answered when all of
    /// its events are taken: a program that does not take them is not sent
    /// more.
    events: VecDeque<(Event, Option<Arc<Delivery>>)>,
    viewers: usize,
    listeners: usize,
    size: Option<Size>,
    painted: Option<Instant>,
    /// A [`Event::CanPaint`] is on its way.
    waits_to_paint: bool,
}

#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    ready: OwnedFd,
    source: Source,
    cursor: watch::Sender<String>,
    caret: watch::Sender<Caret>,
    /// The links through which what is copied goes.
    copies: Mutex<Vec<Output>>,
    sound: Option<SoundRing>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, state: &mut State, event: Event, from: Option<Arc<Delivery>>) {
        match (&event, state.events.back_mut()) {
            // The room that there was before does not matter any more.
            (Event::Show(size), Some((Event::Show(last), _))) => *last = *size,
            _ => state.events.push_back((event, from)),
        }
        let _ = rustix::io::write(&self.ready, &1u64.to_ne_bytes());
    }
}

/// What the program is and has, to publish it.
#[derive(Debug)]
pub struct Options {
    pub desktop: Desktop,
    /// Its OPCP manifest: `id` at least, and its own operations if it has.
    pub manifest: Value,
    /// The size to paint for the viewer without saying how much room
    /// there is.
    pub size: Size,
    /// Samples per second and channels of its sound, if it gives it.
    pub sound: Option<(u32, u32)>,
}

impl Options {
    pub fn new(manifest: Value) -> Self {
        let size = Size { width: 1280, height: 800, scale: 1.0 };
        Self { desktop: Desktop::default(), manifest, size, sound: None }
    }
}

/// A program that can be seen.
#[derive(Debug)]
pub struct Program {
    shared: Arc<Shared>,
    canvas: Mutex<Painted>,
    tasks: tokio::runtime::Handle,
    end: Mutex<Option<oneshot::Sender<()>>>,
    ended: Mutex<std::sync::mpsc::Receiver<()>>,
}

#[derive(Debug)]
struct Painted {
    canvas: Canvas,
    /// The size and number of the last image; 0, none.
    width: u32,
    height: u32,
    frame: u32,
}

/// Memory for an image, from [`Program::begin`].
#[derive(Debug)]
pub struct Memory {
    pub start: *mut u32,
    /// Whether all has to be painted, because there is nothing there.
    pub whole: bool,
}

impl Program {
    pub fn publish(options: Options) -> io::Result<Self> {
        let canvas = Canvas::new(HEADER + 4)?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State { size: Some(options.size), ..State::default() }),
            ready: eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?,
            source: canvas.source().clone(),
            cursor: watch::channel("default".into()).0,
            caret: watch::channel(Caret::default()).0,
            copies: Mutex::default(),
            sound: options.sound.map(|(rate, channels)| SoundRing::new(rate, channels)),
        });
        let (end, ends) = oneshot::channel();
        let (published, publishing) = std::sync::mpsc::channel();
        let (ending, ended) = std::sync::mpsc::channel::<()>();
        let served = shared.clone();
        in_a_thread("oiof-program", move || async move {
            // Closed when this ends.
            let _ending = ending;
            serve(served, options, &published, ends).await;
        })?;
        let tasks = publishing.recv().unwrap_or_else(|_| Err(io::Error::other("the thread ended")))?;
        let canvas = Mutex::new(Painted { canvas, width: 0, height: 0, frame: 0 });
        Ok(Self { shared, canvas, tasks, end: Mutex::new(Some(end)), ended: Mutex::new(ended) })
    }

    /// What to wait on: it can be read while there are events.
    pub fn ready(&self) -> BorrowedFd<'_> {
        self.shared.ready.as_fd()
    }

    /// Waits until there are events.
    pub fn wait(&self) -> io::Result<()> {
        loop {
            match poll(&mut [PollFd::new(&self.shared.ready, PollFlags::IN)], None) {
                Err(rustix::io::Errno::INTR) => {}
                waited => return Ok(waited.map(drop)?),
            }
        }
    }

    /// The next event, if there is one.
    pub fn next(&self) -> Option<Event> {
        let mut state = self.shared.state();
        let next = state.events.pop_front();
        if state.events.is_empty() {
            let _ = rustix::io::read(&self.shared.ready, &mut [0u8; 8]);
        }
        drop(state);
        next.map(|(event, _delivery)| event)
    }

    /// Memory of this size to paint an image on, with what was painted there
    /// the last time. None if nobody looks, or if they are still reading the
    /// last one and it is soon for another: then, on [`Event::CanPaint`].
    pub fn begin(&self, width: u32, height: u32) -> io::Result<Option<Memory>> {
        let sides = 1..=MAX_SIDE;
        if !sides.contains(&width) || !sides.contains(&height) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        {
            let mut state = self.shared.state();
            if state.viewers == 0 {
                return Ok(None);
            }
            let left = state.painted.and_then(|painted| PACE.checked_sub(painted.elapsed()));
            if let Some(left) = left.filter(|_| !self.shared.source.is_free()) {
                if !std::mem::replace(&mut state.waits_to_paint, true) {
                    let shared = self.shared.clone();
                    self.tasks.spawn(async move {
                        let _ = tokio::time::timeout(left, shared.source.free()).await;
                        let mut state = shared.state();
                        state.waits_to_paint = false;
                        shared.push(&mut state, Event::CanPaint, None);
                    });
                }
                return Ok(None);
            }
        }
        let mut painted = self.canvas.lock().unwrap_or_else(PoisonError::into_inner);
        let whole = (painted.width, painted.height) != (width, height);
        if whole {
            painted.canvas.resize(HEADER + width as usize * height as usize * 4)?;
            (painted.width, painted.height) = (width, height);
        }
        painted.canvas.start()?;
        let bytes = painted.canvas.bytes().ok_or(io::ErrorKind::Other)?;
        Ok(Some(Memory { start: bytes[HEADER..].as_mut_ptr().cast(), whole }))
    }

    /// Gives the image painted on the memory of [`Program::begin`], with the
    /// rows that changed: from which, and how many.
    pub fn end(&self, top: u32, rows: u32, scale: f64) {
        let mut painted = self.canvas.lock().unwrap_or_else(PoisonError::into_inner);
        let (width, height, since) = (painted.width, painted.height, painted.frame);
        let frame = since.checked_add(1).unwrap_or(1);
        let Some(bytes) = painted.canvas.bytes() else { return };
        // The header that is there says 0 if this memory was never painted.
        let is_new = bytes[..HEADER].iter().all(|byte| *byte == 0);
        let top = top.min(height);
        let header = Header {
            header: HEADER as u32,
            frame,
            width,
            height,
            scale: scale as f32,
            since: if is_new { 0 } else { since },
            top,
            rows: rows.min(height - top),
        };
        bytes[..HEADER].copy_from_slice(&header.write());
        painted.canvas.finish();
        painted.frame = frame;
        self.shared.state().painted = Some(Instant::now());
    }

    /// Paints an image of this size, if it can be now ([`Program::begin`]):
    /// `draw` gets the memory and whether it has to paint all, and says from
    /// which row it changed and how many. Whether it was painted.
    pub fn paint(&self, size: Size, draw: impl FnOnce(&mut [u32], bool) -> (u32, u32)) -> io::Result<bool> {
        let Some(memory) = self.begin(size.width, size.height)? else { return Ok(false) };
        // SAFETY: the memory has this size, is aligned (it starts 32 bytes
        // after a page does), and nobody else writes nor reads it until `end`.
        let pixels =
            unsafe { std::slice::from_raw_parts_mut(memory.start, size.width as usize * size.height as usize) };
        let (top, rows) = draw(pixels, memory.whole);
        self.end(top, rows, size.scale);
        Ok(true)
    }

    /// The CSS name of the shape of the pointer over it.
    pub fn cursor(&self, shape: &str) {
        self.shared.cursor.send_if_modified(|now| {
            let changes = now != shape;
            if changes {
                *now = shape.into();
            }
            changes
        });
    }

    /// Puts a text on the clipboard of the user.
    pub fn copy(&self, text: &str) {
        let data: Data = interface::write(&interface::Copied { text: text.into() }).into();
        // One that cannot keep more is ended there, and its viewer knows it.
        let mut copies = self.shared.copies.lock().unwrap_or_else(PoisonError::into_inner);
        copies.retain(|output| output.send(Datum::new(now(), data.clone())).is_ok());
    }

    /// Where text is being written, in pixels of the image, or none if it is
    /// not: the viewer offers its input methods only while it is.
    pub fn caret(&self, area: Option<Area>) {
        let caret = Caret { area };
        self.shared.caret.send_if_modified(|now| std::mem::replace(now, caret) != caret);
    }

    /// Gives samples of its sound, those of all the channels at each instant
    /// one after another, to the listeners. Called as they are made, from one
    /// thread, which can be that of the audio: it never waits, takes no lock
    /// and asks for no memory.
    pub fn sound(&self, samples: &[f32]) {
        if let Some(sound) = &self.shared.sound {
            sound.write(samples, now());
        }
    }

    /// Stops being seen and published, once the viewer knows it.
    pub fn close(&self) {
        let end = self.end.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(end) = end {
            let _ = end.send(());
            let ended = self.ended.lock().unwrap_or_else(PoisonError::into_inner);
            if ended.recv_timeout(PATIENCE * 2) == Err(RecvTimeoutError::Timeout) {
                eprintln!("oiof: the viewer was not told in time that the program ended");
            }
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        self.close();
    }
}

async fn serve(
    shared: Arc<Shared>,
    options: Options,
    published: &std::sync::mpsc::Sender<io::Result<tokio::runtime::Handle>>,
    mut end: oneshot::Receiver<()>,
) {
    let mut offers: Vec<Offer> = interface::image_ports(IMAGE).into_iter().map(Offer::new).collect();
    offers.push(Offer::new(Port::new(COPY, Direction::Out, Kind::Events, interface::COPIED)));
    if let Some((rate, channels)) = options.sound {
        let mut sound = Offer::new(interface::sound_port(SOUND, Direction::Out, rate, channels));
        sound.limit = u64::from(rate / SOUND_WAITS);
        offers.push(sound);
    }
    let (requests, mut received) = mpsc::unbounded_channel();
    let party = Party::publish_with_operations(options.desktop, options.manifest, offers, Some(requests));
    let (party, mut opened) = match party {
        Ok(party) => party,
        Err(error) => return drop(published.send(Err(error))),
    };
    let _ = published.send(Ok(tokio::runtime::Handle::current()));
    loop {
        tokio::select! {
            link = opened.recv() => match link {
                Some(Link::Output(output)) => give(&shared, output),
                Some(Link::Input(input)) => take(&shared, input),
                None => break,
            },
            Some(request) = received.recv() => shared.push(&mut shared.state(), Event::Request(request), None),
            _ = &mut end => break,
        }
    }
    party.exit(PATIENCE).await;
}

fn give(shared: &Arc<Shared>, output: Output) {
    let shared = shared.clone();
    match output.port().type_url.as_str() {
        interface::IMAGE => {
            output.show(&shared.source);
            tokio::spawn(async move {
                {
                    let mut state = shared.state();
                    state.viewers += 1;
                    if let Some(size) = state.size.filter(|_| state.viewers == 1) {
                        shared.push(&mut state, Event::Show(size), None);
                    }
                }
                output.ended().await;
                let mut state = shared.state();
                state.viewers -= 1;
                if state.viewers == 0 {
                    shared.push(&mut state, Event::Hide, None);
                }
            });
        }
        interface::CURSOR => {
            let to_send = |cursor: &String| interface::write(&Cursor { cursor: cursor.clone() });
            tokio::spawn(give_state(output, shared.cursor.subscribe(), to_send));
        }
        interface::CARET => {
            tokio::spawn(give_state(output, shared.caret.subscribe(), |caret: &Caret| interface::write(caret)));
        }
        interface::COPIED => shared.copies.lock().unwrap_or_else(PoisonError::into_inner).push(output),
        interface::SOUND => {
            tokio::spawn(async move { give_sound(&shared, &output).await });
        }
        _ => {}
    }
}

/// Gives a value now and each time that it changes.
async fn give_state<Value>(output: Output, mut values: watch::Receiver<Value>, write: impl Fn(&Value) -> Vec<u8>) {
    loop {
        let bytes = write(&values.borrow_and_update());
        if output.send(Datum::new(now(), bytes.into())).is_err() {
            return;
        }
        tokio::select! {
            changed = values.changed() => if changed.is_err() { return },
            _ = output.ended() => return,
        }
    }
}

/// Gives the sound as it is made. It looks for it instead of being told, so
/// that the thread that makes it does nothing but leave it.
async fn give_sound(shared: &Shared, output: &Output) {
    let Some(sound) = &shared.sound else { return };
    let mut next = sound.listen();
    listened(shared, 1);
    let mut ticks = tokio::time::interval(SOUND_LOOKED_FOR);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = ticks.tick() => {}
            _ = output.ended() => break,
        }
        let Some(block) = sound.read(next) else { continue };
        // What could not be kept until now is missing, and is told.
        output.skip(block.position - next);
        next = block.position + block.count;
        if output.send(Datum::samples(block.time, block.bytes.into(), block.count, true)).is_err() {
            break;
        }
    }
    sound.stop_listening();
    listened(shared, -1);
}

fn listened(shared: &Shared, more: isize) {
    let mut state = shared.state();
    let before = state.listeners > 0;
    state.listeners = state.listeners.saturating_add_signed(more);
    let is_listened = state.listeners > 0;
    if is_listened != before {
        shared.push(&mut state, Event::Listening(is_listened), None);
    }
}

fn take(shared: &Arc<Shared>, mut input: Input) {
    let shared = shared.clone();
    match input.port().type_url.as_str() {
        interface::IMAGE_SIZE => {
            tokio::spawn(async move {
                while let Ok(delivery) = input.next().await {
                    let size = delivery.items[0].data.read().ok();
                    let size = size.and_then(|bytes| interface::read::<Size>(&bytes).ok()).filter(Size::is_valid);
                    let Some(mut size) = size else {
                        delivery.refuse();
                        continue;
                    };
                    size.width = size.width.min(MAX_SIDE);
                    size.height = size.height.min(MAX_SIDE);
                    let mut state = shared.state();
                    if state.size.replace(size) != Some(size) && state.viewers > 0 {
                        shared.push(&mut state, Event::Show(size), None);
                    }
                }
            });
        }
        interface::INPUT => {
            tokio::spawn(async move {
                let mut is_used = false;
                while let Ok(delivery) = input.next().await {
                    let events: Result<Vec<_>, String> = delivery
                        .items
                        .iter()
                        .map(|item| interface::InputEvent::read(&item.data.read().map_err(|error| error.to_string())?))
                        .collect();
                    let Ok(events) = events else {
                        delivery.refuse();
                        continue;
                    };
                    let delivery = Arc::new(delivery);
                    let mut state = shared.state();
                    for event in events.into_iter().flatten() {
                        is_used = !matches!(event, interface::InputEvent::Focus { focused: false });
                        shared.push(&mut state, Event::Input(event), Some(delivery.clone()));
                    }
                }
                // What was held is not any more.
                if is_used {
                    let released = Event::Input(interface::InputEvent::Focus { focused: false });
                    shared.push(&mut shared.state(), released, None);
                }
            });
        }
        _ => {}
    }
}
