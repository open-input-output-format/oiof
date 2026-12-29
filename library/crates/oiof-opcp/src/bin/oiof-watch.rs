//! Shows the ports of any program, or what comes out of one, without knowing
//! what it is: `oiof-watch PROGRAM [PORT]`.

use oiof_opcp::oiof::Positions;
use oiof_opcp::{Desktop, Destination, Link, Party, ProgramId};
use std::error::Error;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut words = std::env::args().skip(1);
    let program = words.next().ok_or("usage: oiof-watch PROGRAM [PORT]")?;
    let manifest = serde_json::json!({"id": "org.example.Watch", "name": "Watch"});
    let (party, _) = Party::publish(Desktop::default(), manifest, Vec::new())?;
    let of = Destination::program(ProgramId::new(program)?);
    let (address, ports) = party.ports(&of).await.map_err(|refused| format!("{refused:?}"))?;
    let Some(name) = words.next() else {
        for port in ports {
            println!("{}", serde_json::to_string(&port)?);
        }
        return Ok(());
    };
    let port = ports.iter().find(|port| port.name == name).ok_or("there is no such port")?;
    let link = party.connect(&address, port, 0).await.map_err(|refused| format!("{refused:?}"))?;
    let Link::Input(mut input) = link else { return Err("nothing comes out of that port".into()) };
    let mut positions = Positions::default();
    loop {
        match input.next().await {
            Ok(delivery) => {
                for item in &delivery.items {
                    let bytes = item.data.read()?;
                    let missing = item.samples.and_then(|samples| positions.missing_before(samples)).unwrap_or(0);
                    match std::str::from_utf8(&bytes) {
                        Ok(text) if item.samples.is_none() => println!("{} {text}", item.time),
                        _ => println!("{} {} bytes, {missing} missing before", item.time, bytes.len()),
                    }
                }
            }
            Err(end) => {
                println!("ended: {end:?}");
                return Ok(());
            }
        }
    }
}
