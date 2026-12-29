//! Two or more parties in this process, or in others that are stopped and
//! killed.

use oiof_opcp::oiof::{Datum, Direction, Kind, Port, Positions};
use oiof_opcp::{
    now, Canvas, Data, Delivery, Desktop, Destination, End, Env, Input, Link, Mappings, Memory, Offer, Opened, Output,
    Party, ProgramId, Reason, Refused,
};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{sleep, timeout};

const PROGRAM: &str = "org.example.Program";

/// A place where only the parties of a test find each other.
struct Place(PathBuf);

impl Place {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!("oiof-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let place = std::env::temp_dir().join(name);
        std::fs::create_dir(&place).unwrap();
        std::fs::set_permissions(&place, std::fs::Permissions::from_mode(0o700)).unwrap();
        Self(place)
    }

    fn party(&self, program: &str, offers: Vec<Offer>) -> (Party, UnboundedReceiver<Opened>) {
        let mut env = Env::from_process();
        env.runtime_dir = Some(self.0.clone());
        Party::publish(Desktop::new(env), serde_json::json!({"id": program, "name": "Test"}), offers).unwrap()
    }

    fn run(&self, program: &str, words: &[&str]) -> Running {
        let mut child =
            Command::new(program).args(words).env("XDG_RUNTIME_DIR", &self.0).stdout(Stdio::piped()).spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap());
        let mut first = String::new();
        lines.read_line(&mut first).unwrap();
        Running { child, lines, first }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Running {
    child: Child,
    lines: BufReader<std::process::ChildStdout>,
    first: String,
}

impl Running {
    fn signal(&self, name: &str) {
        assert!(Command::new("kill").args([name, &self.child.id().to_string()]).status().unwrap().success());
    }

