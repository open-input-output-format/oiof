//! A motor with sensors: its temperature, its vibration and its log go out,
//! and commands come in.

use oiof_opcp::oiof::{Datum, Direction, Kind, Port};
use oiof_opcp::{now, Data, Desktop, Link, Offer, Output, Party};
use std::time::Duration;

/// Samples of the vibration in each delivery, and in a second.
const TOGETHER: u64 = 10;
const RATE: u64 = 1000;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let port = |name: &str, direction, kind, type_url: &str| {
        Offer::new(Port::new(name, direction, kind, &format!("https://example.org/types/{type_url}")))
    };
    let mut vibration = port("vibration", Direction::Out, Kind::Samples, "acceleration");
    vibration.port = vibration.port.with("rate", RATE);
    let offers = vec![
        port("temperature", Direction::Out, Kind::State, "celsius"),
        vibration,
        port("log", Direction::Out, Kind::Events, "line"),
        port("commands", Direction::In, Kind::Events, "motor-command"),
    ];
    let manifest = serde_json::json!({"id": "org.example.Sensor", "name": "Sensor"});
    let (party, mut opened) = Party::publish(Desktop::default(), manifest, offers)?;
    println!("{}", party.address().instance);
    while let Some(link) = opened.recv().await {
        match link {
            Link::Input(mut commands) => {
                tokio::spawn(async move {
                    while let Ok(delivery) = commands.next().await {
                        for item in &delivery.items {
                            println!("command {}", text(&item.data));
                        }
                    }
                    println!("commands ended");
                });
            }
            Link::Output(output) => {
                tokio::spawn(measure(output));
            }
        }
    }
    Ok(())
}

async fn measure(output: Output) {
    let mut clock = tokio::time::interval(Duration::from_millis(1000 * TOGETHER / RATE));
    for turn in 0u64.. {
        clock.tick().await;
        let datum = match output.port().kind {
            Kind::State => Datum::new(now(), Data::from(format!("{}", 20 + turn % 5))),
            Kind::Events => Datum::new(now(), Data::from(format!("line {turn}"))),
            Kind::Samples => {
                let wave = (0..TOGETHER).map(|sample| ((turn * TOGETHER + sample) as f32 / 10.0).sin());
                let bytes: Vec<u8> = wave.flat_map(f32::to_le_bytes).collect();
                Datum::samples(now(), Data::from(bytes), TOGETHER, true)
            }
        };
        if output.send(datum).is_err() {
            break;
        }
    }
    println!("{} ended", output.port().name);
}

fn text(data: &Data) -> String {
    data.read().map_or_else(|error| error.to_string(), |bytes| String::from_utf8_lossy(&bytes).into_owned())
}
