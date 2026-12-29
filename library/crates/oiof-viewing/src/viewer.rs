//! The side of the viewer: it finds the program, launching it if needed,
//! gives it what the user does, and keeps its last image.

use crate::{in_a_thread, Picture};
use oiof::{Datum, Port};
use oiof_interface::{self as interface, Area, Caret, Cursor, Size};
use oiof_opcp::{
    now, Address, Data, Desktop, Destination, End as LinkEnd, Input, Link, Mappings, Output, Party, ProgramId, Reason,
    Refused,
};
use serde_json::json;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::mpsc;

/// Most of what the user does that waits for a program that is busy.
const MAX_WAITING: u64 = 10_000;
/// How long it waits, when it ends, to tell the program.
const PATIENCE: Duration = Duration::from_millis(500);

/// What happens to what is looked at. It comes in the thread of the calls.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    /// There is a new image in [`Viewer::picture`].
    Image,
    /// The CSS name of the shape of the pointer over it.
    Cursor(String),
    /// Where text is being written, in pixels of the image, or none if it is
    /// not: only while it is are input methods of use.
    Caret(Option<Area>),
    /// A text for the clipboard, if the keyboard is of the program.
    Copy(String),
    /// It is not seen any more, and why.
    Ended(End),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// The program ended.
    Exited,
    /// Someone else looks at it now.
    Replaced,
    /// It was never found, or stopped without a word.
    Lost(String),
}

/// Who looks, at what and how.
#[derive(Debug)]
pub struct Options {
    pub desktop: Desktop,
    /// The program that looks, to publish itself.
    pub from: ProgramId,
    pub program: ProgramId,
    /// An instance of it; without one, the first that started, or a new one.
    pub instance: Option<String>,
    pub size: Size,
}

#[derive(Debug)]
enum Command {
    Resize(Size),
    Input(interface::InputEvent),
}

/// A program that is looked at, until this is dropped.
#[derive(Debug)]
pub struct Viewer {
    commands: mpsc::UnboundedSender<Command>,
    picture: Arc<Mutex<Picture>>,
}

fn locked(picture: &Mutex<Picture>) -> MutexGuard<'_, Picture> {
    picture.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Viewer {
    pub fn open(options: Options, tell: impl Fn(Update) + Send + Sync + 'static) -> io::Result<Self> {
        let (commands, received) = mpsc::unbounded_channel();
        let picture = Arc::<Mutex<Picture>>::default();
        let kept = picture.clone();
        in_a_thread("oiof-viewer", move || async move {
            let tell: Tell = Arc::new(tell);
            if let Some(end) = look(options, kept, tell.clone(), received).await {
                tell(Update::Ended(end));
            }
        })?;
        Ok(Self { commands, picture })
    }

    /// The last image.
    pub fn picture(&self) -> MutexGuard<'_, Picture> {
        locked(&self.picture)
    }

    pub fn resize(&self, size: Size) {
        let _ = self.commands.send(Command::Resize(size));
    }

    /// Something that the user does. The places are of the image that was
    /// shown: [`Picture::frame`] and [`Picture::place`].
    pub fn input(&self, event: interface::InputEvent) {
        let _ = self.commands.send(Command::Input(event));
    }
}

type Tell = Arc<dyn Fn(Update) + Send + Sync>;

/// Looks until the program ends or nobody wants to look any more; then,
/// nothing to tell.
async fn look(
    options: Options,
    picture: Arc<Mutex<Picture>>,
    tell: Tell,
    mut commands: mpsc::UnboundedReceiver<Command>,
) -> Option<End> {
    let manifest = json!({"id": options.from.as_str(), "name": "Viewer"});
    let (party, _) = match Party::publish(options.desktop, manifest, Vec::new()) {
        Ok(party) => party,
        Err(error) => return Some(End::Lost(error.to_string())),
    };
    let to = match options.instance {
        Some(instance) => Destination::instance(options.program, instance),
        None => Destination::program(options.program),
    };
    let mut size = options.size;
    let mut finding = Box::pin(party.ports(&to));
    let found = loop {
        tokio::select! {
            found = &mut finding => break found,
            // What is done before there is anything to see does nothing.
            next = commands.recv() => match next {
                Some(Command::Resize(new)) => size = new,
                Some(Command::Input(_)) => {}
                None => return None,
            },
        }
    };
    drop(finding);
    let end = match found {
        Ok((address, ports)) => show(&party, &address, &ports, size, picture, tell, &mut commands).await,
        Err(Refused::Unreachable) => Some(End::Lost("it is not running and cannot be launched".into())),
        Err(Refused::Error(code)) if code == "unsupported" => Some(End::Lost("it does not let itself be seen".into())),
        Err(refused) => Some(End::Lost(format!("{refused:?}"))),
    };
    party.exit(PATIENCE).await;
    end
}