    async fn line_with(self, text: &'static str) -> Self {
        let read = tokio::task::spawn_blocking(move || {
            let mut running = self;
            loop {
                let mut line = String::new();
                assert_ne!(running.lines.read_line(&mut line).unwrap(), 0, "it ended without {text}");
                if line.contains(text) {
                    return running;
                }
            }
        });
        soon(read).await.unwrap()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn soon<Work: std::future::Future>(work: Work) -> Work::Output {
    timeout(Duration::from_secs(10), work).await.expect("it takes too long")
}

fn port(direction: Direction, kind: Kind) -> Offer {
    Offer::new(Port::new("port", direction, kind, "https://example.org/types/test"))
}

fn program() -> Destination {
    Destination::program(ProgramId::new(PROGRAM).unwrap())
}

async fn try_connect(client: &Party) -> Result<Link, Refused> {
    let (address, ports) = client.ports(&program()).await?;
    client.connect(&address, &ports[0], 1000).await
}

/// A link with the only port of the program: what the client has, and what
/// the program has.
async fn connected(client: &Party, opened: &mut UnboundedReceiver<Opened>) -> (Link, Link) {
    let link = soon(try_connect(client)).await.unwrap();
    (link, soon(opened.recv()).await.unwrap())
}

fn out(links: (Link, Link)) -> (Input, Output) {
    match links {
        (Link::Input(input), Link::Output(output)) => (input, output),
        _ => panic!("the port is an output"),
    }
}

fn text(data: &Data) -> String {
    String::from_utf8(data.read().unwrap().to_vec()).unwrap()
}

/// All that comes until the link ends.
async fn rest(input: &mut Input) -> (Vec<String>, End) {
    let mut all = Vec::new();
    loop {
        match soon(input.next()).await {
            Ok(delivery) => all.extend(delivery.items.iter().map(|item| text(&item.data))),
            Err(end) => return (all, end),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_receiver_of_a_state_gets_the_last_value() {
    let place = Place::new();
    let (_program, mut opened) = place.party(PROGRAM, vec![port(Direction::Out, Kind::State)]);
    let (client, _) = place.party("org.example.Client", vec![]);
    let (mut input, output) = out(connected(&client, &mut opened).await);
    output.send(Datum::new(now(), "0".into())).unwrap();
    let first = soon(input.next()).await.unwrap();
    for value in 1..=500 {
        output.send(Datum::new(now(), format!("{value}").into())).unwrap();
    }
    assert_eq!(text(&first.items[0].data), "0");
    drop(first);
    let next = soon(input.next()).await.unwrap();
    assert_eq!((next.items.len(), text(&next.items[0].data).as_str()), (1, "500"));
}

#[tokio::test(flavor = "multi_thread")]
async fn events_come_all_in_order_and_the_last_before_the_program_exits() {
    let place = Place::new();
    let (party, mut opened) = place.party(PROGRAM, vec![port(Direction::Out, Kind::Events)]);
    let (client, _) = place.party("org.example.Client", vec![]);
    let (mut input, output) = out(connected(&client, &mut opened).await);
    let sent: Vec<String> = (0..5000).map(|number| format!("line {number}")).collect();
    for line in &sent {
        output.send(Datum::new(now(), line.clone().into())).unwrap();
    }
    let exits = tokio::spawn(party.exit(Duration::from_secs(5)));
    sleep(Duration::from_millis(200)).await;
    let (came, end) = rest(&mut input).await;
    assert_eq!(came, sent);
    assert_eq!(end, End::Closed(Reason::Exiting));
    soon(exits).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn events_that_do_not_fit_end_the_link_and_the_receiver_knows() {
    let place = Place::new();
    let mut offer = port(Direction::Out, Kind::Events);
    offer.limit = 100;
    let (_program, mut opened) = place.party(PROGRAM, vec![offer]);
    let (client, _) = place.party("org.example.Client", vec![]);
    let (mut input, output) = out(connected(&client, &mut opened).await);
    output.send(Datum::new(now(), "first".into())).unwrap();
    let kept = soon(input.next()).await.unwrap();
    let end = (0..200).find_map(|_| output.send(Datum::new(now(), "more".into())).err());
    assert_eq!(end, Some(End::Closed(Reason::Overflow)));
    drop(kept);
    assert_eq!(rest(&mut input).await.1, End::Closed(Reason::Overflow));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_receiver_of_samples_knows_which_are_missing() {
    let place = Place::new();
    let mut offer = port(Direction::Out, Kind::Samples);
    offer.limit = 100;
    let (_program, mut opened) = place.party(PROGRAM, vec![offer]);
    let (client, _) = place.party("org.example.Client", vec![]);
    let (mut input, output) = out(connected(&client, &mut opened).await);
    // One of each three can be read on its own.
    let send = |number: u64| {
        output.send(Datum::samples(now(), format!("{number}").into(), 10, number.is_multiple_of(3))).unwrap();
    };
    send(0);
    let first = soon(input.next()).await.unwrap();
    (1..300).for_each(send);
    let mut positions = Positions::default();
    let (mut came, mut missing) = (0, 0);
    let mut delivery = first;
    while came + missing < 3000 {
        for item in &delivery.items {
            let samples = item.samples.unwrap();
            missing += positions.missing_before(samples).expect("those after a gap are independent");
            came += samples.count;
            assert_eq!(text(&item.data), format!("{}", samples.position / 10));
        }
        drop(delivery);
        if came + missing == 3000 {
            break;
        }
        delivery = soon(input.next()).await.unwrap();
    }
    assert!(missing > 2000 && came <= 110, "{came} came and {missing} are missing");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_port_does_not_stop_another() {
    let place = Place::new();
    let (_program, mut opened) = place.party(PROGRAM, vec![port(Direction::Out, Kind::Events)]);
    let (client, _) = place.party("org.example.Client", vec![]);
    let (mut stuck, to_stuck) = out(connected(&client, &mut opened).await);
    let (mut other, to_other) = out(connected(&client, &mut opened).await);
    to_stuck.send(Datum::new(now(), "a".into())).unwrap();
    let _kept = soon(stuck.next()).await.unwrap();
    for number in 0..50 {
        to_other.send(Datum::new(now(), format!("{number}").into())).unwrap();
        let delivery = timeout(Duration::from_millis(500), other.next()).await.expect("it waits for the other");
        assert_eq!(text(&delivery.unwrap().items[0].data), format!("{number}"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_refused_fails_by_the_rules_of_its_kind() {
    let place = Place::new();
    let (client, _) = place.party("org.example.Client", vec![]);
    for (kind, times) in [(Kind::State, 2), (Kind::Events, 1)] {
        let (_program, mut opened) = place.party(PROGRAM, vec![port(Direction::Out, kind)]);
        let (mut input, output) = out(connected(&client, &mut opened).await);
        output.send(Datum::new(now(), "wrong".into())).unwrap();
        for _ in 0..times {
            soon(input.next()).await.unwrap().refuse();
        }
        assert_eq!(soon(input.next()).await.err(), Some(End::Closed(Reason::Failed)), "{kind:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_is_shared_and_big_copies_come_whole() {
    let place = Place::new();
    let (_program, mut opened) = place.party(PROGRAM, vec![port(Direction::Out, Kind::State)]);
    let (client, _) = place.party("org.example.Client", vec![]);
    let (mut input, output) = out(connected(&client, &mut opened).await);
    let mut memory = Memory::new(8 << 20).unwrap();
    for turn in 1..=20u8 {
        memory.bytes().fill(turn);
        output.send(Datum::new(now(), memory.data())).unwrap();
        let delivery = soon(input.next()).await.unwrap();
        let bytes = delivery.items[0].data.read().unwrap();
        assert!(bytes.len() == 8 << 20 && bytes.iter().all(|byte| *byte == turn));
        drop(delivery);
        soon(output.idle()).await;
    }
    let big: Vec<u8> = (0..40 << 20).map(|index: u32| index as u8).collect();
    output.send(Datum::new(now(), big.clone().into())).unwrap();
    let delivery = soon(input.next()).await.unwrap();
    assert!(delivery.items[0].data.read().unwrap() == big);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_port_takes_as_many_as_it_says() {
    let place = Place::new();
    let mut offer = port(Direction::In, Kind::State);
    offer.max_links = Some(1);
    let (party, mut opened) = place.party(PROGRAM, vec![offer.clone()]);
    let (client, _) = place.party("org.example.Client", vec![]);
    let (first, _kept) = connected(&client, &mut opened).await;
    assert_eq!(try_connect(&client).await.err(), Some(Refused::Error("busy".into())));
    party.withdraw("port");
    let Link::Output(first) = first else { panic!("the port is an input") };
    assert_eq!(soon(first.ended()).await, End::Closed(Reason::PortRemoved));
    let (address, ports) = client.ports(&program()).await.unwrap();
    assert!(ports.is_empty());
    let gone = client.connect(&address, &offer.port, 1).await;
    assert_eq!(gone.err(), Some(Refused::Error("unknown_port".into())));

    offer.replaces = true;
    party.offer(offer);
    let (second, _kept) = connected(&client, &mut opened).await;
    let (_third, _kept_too) = connected(&client, &mut opened).await;
    let Link::Output(second) = second else { panic!("the port is an input") };
    assert_eq!(soon(second.ended()).await, End::Closed(Reason::Replaced));
}

#[tokio::test(flavor = "multi_thread")]
async fn links_that_come_and_go_do_not_lose_the_others() {
    let place = Place::new();
    let (_program, mut opened) = place.party(PROGRAM, vec![port(Direction::Out, Kind::State)]);
    let (client, _) = place.party("org.example.Client", vec![]);
    for _ in 0..100 {
        drop(connected(&client, &mut opened).await);
    }
    let (mut input, output) = out(connected(&client, &mut opened).await);
    // Longer than what the program waits for the client to hold.
    sleep(Duration::from_millis(5500)).await;
    output.send(Datum::new(now(), "here".into())).unwrap();
    assert_eq!(text(&soon(input.next()).await.unwrap().items[0].data), "here");
}

#[tokio::test(flavor = "multi_thread")]
async fn when_the_program_is_killed_the_client_knows() {
    let place = Place::new();
    let sensor = place.run(env!("CARGO_BIN_EXE_oiof-sensor"), &[]);
    let (client, _) = place.party("org.example.Client", vec![]);
    let of = Destination::program(ProgramId::new("org.example.Sensor").unwrap());
    let (address, ports) = client.ports(&of).await.unwrap();
    assert_eq!(address.instance, sensor.first.trim());
    let commands = ports.iter().find(|port| port.name == "commands").unwrap();
    // Nothing is on its way: only the call that is held can tell.
    let Link::Output(output) = client.connect(&address, commands, 10).await.unwrap() else { panic!("it is an input") };
    sleep(Duration::from_millis(200)).await;
    sensor.signal("-KILL");
    let since = Instant::now();
    assert_eq!(soon(output.ended()).await, End::Lost);
    assert!(since.elapsed() < Duration::from_millis(500), "{:?}", since.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn when_the_client_is_killed_the_program_knows() {
    let place = Place::new();
    let mut offer = port(Direction::Out, Kind::Events);
    offer.max_links = Some(1);
    let (_program, mut opened) = place.party(PROGRAM, vec![offer]);
    let watch = tokio::task::spawn_blocking({
        let place = place.0.clone();
        move || {
            let mut command = Command::new(env!("CARGO_BIN_EXE_oiof-watch"));
            command.args([PROGRAM, "port"]).env("XDG_RUNTIME_DIR", place).stdout(Stdio::null()).spawn().unwrap()
        }
    });
    let mut watch = watch.await.unwrap();
    let Some(Link::Output(output)) = soon(opened.recv()).await else { panic!("it is an output") };
    sleep(Duration::from_millis(200)).await;
    watch.kill().unwrap();
    let since = Instant::now();
    assert_eq!(soon(output.ended()).await, End::Lost);
    assert!(since.elapsed() < Duration::from_millis(500), "{:?}", since.elapsed());
    let _ = watch.wait();
    let (client, _) = place.party("org.example.Client", vec![]);
    soon(try_connect(&client)).await.expect("the port is free again");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_hangs_does_not_stop_its_client() {
    let place = Place::new();
    let sensor = place.run(env!("CARGO_BIN_EXE_oiof-sensor"), &[]);
    let (_program, mut opened) = place.party(PROGRAM, vec![port(Direction::Out, Kind::Events)]);
    let (client, _) = place.party("org.example.Client", vec![]);
    let of = Destination::program(ProgramId::new("org.example.Sensor").unwrap());
    let (address, ports) = client.ports(&of).await.unwrap();
    let commands = ports.iter().find(|port| port.name == "commands").unwrap();
    let Link::Output(hung) = client.connect(&address, commands, 1000).await.unwrap() else { panic!("it is an input") };
    let (mut input, output) = out(connected(&client, &mut opened).await);
    sensor.signal("-STOP");
    for number in 0..100 {
        hung.send(Datum::new(now(), format!("{number}").into())).unwrap();
        output.send(Datum::new(now(), format!("{number}").into())).unwrap();
        let delivery =
            timeout(Duration::from_millis(500), input.next()).await.expect("it waits for the one that hangs");
        assert_eq!(text(&delivery.unwrap().items[0].data), format!("{number}"));
    }
    sensor.signal("-CONT");
    let _sensor = sensor.line_with("command 99").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cable_takes_what_it_does_not_know() {
    for kind in [Kind::State, Kind::Events, Kind::Samples] {
        let place = Place::new();
        let (_from, mut origin) = place.party(PROGRAM, vec![port(Direction::Out, kind)]);
        let (_to, mut end) = place.party("org.example.End", vec![port(Direction::In, kind)]);
        let cable = place.run(env!("CARGO_BIN_EXE_oiof-cable"), &[PROGRAM, "port", "org.example.End", "port"]);
        assert_eq!(cable.first.trim(), "connected");
        let Some(Link::Output(output)) = soon(origin.recv()).await else { panic!("it is an output") };
        let Some(Link::Input(mut input)) = soon(end.recv()).await else { panic!("it is an input") };
        let mut memory = Memory::new(4 << 20).unwrap();
        let mut positions = Positions::default();
        for turn in 1..=50u8 {
            memory.bytes().fill(turn);
            let datum = match kind {
                Kind::Samples => Datum::samples(now(), memory.data(), 7, true),
                _ => Datum::new(now(), memory.data()),
            };
            if turn == 25 {
                output.skip(3);
            }
            output.send(datum).unwrap();
            let delivery = soon(input.next()).await.unwrap();
            let item = &delivery.items[0];
            assert!(item.data.read().unwrap().iter().all(|byte| *byte == turn), "{kind:?}: torn at {turn}");
            if let Some(samples) = item.samples {
                assert_eq!(positions.missing_before(samples), Some(if turn == 25 { 3 } else { 0 }));
            }
            drop(delivery);
            soon(output.idle()).await;
        }
        drop(output);
        assert_eq!(soon(input.next()).await.err(), Some(End::Closed(Reason::Done)), "{kind:?}");
    }
}

/// Opens what came in place, and says the only value that it has: a mix of
/// two would be something half painted.
fn only_value(mappings: &mut Mappings, delivery: &Delivery) -> u8 {
    let mapping = mappings.open(&delivery.items[0].data).unwrap().expect("a canvas can be read in place");
    let mut bytes = vec![0; mapping.size()];
    assert!(mapping.read_at(0, &mut bytes));
    assert!(bytes.iter().all(|byte| *byte == bytes[0]), "it is half painted");
    bytes[0]
}

/// A program with a canvas, shown to as many clients as said.
async fn shown_to(
    place: &Place,
    canvas: &Canvas,
    count: usize,
) -> (Party, UnboundedReceiver<Opened>, Party, Vec<(Input, Output)>) {
    let (program, mut opened) = place.party(PROGRAM, vec![port(Direction::Out, Kind::State)]);
    let (client, _) = place.party("org.example.Client", vec![]);
    let mut links = Vec::new();
    for _ in 0..count {
        let (input, output) = out(connected(&client, &mut opened).await);
        assert!(output.show(canvas.source()));
        links.push((input, output));
    }
    (program, opened, client, links)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_keeps_up_reads_the_memory_where_it_is_painted() {
    let place = Place::new();
    let mut canvas = Canvas::new(1 << 20).unwrap();
    let (_program, _opened, _client, mut links) = shown_to(&place, &canvas, 1).await;
    let (input, output) = &mut links[0];
    let mut mappings = Mappings::default();
    for turn in 1..=100 {
        canvas.paint().unwrap().fill(turn);
        assert_eq!(only_value(&mut mappings, &soon(input.next()).await.unwrap()), turn);
        soon(output.idle()).await;
    }
    assert_eq!(canvas.copies(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_hangs_costs_one_copy_and_stops_nobody() {
    let place = Place::new();
    let mut canvas = Canvas::new(1 << 20).unwrap();
    let (_program, _opened, _client, mut links) = shown_to(&place, &canvas, 2).await;
    let mut other = links.pop().unwrap();
    let mut hung = links.pop().unwrap();
    let (mut mappings, mut of_hung) = (Mappings::default(), Mappings::default());
    canvas.paint().unwrap().fill(1);
    let kept = soon(hung.0.next()).await.unwrap();
    assert_eq!(only_value(&mut mappings, &soon(other.0.next()).await.unwrap()), 1);
    soon(other.1.idle()).await;
    for turn in 2..=100 {
        canvas.paint().unwrap().fill(turn);
        assert_eq!(only_value(&mut mappings, &soon(other.0.next()).await.unwrap()), turn);
        soon(other.1.idle()).await;
    }
    assert_eq!(canvas.copies(), 1);
    assert_eq!(only_value(&mut of_hung, &kept), 1, "what it reads does not change");
    drop(kept);
    assert_eq!(only_value(&mut of_hung, &soon(hung.0.next()).await.unwrap()), 100, "it gets what there is now");
}

#[tokio::test(flavor = "multi_thread")]
async fn skipping_never_copies_nor_waits_and_says_when_it_can() {
    let place = Place::new();
    let mut canvas = Canvas::new(1 << 20).unwrap();
    let (_program, _opened, _client, mut links) = shown_to(&place, &canvas, 1).await;
    let (input, output) = &mut links[0];
    let mut mappings = Mappings::default();
    canvas.try_paint().unwrap().fill(1);
    let kept = soon(input.next()).await.unwrap();
    for _ in 0..100 {
        assert!(canvas.try_paint().is_none());
    }
    assert!(timeout(Duration::from_millis(50), canvas.source().free()).await.is_err());
    assert_eq!(only_value(&mut mappings, &kept), 1);
    drop(kept);
    soon(canvas.source().free()).await;
    canvas.try_paint().unwrap().fill(2);
    assert_eq!(only_value(&mut mappings, &soon(input.next()).await.unwrap()), 2);
    soon(output.idle()).await;
    assert_eq!(canvas.copies(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_goes_while_it_reads_frees_the_memory() {
    let place = Place::new();
    let mut canvas = Canvas::new(1 << 20).unwrap();
    let (_program, _opened, client, mut links) = shown_to(&place, &canvas, 1).await;
    canvas.paint().unwrap().fill(1);
    let kept = soon(links[0].0.next()).await.unwrap();
    assert!(canvas.try_paint().is_none());
    let (input, _output) = links.pop().unwrap();
    drop(input);
    soon(canvas.source().free()).await;
    assert!(canvas.try_paint().is_some());
    drop((kept, client));
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_seen_half_painted_at_full_speed() {
    let place = Place::new();
    let mut canvas = Canvas::new(1 << 20).unwrap();
    let (_program, _opened, _client, links) = shown_to(&place, &canvas, 3).await;
    let mut outputs = Vec::new();
    let mut readers = Vec::new();
    for (index, (mut input, output)) in links.into_iter().enumerate() {
        outputs.push(output);
        readers.push(tokio::spawn(async move {
            let mut mappings = Mappings::default();
            let mut count = 0;
            while let Ok(delivery) = input.next().await {
                count += 1;
                sleep(Duration::from_millis(index as u64 * 3)).await;
                if only_value(&mut mappings, &delivery) == 255 {
                    return count;
                }
            }
            panic!("the last one did not come");
        }));
    }
    let painter = tokio::task::spawn_blocking(move || {
        let start = Instant::now();
        let mut turn = 0u32;
        while start.elapsed() < Duration::from_secs(1) {
            turn += 1;
            canvas.paint().unwrap().fill((turn % 255) as u8);
        }
        canvas.paint().unwrap().fill(255);
        (turn, canvas)
    });
    let (turns, _canvas) = soon(painter).await.unwrap();
    for reader in readers {
        let count: u32 = soon(reader).await.unwrap();
        assert!(count > 20 && count < turns, "{count} of {turns}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_canvas_changes_its_size_while_it_is_read() {
    let place = Place::new();
    let mut canvas = Canvas::new(1 << 20).unwrap();
    let (_program, _opened, _client, mut links) = shown_to(&place, &canvas, 1).await;
    let (input, _output) = &mut links[0];
    let mut mappings = Mappings::default();
    canvas.paint().unwrap().fill(1);
    let kept = soon(input.next()).await.unwrap();
    canvas.resize(2 << 20).unwrap();
    assert_eq!(only_value(&mut mappings, &kept), 1);
    drop(kept);
    assert!(timeout(Duration::from_millis(50), input.next()).await.is_err(), "there is nothing until it is painted");
    canvas.paint().unwrap().fill(2);
    let delivery = soon(input.next()).await.unwrap();
    assert_eq!(only_value(&mut mappings, &delivery), 2);
    assert_eq!(delivery.items[0].data.read().unwrap().len(), 2 << 20);
}

#[test]
fn what_could_shrink_is_not_read_in_place() {
    let place = Place::new();
    let path = place.0.join("file");
    std::fs::write(&path, "some bytes").unwrap();
    let data = Data::Shared(std::sync::Arc::new(std::fs::File::open(&path).unwrap().into()));
    assert!(Mappings::default().open(&data).unwrap().is_none());
    assert_eq!(text(&data), "some bytes");
}
