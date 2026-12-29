//! Looks at a program without a window and does what each line of the
//! standard input says, for tests:
//!
//! ```text
//! size WIDTH HEIGHT      move X Y         press X Y [BUTTON]
//! release X Y [BUTTON]   click X Y [BUTTON]
//! double X Y             drag X Y X Y     wheel X Y LINES
//! key [ctrl+][shift+][alt+]KEY            down KEY      up KEY
//! type TEXT              paste TEXT       focus yes|no
//! compose [TEXT]         text TEXT        (as an input method does)
//! wait MILLISECONDS      still            (no new image for 300 ms)
//! shot FILE.ppm          frames           (how many since the last time)
//! delay X Y TIMES        (from moving the pointer there to the next image)
//! ```
//!
//! `driving PROGRAM [WIDTH HEIGHT]`.

use oiof_interface::{At, Button, InputEvent, Key, Modifiers, Size};
use oiof_opcp::{Desktop, ProgramId};
use oiof_viewing::viewer::{Options, Update, Viewer};
use std::io::{Error, Result, Write};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(20);

struct Driver {
    viewer: Viewer,
    updates: Receiver<Update>,
    frames: u32,
}

impl Driver {
    /// Whether something came in that time.
    fn hear(&mut self, wait: Duration) -> bool {
        match self.updates.recv_timeout(wait) {
            Ok(Update::Image) => self.frames += 1,
            Ok(Update::Cursor(name)) => println!("cursor {name}"),
            Ok(Update::Caret(area)) => println!("caret {area:?}"),
            Ok(Update::Copy(text)) => println!("copied {text:?}"),
            Ok(Update::Ended(end)) => {
                println!("ended {end:?}");
                std::process::exit(0);
            }
            Err(_) => return false,
        }
        true
    }

    fn at(&self, (x, y): (f64, f64)) -> At {
        At { frame: self.viewer.picture().frame, x, y }
    }

    fn move_to(&self, place: (f64, f64)) {
        self.viewer.input(InputEvent::Move { at: self.at(place), modifiers: Modifiers::default() });
    }

    fn press(&self, place: (f64, f64), button: Button) {
        self.viewer.input(InputEvent::Press { at: self.at(place), button, modifiers: Modifiers::default() });
    }

    fn release(&self, place: (f64, f64), button: Button) {
        self.viewer.input(InputEvent::Release { at: self.at(place), button, modifiers: Modifiers::default() });
    }

    fn click(&self, place: (f64, f64), button: Button) {
        self.move_to(place);
        self.press(place, button);
        self.release(place, button);
    }

    fn drag(&mut self, from: (f64, f64), to: (f64, f64)) {
        self.move_to(from);
        self.press(from, Button::Left);
        for step in 1..=12 {
            let part = f64::from(step) / 12.0;
            self.move_to((from.0 + (to.0 - from.0) * part, from.1 + (to.1 - from.1) * part));
            self.wait(Duration::from_millis(30));
        }
        self.release(to, Button::Left);
    }

    fn key(&self, chord: &str, pressed: bool) {
        let mut parts: Vec<&str> = chord.split('+').collect();
        let key = parts.pop().unwrap_or_default().to_string();
        let modifiers = Modifiers {
            ctrl: parts.contains(&"ctrl"),
            shift: parts.contains(&"shift"),
            alt: parts.contains(&"alt"),
            meta: false,
        };
        let letter = key.chars().next().filter(|_| key.chars().count() == 1);
        let code = match letter {
            Some(' ') => "Space".into(),
            Some(digit @ '0'..='9') => format!("Digit{digit}"),
            Some(letter) => format!("Key{}", letter.to_uppercase()),
            None => key.clone(),
        };
        let writes = letter.filter(|_| pressed && !modifiers.ctrl && !modifiers.alt);
        let key = Key { key, code, modifiers };
        self.viewer.input(if pressed { InputEvent::KeyPress(key) } else { InputEvent::KeyRelease(key) });
        if let Some(letter) = writes {
            self.viewer.input(InputEvent::Text { text: letter.into() });
        }
    }

