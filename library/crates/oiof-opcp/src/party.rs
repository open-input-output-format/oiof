//! A program that takes part: it publishes an instance, takes the calls of
//! others and makes its own.

use crate::link::{ended, Delivery, End, Input, Link, Output, Queue};
use crate::messages::{self, Address, Close, Connect, Hold, List, Listed, Reason};
use crate::Data;
use oiof::{Direction, Port, VERSION};
use opcp_core::{Call, Destination, Error, ErrorCode, Manifest, Object, Op, ProgramId, Receiver, Reply, SendError};
use opcp_desktop::{Caller, ClientError, Desktop, IncomingCall, IncomingDeliver, Limits, OutgoingReply};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch, Notify};
use tokio::task::JoinHandle;

/// How long a program waits for the `port_hold` of a client that connects.
const HOLD_WAIT: Duration = Duration::from_secs(5);
/// How long a client waits to hold again, if it still has links.
const HOLD_AGAIN: Duration = Duration::from_millis(20);
/// Most calls that are served at once: each link can have one, unanswered
/// while its receiver is busy, and each client holds another.
const MAX_CALLS: usize = 1024;
/// Most items in one call.
const MAX_ITEMS: usize = 1000;

/// The clock of this party, in microseconds: the same for all its ports.
pub fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    u64::try_from(START.get_or_init(Instant::now).elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// A port that is offered.
#[derive(Debug, Clone)]
pub struct Offer {
    pub port: Port,
    /// Most links at once; none, as many as come.
    pub max_links: Option<usize>,
    /// Whether, when there are no more, a new one takes the place of the
    /// oldest instead of being refused.
    pub replaces: bool,
    /// Most events, or samples, that wait for each client.
    pub limit: u64,
}

impl Offer {
    pub fn new(port: Port) -> Self {
        Self { port, max_links: None, replaces: false, limit: MAX_WAITING }
    }
}

const MAX_WAITING: u64 = 100_000;

/// An operation of the program, not of its ports, that someone calls. Without
/// an answer, it fails.
#[derive(Debug)]
pub struct Request {
    pub operation: String,
    pub arguments: Object,
    answer: oneshot::Sender<Result<Object, Error>>,
}

impl Request {
    pub fn answer(self, result: Object) {
        let _ = self.answer.send(Ok(result));
    }

    /// It was not done.
    pub fn refuse(self, why: &str) {
        let _ = self.answer.send(Err(Error::failed(why)));
    }
}

/// A client opened a link with a port that is offered.
pub type Opened = Link;

/// Why a program could not be asked, or did not accept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    Unreachable,
    /// The versions of the format that it has.
    Versions(Vec<u64>),
    /// The code of its error.
    Error(String),
}

#[derive(Debug)]
struct Entry {
    port: Port,
    other: Address,
    /// Opened by this party.
    ours: bool,
    /// Its order among those that were opened.
    number: u64,
    end: watch::Sender<Option<End>>,
    way: Way,
}

#[derive(Debug)]
enum Way {
    /// Data comes.
    In(mpsc::UnboundedSender<Delivery>),
    /// Data goes.
    Out(Arc<Queue>),
}

#[derive(Debug, Default)]
struct Links {
    open: HashMap<String, Entry>,
    opened: u64,
    /// Those that ended here, while the other party does not know it.
    leaving: usize,
    /// The clients that hold.
    held_by: HashSet<Address>,
    /// The programs that this party holds.
    holding: HashSet<Address>,
}

impl Links {
    fn has(&self, other: &Address, ours: bool) -> bool {
        self.open.values().any(|entry| entry.ours == ours && entry.other == *other)
    }
}