/// The links with a program, once it is seen.
struct Links<'a> {
    party: &'a Party,
    address: &'a Address,
    ports: &'a [Port],
    image: &'a Port,
}

impl Links<'_> {
    async fn output(&self, type_url: &str) -> Option<Output> {
        let port = interface::port_of(self.ports, type_url, &self.image.name)?;
        match self.party.connect(self.address, port, MAX_WAITING).await {
            Ok(Link::Output(output)) => Some(output),
            _ => None,
        }
    }

    async fn input(&self, port: Option<&Port>) -> Option<Input> {
        match self.party.connect(self.address, port?, 0).await {
            Ok(Link::Input(input)) => Some(input),
            _ => None,
        }
    }
}

async fn show(
    party: &Party,
    address: &Address,
    ports: &[Port],
    mut size: Size,
    picture: Arc<Mutex<Picture>>,
    tell: Tell,
    commands: &mut mpsc::UnboundedReceiver<Command>,
) -> Option<End> {
    let Some(image) = ports.iter().find(|port| port.type_url == interface::IMAGE) else {
        return Some(End::Lost("it has nothing to be seen".into()));
    };
    let links = Links { party, address, ports, image };
    // The size goes first, so that the first image has it.
    let sizes = links.output(interface::IMAGE_SIZE).await;
    let send_size = |size: Size| {
        if let Some(sizes) = sizes.as_ref().filter(|_| size.is_valid()) {
            let _ = sizes.send(Datum::new(now(), interface::write(&size).into()));
        }
    };
    send_size(size);
    if let Some(sizes) = &sizes {
        sizes.idle().await;
    }
    let mut images = match party.connect(address, image, 0).await {
        Ok(Link::Input(images)) => images,
        Ok(Link::Output(_)) => return Some(End::Lost("its image is an input".into())),
        Err(refused) => return Some(End::Lost(format!("{refused:?}"))),
    };
    if let Some(mut cursors) = links.input(interface::port_of(ports, interface::CURSOR, &image.name)).await {
        let tell = tell.clone();
        tokio::spawn(async move {
            while let Ok(delivery) = cursors.next().await {
                if let Some(Cursor { cursor }) = json_of(&delivery.items[0].data) {
                    tell(Update::Cursor(cursor));
                }
            }
        });
    }
    if let Some(mut carets) = links.input(interface::port_of(ports, interface::CARET, &image.name)).await {
        let tell = tell.clone();
        tokio::spawn(async move {
            while let Ok(delivery) = carets.next().await {
                if let Some(Caret { area }) = json_of(&delivery.items[0].data) {
                    tell(Update::Caret(area));
                }
            }
        });
    }
    if let Some(mut copies) = links.input(ports.iter().find(|port| port.type_url == interface::COPIED)).await {
        let tell = tell.clone();
        tokio::spawn(async move {
            while let Ok(delivery) = copies.next().await {
                for item in &delivery.items {
                    if let Some(interface::Copied { text }) = json_of(&item.data) {
                        tell(Update::Copy(text));
                    }
                }
            }
        });
    }
    let mut input = links.output(interface::INPUT).await;
    let mut mappings = Mappings::default();
    let mut had = None;
    let mut focused = false;
    loop {
        tokio::select! {
            delivery = images.next() => {
                let delivery = match delivery {
                    Ok(delivery) => delivery,
                    Err(LinkEnd::Closed(Reason::Replaced)) => return Some(End::Replaced),
                    Err(LinkEnd::Closed(_)) => return Some(End::Exited),
                    Err(LinkEnd::Lost) => return Some(End::Lost("it stopped without a word".into())),
                };
                let mut picture = locked(&picture);
                if picture.take(&delivery.items[0].data, &mut mappings, had).is_none() {
                    drop(picture);
                    had = None;
                    delivery.refuse();
                    continue;
                }
                had = Some(picture.frame);
                drop(picture);
                // Answered now: the program can paint there again.
                drop(delivery);
                tell(Update::Image);
            }
            next = commands.recv() => match next {
                None => return None,
                Some(Command::Resize(new)) => {
                    if new != size {
                        size = new;
                        send_size(size);
                    }
                }
                Some(Command::Input(event)) => {
                    if let interface::InputEvent::Focus { focused: now } = &event {
                        focused = *now;
                    }
                    let datum = |event: &interface::InputEvent| Datum::new(now(), interface::write(event).into());
                    let is_lost = input.as_ref().is_some_and(|input| input.send(datum(&event)).is_err());
                    if is_lost {
                        // The program was busy for too long: it starts again
                        // from nothing held.
                        input = links.output(interface::INPUT).await;
                        if let Some(input) = input.as_ref().filter(|_| focused) {
                            let _ = input.send(datum(&interface::InputEvent::Focus { focused }));
                        }
                    }
                }
            },
        }
    }
}

fn json_of<Value: for<'a> serde::Deserialize<'a>>(data: &Data) -> Option<Value> {
    interface::read(&data.read().ok()?).ok()
}