    fn wait(&mut self, time: Duration) {
        let until = Instant::now() + time;
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            self.hear(left);
        }
    }

    /// What never stays still, as something that plays, is let go.
    fn still(&mut self) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) && self.hear(Duration::from_millis(300)) {}
    }

    fn shot(&self, path: &str) -> Result<()> {
        let picture = self.viewer.picture();
        let mut bytes = format!("P6 {} {} 255\n", picture.width, picture.height).into_bytes();
        bytes.extend(picture.pixels.iter().flat_map(|pixel| pixel.to_be_bytes()[1..].to_vec()));
        std::fs::File::create(path)?.write_all(&bytes)?;
        println!("shot {path} {}x{}", picture.width, picture.height);
        Ok(())
    }

    /// Moves the pointer around `place`, where the program paints something
    /// under it, and says how long each move takes to be seen.
    fn delay(&mut self, place: (f64, f64), times: u32) {
        let mut delays: Vec<f64> = (0..times)
            .filter_map(|step| {
                std::thread::sleep(Duration::from_millis(37));
                while self.hear(Duration::ZERO) {}
                let start = Instant::now();
                self.move_to((place.0 + f64::from(step % 10) * 16.0, place.1));
                self.hear(Duration::from_millis(100)).then(|| start.elapsed().as_secs_f64() * 1000.0)
            })
            .collect();
        delays.sort_by(f64::total_cmp);
        let part = |part: f64| delays.get(((delays.len() as f64 - 1.0) * part) as usize).copied().unwrap_or(f64::NAN);
        println!(
            "delay of {}: median {:.1} ms, 95 % {:.1} ms, worst {:.1} ms",
            delays.len(),
            part(0.5),
            part(0.95),
            part(1.0)
        );
    }

    fn act(&mut self, line: &str) -> Result<()> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let number = |at: usize| words.get(at).and_then(|word| word.parse::<f64>().ok()).unwrap_or(0.0);
        let button = match words.get(3) {
            Some(&"right") => Button::Right,
            Some(&"middle") => Button::Middle,
            _ => Button::Left,
        };
        let word = words.get(1).copied().unwrap_or_default();
        let place = (number(1), number(2));
        match words.first().copied() {
            Some("size") => self.viewer.resize(Size { width: place.0 as u32, height: place.1 as u32, scale: 1.0 }),
            Some("move") => self.move_to(place),
            Some("press") => self.press(place, button),
            Some("release") => self.release(place, button),
            Some("click") => self.click(place, button),
            Some("double") => {
                self.click(place, Button::Left);
                self.click(place, Button::Left);
            }
            Some("drag") => self.drag(place, (number(3), number(4))),
            Some("wheel") => {
                let (at, dy) = (self.at(place), number(3));
                self.viewer.input(InputEvent::Wheel { at, dx: 0.0, dy, modifiers: Modifiers::default() });
            }
            Some("key") => {
                self.key(word, true);
                self.key(word, false);
            }
            Some("down") => self.key(word, true),
            Some("up") => self.key(word, false),
            Some("type") => {
                for letter in line.trim_start_matches("type ").chars() {
                    self.key(&letter.to_string(), true);
                    self.key(&letter.to_string(), false);
                }
            }
            Some("compose") => {
                let text: String = line.trim_start_matches("compose").trim_start().into();
                let caret = text.chars().count();
                self.viewer.input(InputEvent::Compose { text, caret });
            }
            Some("text") => self.viewer.input(InputEvent::Text { text: line.trim_start_matches("text ").into() }),
            Some("paste") => self.viewer.input(InputEvent::Paste { text: line.trim_start_matches("paste ").into() }),
            Some("focus") => self.viewer.input(InputEvent::Focus { focused: word == "yes" }),
            Some("wait") => self.wait(Duration::from_millis(place.0 as u64)),
            Some("still") => self.still(),
            Some("delay") => self.delay(place, number(3) as u32),
            Some("frames") => println!("frames {}", std::mem::take(&mut self.frames)),
            Some("shot") => self.shot(word)?,
            None => {}
            Some(other) => println!("what is {other}?"),
        }
        Ok(())
    }
}

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let number = |at: usize, other: u32| arguments.get(at).and_then(|text| text.parse().ok()).unwrap_or(other);
    let (sender, updates) = channel();
    let options = Options {
        desktop: Desktop::default(),
        from: ProgramId::new("org.example.Driving").expect("valid"),
        program: ProgramId::new(arguments.first().cloned().unwrap_or_default()).map_err(Error::other)?,
        instance: None,
        size: Size { width: number(1, 1200), height: number(2, 760), scale: 1.0 },
    };
    let viewer = Viewer::open(options, move |what| drop(sender.send(what)))?;
    let mut driver = Driver { viewer, updates, frames: 0 };
    let start = Instant::now();
    while driver.frames == 0 {
        if start.elapsed() > PATIENCE {
            return Err(Error::other("nothing is seen"));
        }
        driver.hear(Duration::from_millis(100));
    }
    driver.viewer.input(InputEvent::Focus { focused: true });
    for line in std::io::stdin().lines() {
        driver.act(&line?)?;
    }
    driver.still();
    Ok(())
}