#[derive(Debug)]
pub(crate) struct Shared {
    desktop: Desktop,
    address: Address,
    manifest: Manifest,
    offers: Mutex<Vec<Offer>>,
    links: Mutex<Links>,
    /// One client at a time is accepted, so that the links of a port are
    /// counted right.
    accepting: Mutex<()>,
    /// A link ended or a client held.
    changed: Notify,
    /// Something was delivered.
    pub delivered: Notify,
    opened: mpsc::UnboundedSender<Opened>,
    /// Who does the operations of the program, if it has any.
    requests: Option<mpsc::UnboundedSender<Request>>,
    runtime: Handle,
}

fn locked<Kept>(kept: &Mutex<Kept>) -> MutexGuard<'_, Kept> {
    kept.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A program that offers ports, uses those of others, or both.
#[derive(Debug)]
pub struct Party {
    shared: Arc<Shared>,
    serving: JoinHandle<()>,
}

impl Party {
    /// Publishes an instance of the program of `manifest`. The links that
    /// clients open with what is offered come through the receiver. Within
    /// a Tokio runtime.
    pub fn publish(
        desktop: Desktop,
        manifest: Value,
        offers: Vec<Offer>,
    ) -> io::Result<(Self, mpsc::UnboundedReceiver<Opened>)> {
        Self::publish_with_operations(desktop, manifest, offers, None)
    }

    /// As [`Party::publish`], for a program whose manifest has operations of
    /// its own, which go to `requests`.
    pub fn publish_with_operations(
        desktop: Desktop,
        manifest: Value,
        offers: Vec<Offer>,
        requests: Option<mpsc::UnboundedSender<Request>>,
    ) -> io::Result<(Self, mpsc::UnboundedReceiver<Opened>)> {
        let manifest = if offers.is_empty() { manifest } else { messages::with_operations(manifest) };
        let manifest = Manifest::from_json(&manifest)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.to_string()))?;
        let instance = desktop.publish(&manifest.id)?;
        let (opened, opens) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            address: Address { program: manifest.id.as_str().into(), instance: instance.id().into() },
            desktop,
            manifest,
            offers: Mutex::new(offers),
            links: Mutex::default(),
            accepting: Mutex::default(),
            changed: Notify::new(),
            delivered: Notify::new(),
            opened,
            requests,
            runtime: Handle::current(),
        });
        let calls = Arc::new(Calls(shared.clone()));
        let limits = Limits {
            max_body: 2 * messages::MAX_BYTES as u64,
            max_connections: MAX_CALLS,
            max_handles: messages::MAX_HANDLES,
        };
        let serving = tokio::spawn(async move {
            if let Err(error) = instance.serve(calls, limits).await {
                eprintln!("oiof: no more calls can be taken: {error}");
            }
        });
        Ok((Self { shared, serving }, opens))
    }

    pub fn address(&self) -> &Address {
        &self.shared.address
    }

    /// Offers a port more.
    pub fn offer(&self, offer: Offer) {
        locked(&self.shared.offers).push(offer);
    }

    /// Stops offering a port, and ends its links.
    pub fn withdraw(&self, name: &str) {
        locked(&self.shared.offers).retain(|offer| offer.port.name != name);
        let links: Vec<String> = locked(&self.shared.links)
            .open
            .iter()
            .filter(|(_, entry)| !entry.ours && entry.port.name == name)
            .map(|(link, _)| link.clone())
            .collect();
        for link in links {
            self.shared.close(&link, Reason::PortRemoved);
        }
    }

    /// The ports of a program, and the instance that has them.
    pub async fn ports(&self, of: &Destination) -> Result<(Address, Vec<Port>), Refused> {
        let request = messages::request(messages::LIST, &List { version: VERSION });
        let (reached, reply) = self.shared.desktop.call(of, request, true).await.map_err(refused)?;
        let listed: Listed = serde_json::from_value(Value::Object(reply.result().clone())).unwrap_or_default();
        let address = Address { program: of.program.as_str().into(), instance: reached.instance };
        match (listed.ports, listed.versions) {
            (Some(ports), _) => Ok((address, messages::ports(ports))),
            (None, versions) => Err(Refused::Versions(versions.unwrap_or_default())),
        }
    }

    /// Opens a link with a port, of those that [`Party::ports`] gave.
    /// `limit` is how many events, or samples, wait, if it is an input.
    pub async fn connect(&self, of: &Address, port: &Port, limit: u64) -> Result<Link, Refused> {
        let shared = &self.shared;
        let to = of.destination().map_err(|error| Refused::Error(error.code.as_str().into()))?;
        let link = uuid::Uuid::new_v4().to_string();
        let direction = match port.direction {
            Direction::Out => Direction::In,
            Direction::In => Direction::Out,
        };
        // Data can come before the answer does.
        let end = shared.open(&link, port, of, true, direction, limit);
        let connect =
            Connect { version: VERSION, link: link.clone(), port: port.name.clone(), to: shared.address.clone() };
        let request = messages::request(messages::CONNECT, &connect);
        if let Err(error) = shared.desktop.call(&to, request, false).await {
            shared.end(&link, End::Lost);
            return Err(refused(error));
        }
        shared.hold(of.clone(), to);
        if let Link::Output(output) = &end {
            shared.start_sending(output);
        }
        Ok(end)
    }

    /// Ends all the links, once what waits is delivered, and stops being
    /// published; for as long as `patience`.
    pub async fn exit(self, patience: Duration) {
        let shared = &self.shared;
        {
            let links = locked(&shared.links);
            for entry in links.open.values() {
                if let Way::Out(queue) = &entry.way {
                    queue.close(Reason::Exiting);
                }
            }
        }
        let inputs: Vec<String> = locked(&shared.links)
            .open
            .iter()
            .filter(|(_, entry)| matches!(entry.way, Way::In(_)))
            .map(|(link, _)| link.clone())
            .collect();
        for link in inputs {
            shared.close(&link, Reason::Exiting);
        }
        let _ = tokio::time::timeout(patience, async {
            loop {
                let changed = shared.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                let gone = {
                    let links = locked(&shared.links);
                    links.open.is_empty() && links.leaving == 0
                };
                if gone {
                    return;
                }
                changed.await;
            }
        })
        .await;
    }
}

