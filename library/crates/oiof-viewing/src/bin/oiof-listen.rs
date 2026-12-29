//! Gives the sound of any program on its standard output, as it comes: 32-bit
//! floating point numbers, little-endian, with the channels one after
//! another. What is missing is silence. `oiof-listen PROGRAM [PORT]`; to hear
//! it on Linux, `… | pw-cat --playback --raw --format f32 --rate R --channels C -`.

use oiof::{Direction, Positions};
use oiof_opcp::{Desktop, Destination, Link, Party, ProgramId};
use std::error::Error;
use std::io::Write;

/// More than this missing at once, in seconds, is not filled.
const MAX_SILENCE: u64 = 1;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut words = std::env::args().skip(1);
    let program = words.next().ok_or("usage: oiof-listen PROGRAM [PORT]")?;
    let name = words.next();
    let manifest = serde_json::json!({"id": "io.github.open_input_output_format.oiof.Listen", "name": "Listen"});
    let (party, _) = Party::publish(Desktop::default(), manifest, Vec::new())?;
    let of = Destination::program(ProgramId::new(program)?);
    let (address, ports) = party.ports(&of).await.map_err(|refused| format!("{refused:?}"))?;
    let (port, (rate, channels)) = ports
        .iter()
        .filter(|port| port.direction == Direction::Out && name.as_ref().is_none_or(|name| *name == port.name))
        .find_map(|port| Some((port, oiof_interface::sound_of(port)?)))
        .ok_or("it gives no sound")?;
    eprintln!("{rate} samples per second, {channels} channels");
    let link = party.connect(&address, port, 0).await.map_err(|refused| format!("{refused:?}"))?;
    let Link::Input(mut sound) = link else { return Err("nothing comes out of that port".into()) };
    let mut positions = Positions::default();
    let mut output = std::io::stdout().lock();
    while let Ok(delivery) = sound.next().await {
        for item in &delivery.items {
            let missing = item.samples.and_then(|samples| positions.missing_before(samples)).unwrap_or(0);
            let silence = missing.min(MAX_SILENCE * u64::from(rate)) as usize * channels as usize * 4;
            output.write_all(&vec![0; silence])?;
            output.write_all(&item.data.read()?)?;
        }
        output.flush()?;
    }
    Ok(())
}
