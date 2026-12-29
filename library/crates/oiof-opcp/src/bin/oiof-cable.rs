//! Takes what comes out of a port to another that takes the same, without
//! knowing what it is: `oiof-cable PROGRAM PORT PROGRAM PORT`.

use oiof_opcp::oiof::{Datum, Port, Positions};
use oiof_opcp::{now, Address, Desktop, Destination, Link, Party, ProgramId};
use std::error::Error;
use std::time::Duration;

/// Most events, or samples, that wait for the destination.
const MAX_WAITING: u64 = 100_000;
/// How long it waits, when it ends, for the destination to take the last.
const PATIENCE: Duration = Duration::from_secs(5);

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let [from, output, to, input] = &words[..] else {
        return Err("usage: oiof-cable PROGRAM PORT PROGRAM PORT".into());
    };
    let manifest = serde_json::json!({"id": "org.example.Cable", "name": "Cable"});
    let (party, _) = Party::publish(Desktop::default(), manifest, Vec::new())?;
    let (from, output) = find(&party, from, output).await?;
    let (to, input) = find(&party, to, input).await?;
    if (&output.type_url, output.kind) != (&input.type_url, input.kind) {
        return Err("one does not take what the other gives".into());
    }
    let refused = |refused| format!("{refused:?}");
    let Link::Output(goes) = party.connect(&to, &input, MAX_WAITING).await.map_err(refused)? else {
        return Err("nothing goes into the second port".into());
    };
    let Link::Input(mut comes) = party.connect(&from, &output, 0).await.map_err(refused)? else {
        return Err("nothing comes out of the first port".into());
    };
    println!("connected");
    // The clock of the origin says nothing to the destination: the first one
    // came now, and the others as far from it as they were.
    let mut start = None;
    let mut positions = Positions::default();
    let end = loop {
        let delivery = tokio::select! {
            delivery = comes.next() => match delivery {
                Ok(delivery) => delivery,
                Err(end) => break end,
            },
            end = goes.ended() => break end,
        };
        for item in &delivery.items {
            let (first, here) = *start.get_or_insert((item.time, now()));
            let time = (here + item.time).saturating_sub(first);
            let datum = match item.samples {
                None => Datum::new(time, item.data.clone()),
                Some(samples) => {
                    goes.skip(positions.missing_before(samples).ok_or("the samples do not follow")?);
                    Datum::samples(time, item.data.clone(), samples.count, samples.independent)
                }
            };
            if goes.send(datum).is_err() {
                break;
            }
        }
        if delivery.items.iter().any(|item| matches!(item.data, oiof_opcp::Data::Shared(_))) {
            // The origin does not write on it until this is answered.
            goes.idle().await;
        }
    };
    // Ends both links once all is delivered.
    drop((goes, comes));
    party.exit(PATIENCE).await;
    println!("ended: {end:?}");
    Ok(())
}

async fn find(party: &Party, program: &str, name: &str) -> Result<(Address, Port), Box<dyn Error>> {
    let of = Destination::program(ProgramId::new(program)?);
    let (address, ports) = party.ports(&of).await.map_err(|refused| format!("{program}: {refused:?}"))?;
    let port = ports.into_iter().find(|port| port.name == name).ok_or("there is no such port")?;
    Ok((address, port))
}