impl Drop for Party {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

fn refused(error: SendError<ClientError>) -> Refused {
    match error {
        SendError::Rejected(error) => Refused::Error(error.code.as_str().into()),
        _ => Refused::Unreachable,
    }
}

impl Shared {
    fn open(
        self: &Arc<Self>,
        link: &str,
        port: &Port,
        other: &Address,
        ours: bool,
        direction: Direction,
        limit: u64,
    ) -> Link {
        let (end, ends) = watch::channel(None);
        let (shared, port, other) = (self.clone(), port.clone(), other.clone());
        let (way, made) = match direction {
            Direction::In => {
                let (came, deliveries) = mpsc::unbounded_channel();
                let link = link.to_string();
                let (port, other) = (port.clone(), other.clone());
                (Way::In(came), Link::Input(Input { shared, link, port, other, deliveries, end: ends }))
            }
            Direction::Out => {
                let queue = Arc::new(Queue::new(&port, limit));
                let link = link.to_string();
                let (port, other) = (port.clone(), other.clone());
                (Way::Out(queue.clone()), Link::Output(Output { shared, link, port, other, queue, end: ends }))
            }
        };
        let mut links = locked(&self.links);
        links.opened += 1;
        let number = links.opened;
        links.open.insert(link.into(), Entry { port, other, ours, number, end, way });
        made
    }

    fn start_sending(self: &Arc<Self>, output: &Output) {
        let Ok(to) = output.other.destination() else { return };
        let work = send(self.clone(), output.link.clone(), to, output.queue.clone(), output.end.clone());
        self.runtime.spawn(work);
    }

    /// The link is not open any more, for the one that has it here.
    fn end(&self, link: &str, end: End) -> Option<Address> {
        let entry = locked(&self.links).open.remove(link)?;
        entry.end.send_replace(Some(end));
        self.changed.notify_waiters();
        Some(entry.other)
    }

