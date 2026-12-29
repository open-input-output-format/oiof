//! How long data takes from a program to another, both in this process but
//! through OPCP: from sending it until it is read whole, and until the sender
//! knows it.

use oiof_opcp::oiof::{Datum, Direction, Kind, Port};
use oiof_opcp::{now, Canvas, Data, Desktop, Destination, Link, Mappings, Memory, Offer, Party, ProgramId};
use std::time::{Duration, Instant};

const TURNS: usize = 1000;

#[tokio::main]
async fn main() {
    let offers = vec![Offer::new(Port::new("port", Direction::Out, Kind::State, "https://example.org/types/test"))];
    let manifest = serde_json::json!({"id": "org.example.Latency", "name": "Latency"});
    let (_program, mut opened) = Party::publish(Desktop::default(), manifest, offers).unwrap();
    let manifest = serde_json::json!({"id": "org.example.LatencyClient", "name": "Latency client"});
    let (client, _) = Party::publish(Desktop::default(), manifest, Vec::new()).unwrap();
    let of = Destination::program(ProgramId::new("org.example.Latency").unwrap());
    let (address, ports) = client.ports(&of).await.unwrap();
    let Link::Input(mut input) = client.connect(&address, &ports[0], 0).await.unwrap() else { unreachable!() };
    let Some(Link::Output(output)) = opened.recv().await else { unreachable!() };
    println!("{:<34}{:>10}{:>10}{:>12}", "", "read", "worst 1 %", "per second");
    for (name, size, shared) in [
        ("20 bytes, copied", 20, false),
        ("1200x760, shared and copied out", 1200 * 760 * 4, true),
        ("2560x1440, shared and copied out", 2560 * 1440 * 4, true),
    ] {
        let mut memory = Memory::new(size).unwrap();
        let mut copy = vec![0; size];
        let mut times = Vec::with_capacity(TURNS);
        let all = Instant::now();
        for turn in 0..TURNS {
            memory.bytes()[turn % size] = turn as u8;
            let data = if shared { memory.data() } else { Data::from(vec![0; size]) };
            let start = Instant::now();
            output.send(Datum::new(now(), data)).unwrap();
            let delivery = input.next().await.unwrap();
            delivery.items[0].data.read_at(0, &mut copy).unwrap();
            times.push(start.elapsed());
            drop(delivery);
            output.idle().await;
        }
        let all = all.elapsed();
        times.sort();
        let rate = TURNS as f64 / all.as_secs_f64();
        println!("{name:<34}{:>10}{:>10}{rate:>12.0}", in_ms(times[TURNS / 2]), in_ms(times[TURNS * 99 / 100]));
    }
    drop((input, output));

    println!("\n{:<34}{:>10}{:>10}{:>12}", "on a canvas, read in place", "read", "worst 1 %", "");
    for (name, width, height) in [("1200x760, 20 rows", 1200, 760), ("2560x1440, 20 rows", 2560, 1440)] {
        let mut canvas = Canvas::new(width * height * 4).unwrap();
        let Link::Input(mut input) = client.connect(&address, &ports[0], 0).await.unwrap() else { unreachable!() };
        let Some(Link::Output(output)) = opened.recv().await else { unreachable!() };
        output.show(canvas.source());
        let mut mappings = Mappings::default();
        let mut rows = vec![0; width * 4 * 20];
        let mut times = Vec::with_capacity(TURNS);
        for turn in 0..TURNS {
            canvas.paint().unwrap()[turn] = turn as u8;
            let start = Instant::now();
            let delivery = input.next().await.unwrap();
            assert!(mappings.open(&delivery.items[0].data).unwrap().unwrap().read_at(0, &mut rows));
            times.push(start.elapsed());
            drop(delivery);
            output.idle().await;
        }
        assert_eq!(canvas.copies(), 0);
        times.sort();
        println!("{name:<34}{:>10}{:>10}", in_ms(times[TURNS / 2]), in_ms(times[TURNS * 99 / 100]));
        // What the program waits when it paints, if the client is reading.
        let mut late = Vec::new();
        for turn in 0..100 {
            canvas.paint().unwrap()[turn] = 1;
            let kept = input.next().await.unwrap();
            let start = Instant::now();
            drop(canvas.paint().unwrap());
            late.push(start.elapsed());
            drop(kept);
            drop(input.next().await.unwrap());
            output.idle().await;
        }
        println!("{:<34}{:>10}", "  to paint while it is read, first", in_ms(late[0]));
        late.sort();
        println!("{:<34}{:>10}", "  the next times", in_ms(late[50]));
    }
}

fn in_ms(time: Duration) -> String {
    format!("{:.2} ms", time.as_secs_f64() * 1000.0)
}