    /// Ends the link now, and tells the other party.
    pub fn close(self: &Arc<Self>, link: &str, reason: Reason) {
        let mut links = locked(&self.links);
        let Some(entry) = links.open.remove(link) else { return };
        links.leaving += 1;
        drop(links);
        entry.end.send_replace(Some(End::Closed(reason.clone())));
        self.changed.notify_waiters();
        let close = messages::request(messages::CLOSE, &Close { link: link.into(), reason });
        let shared = self.clone();
        self.runtime.spawn(async move {
            // If it does not take it, it ended the link too or is gone.
            if let Ok(to) = entry.other.destination() {
                let _ = shared.desktop.call(&to, close, false).await;
            }
            locked(&shared.links).leaving -= 1;
            shared.changed.notify_waiters();
        });
    }

    fn lose(&self, other: &Address, ours: bool) {
        let lost: Vec<String> = locked(&self.links)
            .open
            .iter()
            .filter(|(_, entry)| entry.ours == ours && entry.other == *other)
            .map(|(link, _)| link.clone())
            .collect();
        for link in lost {
            self.end(&link, End::Lost);
        }
    }

    /// Keeps a call pending in the program while there are links with it.
    fn hold(self: &Arc<Self>, other: Address, to: Destination) {
        if !locked(&self.links).holding.insert(other.clone()) {
            return;
        }
        let shared = self.clone();
        self.runtime.spawn(async move {
            loop {
                let hold = messages::request(messages::HOLD, &Hold { to: shared.address.clone() });
                let answered = shared.desktop.call(&to, hold, false).await.is_ok();
                {
                    let mut links = locked(&shared.links);
                    if !answered || !links.has(&other, true) {
                        links.holding.remove(&other);
                        break;
                    }
                }
                tokio::time::sleep(HOLD_AGAIN).await;
            }
            shared.lose(&other, true);
        });
    }

    fn accept(self: &Arc<Self>, caller: &Caller, connect: Connect) -> Result<(), Error> {
        if connect.version != VERSION {
            return Err(messages::error(messages::UNSUPPORTED_VERSION, "only version 1"));
        }
        is_from(caller, &connect.to)?;
        connect.to.destination()?;
        let offer = locked(&self.offers).iter().find(|offer| offer.port.name == connect.port).cloned();
        let offer = offer.ok_or_else(|| messages::error(messages::UNKNOWN_PORT, "there is no such port"))?;
        let _accepting = locked(&self.accepting);
        let mut same: Vec<(u64, String)> = Vec::new();
        {
            let links = locked(&self.links);
            if links.open.contains_key(&connect.link) {
                return Err(Error::invalid("that link is open already"));
            }
            for (link, entry) in links.open.iter().filter(|(_, entry)| !entry.ours) {
                if entry.port.name == offer.port.name {
                    same.push((entry.number, link.clone()));
                }
            }
        }
        if offer.max_links.is_some_and(|max_links| same.len() >= max_links) {
            same.sort();
            match same.first() {
                Some((_, oldest)) if offer.replaces => self.close(oldest, Reason::Replaced),
                _ => return Err(messages::error(messages::BUSY, "no more links with that port")),
            }
        }
        let link = self.open(&connect.link, &offer.port, &connect.to, false, offer.port.direction, offer.limit);
        if let Link::Output(output) = &link {
            self.start_sending(output);
        }
        let shared = self.clone();
        self.runtime.spawn(async move {
            tokio::time::sleep(HOLD_WAIT).await;
            if !locked(&shared.links).held_by.contains(&connect.to) {
                shared.lose(&connect.to, false);
            }
        });
        // If nobody takes it, it is dropped, which ends the link.
        let _ = self.opened.send(link);
        Ok(())
    }

    /// Answers when the client has no more links; if it is dropped before,
    /// the client is gone.
    async fn held(self: &Arc<Self>, client: Address) {
        struct Holding(Arc<Shared>, Address);
        impl Drop for Holding {
            fn drop(&mut self) {
                locked(&self.0.links).held_by.remove(&self.1);
                self.0.lose(&self.1, false);
            }
        }
        locked(&self.links).held_by.insert(client.clone());
        let holding = Holding(self.clone(), client);
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if !locked(&self.links).has(&holding.1, false) {
                return;
            }
            changed.await;
        }
    }

    async fn take(&self, request: IncomingCall) -> Result<(), Error> {
        let (_, arguments, marked) = request.into_parts();
        let link = arguments.get("link").and_then(Value::as_str).unwrap_or_default().to_string();
        let unknown = || messages::error(messages::UNKNOWN_LINK, "there is no such link");
        let (kind, came, end) = match locked(&self.links).open.get(&link) {
            Some(Entry { port, way: Way::In(came), end, .. }) => (port.kind, came.clone(), end.subscribe()),
            _ => return Err(unknown()),
        };
        let items = messages::items(arguments, marked, kind)?;
        let (answer, answered) = oneshot::channel();
        came.send(Delivery { items, answer: Some(answer) }).map_err(|_| unknown())?;
        drop(came);
        tokio::select! {
            taken = answered => match taken {
                Ok(true) => Ok(()),
                Ok(false) => Err(Error::invalid("the data is not what its type says")),
                Err(_) => Err(unknown()),
            },
            _ = ended(end) => Err(unknown()),
        }
    }
}

/// Whether `caller` can be who it says, as far as it can be known.
fn is_from(caller: &Caller, address: &Address) -> Result<(), Error> {
    match caller.peer.program.id() {
        Some(program) if program.as_str() != address.program => Err(Error::denied("the caller is another program")),
        _ => Ok(()),
    }
}

/// Sends what waits in a link, one call after another, until it ends.
async fn send(
    shared: Arc<Shared>,
    link: String,
    to: Destination,
    queue: Arc<Queue>,
    end: watch::Receiver<Option<End>>,
) {
    send_until_it_ends(&shared, &link, to, &queue, end).await;
    queue.state().stop();
    shared.delivered.notify_waiters();
}

async fn send_until_it_ends(
    shared: &Arc<Shared>,
    link: &str,
    to: Destination,
    queue: &Queue,
    end: watch::Receiver<Option<End>>,
) {
    loop {
        let (items, closing) = {
            let mut state = queue.state();
            let (mut bytes, mut handles, mut count) = (0, 0, 0);
            let items = state.take(|data| {
                count += 1;
                match data {
                    Data::Copied(data) => bytes += data.len(),
                    Data::Shared(_) => handles += 1,
                }
                count == 1 || (count <= MAX_ITEMS && bytes <= messages::MAX_BYTES && handles <= messages::MAX_HANDLES)
            });
            (items, state.closing.clone())
        };
        if items.is_empty() {
            shared.delivered.notify_waiters();
            if let Some(reason) = closing {
                return shared.close(link, reason);
            }
            tokio::select! {
                () = queue.news.notified() => continue,
                _ = ended(end.clone()) => return,
            }
        }
        let sent = tokio::select! {
            sent = put(shared, &to, link, items) => sent,
            _ = ended(end.clone()) => return,
        };
        match sent {
            Ok(()) => queue.state().delivered(),
            Err(Failure::Gone) => {
                shared.end(link, End::Lost);
            }
            Err(Failure::Refused) => {
                let goes_on = queue.state().failed();
                if !goes_on {
                    shared.close(link, Reason::Failed);
                }
            }
        }
    }
}

enum Failure {
    /// The link, or the other party, is not there.
    Gone,
    Refused,
}

async fn put(shared: &Shared, to: &Destination, link: &str, items: Vec<oiof::Item<Data>>) -> Result<(), Failure> {
    let request = in_one_call(items).and_then(|items| messages::put(link, &items)).map_err(|_| Failure::Refused)?;
    match shared.desktop.call(to, request, false).await {
        Ok(_) => Ok(()),
        Err(SendError::Unreachable) => Err(Failure::Gone),
        Err(SendError::Rejected(error)) if error.code == unknown_link() => Err(Failure::Gone),
        Err(_) => Err(Failure::Refused),
    }
}

/// What does not fit as a copy goes as memory.
fn in_one_call(mut items: Vec<oiof::Item<Data>>) -> io::Result<Vec<oiof::Item<Data>>> {
    for item in &mut items {
        if let Data::Copied(bytes) = &item.data {
            if bytes.len() > messages::MAX_BYTES {
                let mut memory = crate::Memory::new(bytes.len())?;
                memory.bytes().copy_from_slice(bytes);
                item.data = memory.data();
            }
        }
    }
    Ok(items)
}

fn unknown_link() -> ErrorCode {
    ErrorCode::from_program_code(messages::UNKNOWN_LINK)
}

/// What takes the calls.
struct Calls(Arc<Shared>);

impl Receiver<Caller, bytes::Bytes, OwnedFd> for Calls {
    fn implements(&self, _caller: &Caller, operation: &Op<'_>) -> bool {
        match operation {
            Op::Describe => true,
            Op::Call(name) => match name.as_str() {
                messages::PUT | messages::CLOSE => true,
                name => self.0.manifest.operation(name).is_some(),
            },
            _ => false,
        }
    }

    async fn describe(&self, _caller: &Caller) -> Result<Manifest, Error> {
        Ok(self.0.manifest.clone())
    }

    async fn deliver(&self, _caller: &Caller, _request: IncomingDeliver) -> Result<(), Error> {
        Err(Error::not_accepted("this program takes no content"))
    }

    async fn call(&self, caller: &Caller, request: IncomingCall) -> Result<OutgoingReply, Error> {
        let shared = &self.0;
        if request.operation().as_str() == messages::PUT {
            shared.take(request).await?;
            return Ok(serde_json::Map::new().into());
        }
        let arguments = Value::Object(request.arguments().clone());
        match request.operation().as_str() {
            messages::LIST => {
                let List { version } = messages::read(arguments)?;
                if version != VERSION {
                    return reply(&Listed { versions: Some(vec![VERSION]), ports: None });
                }
                let ports = locked(&shared.offers).iter().map(|offer| serde_json::json!(offer.port)).collect();
                return reply(&Listed { ports: Some(ports), versions: None });
            }
            messages::CONNECT => shared.accept(caller, messages::read(arguments)?)?,
            messages::CLOSE => {
                let Close { link, reason } = messages::read(arguments)?;
                shared
                    .end(&link, End::Closed(reason))
                    .ok_or_else(|| messages::error(messages::UNKNOWN_LINK, "there is no such link"))?;
            }
            messages::HOLD => {
                let Hold { to } = messages::read(arguments)?;
                is_from(caller, &to)?;
                shared.held(to).await;
            }
            operation => {
                let unsupported = || Error::unsupported("it has no such operation");
                let (answer, answered) = oneshot::channel();
                let request =
                    Request { operation: operation.to_string(), arguments: request.arguments().clone(), answer };
                shared.requests.as_ref().ok_or_else(unsupported)?.send(request).map_err(|_| unsupported())?;
                let result = answered.await.unwrap_or_else(|_| Err(Error::failed("the program did not do it")))?;
                return Reply::new(result).map_err(|error| Error::failed(error.to_string()));
            }
        }
        Ok(serde_json::Map::new().into())
    }
}

fn reply(result: &impl Serialize) -> Result<OutgoingReply, Error> {
    match serde_json::to_value(result) {
        Ok(Value::Object(result)) => Reply::new(result).map_err(|error| Error::failed(error.to_string())),
        _ => Err(Error::failed("the result is not an object")),
    }
}

/// The arguments of a call, only to be sure that they can go between threads.
const _: fn() = || {
    fn goes<Sent: Send>() {}
    goes::<Call<bytes::Bytes, OwnedFd>>();
    goes::<ProgramId>();
};
