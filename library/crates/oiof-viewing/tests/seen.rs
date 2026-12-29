//! A program that is seen and its viewer, each as the other would
//! be in another process.

use oiof_viewing::interface::{Area, At, Button, InputEvent, Key, Modifiers, Size};
use oiof_viewing::program::{Event, Options as ProgramOptions, Program};
use oiof_viewing::viewer::{End, Options, Update, Viewer};
use oiof_viewing::{Desktop, Env, ProgramId};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

const PROGRAM: &str = "org.example.Program";
const LONG: Duration = Duration::from_secs(5);

/// A place where only the programs of a test find each other.
struct Place(PathBuf);

impl Place {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!("oiof-viewing-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let place = std::env::temp_dir().join(name);
        std::fs::create_dir(&place).unwrap();
        std::fs::set_permissions(&place, std::fs::Permissions::from_mode(0o700)).unwrap();
        Self(place)
    }

    fn desktop(&self) -> Desktop {
        let mut env = Env::from_process();
        env.runtime_dir = Some(self.0.clone());
        Desktop::new(env)
    }

    fn program(&self) -> Program {
        let mut options = ProgramOptions::new(json!({"id": PROGRAM, "name": "Program"}));
        options.desktop = self.desktop();
        Program::publish(options).unwrap()
    }

    fn viewer(&self, size: Size) -> (Viewer, Receiver<Update>) {
        let (sender, news) = channel();
        let wanted = Options {
            desktop: self.desktop(),
            from: ProgramId::new("org.example.Viewer").unwrap(),
            program: ProgramId::new(PROGRAM).unwrap(),
            instance: None,
            size,
        };
        (Viewer::open(wanted, move |update| drop(sender.send(update))).unwrap(), news)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const SMALL: Size = Size { width: 300, height: 200, scale: 1.0 };
const LARGE: Size = Size { width: 640, height: 480, scale: 2.0 };

/// The next event that `wanted` takes something of.
fn event<Taken>(program: &Program, mut wanted: impl FnMut(Event) -> Option<Taken>) -> Taken {
    let until = Instant::now() + LONG;
    loop {
        while let Some(event) = program.next() {
            if let Some(taken) = wanted(event) {
                return taken;
            }
        }
        assert!(Instant::now() < until, "it does not happen");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn size(program: &Program) -> Size {
    event(program, |event| match event {
        Event::Show(size) => Some(size),
        _ => None,
    })
}

fn update(from: &Receiver<Update>, wanted: impl Fn(&Update) -> bool) -> Update {
    loop {
        let update = from.recv_timeout(LONG).expect("it does not come");
        if wanted(&update) {
            return update;
        }
    }
}

/// Paints all of one color, as soon as it can be.
fn paint(program: &Program, size: Size, color: u32) {
    let until = Instant::now() + LONG;
    while !program
        .paint(size, |pixels, _| {
            pixels.fill(color);
            (0, size.height)
        })
        .unwrap()
    {
        assert!(Instant::now() < until, "it cannot be painted");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Waits until the viewer has an image all of this color.
fn sees(viewer: &Viewer, from: &Receiver<Update>, size: Size, color: u32) {
    loop {
        update(from, |update| *update == Update::Image);
        let picture = viewer.picture();
        assert!(picture.pixels.iter().all(|pixel| *pixel == picture.pixels[0]), "half painted");
        if picture.pixels[0] == color {
            assert_eq!((picture.width, picture.height, picture.scale), (size.width, size.height, size.scale as f32));
            return;
        }
    }
}

#[test]
fn it_is_painted_at_the_size_that_is_asked_for_and_again_when_it_changes() {
    let place = Place::new();
    let program = place.program();
    let (viewer, from) = place.viewer(SMALL);
    assert_eq!(size(&program), SMALL, "never another first");
    paint(&program, SMALL, 1);
    sees(&viewer, &from, SMALL, 1);
    viewer.resize(LARGE);
    assert_eq!(size(&program), LARGE);
    paint(&program, LARGE, 2);
    sees(&viewer, &from, LARGE, 2);
}

#[test]
fn only_the_rows_that_change_are_told() {
    let place = Place::new();
    let program = place.program();
    let (viewer, from) = place.viewer(SMALL);
    size(&program);
    paint(&program, SMALL, 1);
    sees(&viewer, &from, SMALL, 1);
    for turn in 2..100u32 {
        let row = turn as usize;
        while !program
            .paint(SMALL, |pixels, whole| {
                assert!(!whole);
                pixels[row * 300..(row + 1) * 300].fill(turn);
                (turn, 1)
            })
            .unwrap()
        {}
        update(&from, |update| *update == Update::Image);
        let picture = viewer.picture();
        assert_eq!((picture.pixels[row * 300], picture.pixels[(row + 1) * 300]), (turn, 1));
        assert!((2..turn as usize).all(|row| picture.pixels[row * 300] == row as u32));
    }
}

#[test]
fn what_the_user_does_comes_in_order_and_what_was_held_is_released() {
    let place = Place::new();
    let program = place.program();
    let (viewer, _news) = place.viewer(SMALL);
    size(&program);
    let at = At { frame: 1, x: 2.0, y: 3.0 };
    let modifiers = Modifiers { ctrl: true, ..Modifiers::default() };
    let mut done = vec![
        InputEvent::Focus { focused: true },
        InputEvent::Press { at, button: Button::Left, modifiers },
        InputEvent::KeyPress(Key { key: "a".into(), code: "KeyA".into(), ..Key::default() }),
        InputEvent::Text { text: "añ".into() },
    ];
    done.extend((0..3000).map(|x| InputEvent::Move { at: At { x: f64::from(x), ..at }, modifiers }));
    // Before it is seen, what is done does nothing.
    std::thread::sleep(Duration::from_millis(200));
    for event in &done {
        viewer.input(event.clone());
    }
    for expected in &done {
        let came = event(&program, |event| match event {
            Event::Input(input) => Some(input),
            _ => None,
        });
        assert_eq!(came, *expected);
    }
    drop(viewer);
    // Each comes by its own link, and any can be the first.
    let (mut released, mut hidden) = (false, false);
    event(&program, |event| {
        match event {
            Event::Input(input) => released = input == InputEvent::Focus { focused: false },
            Event::Hide => hidden = true,
            _ => {}
        }
        (released && hidden).then_some(())
    });
}

#[test]
fn the_pointer_and_what_is_copied_go_to_the_viewer() {
    let place = Place::new();
    let program = place.program();
    program.cursor("text");
    let (viewer, from) = place.viewer(SMALL);
    update(&from, |update| *update == Update::Cursor("text".into()));
    size(&program);
    paint(&program, SMALL, 1);
    sees(&viewer, &from, SMALL, 1);
    program.cursor("none");
    update(&from, |update| *update == Update::Cursor("none".into()));
    program.copy("some text");
    update(&from, |update| *update == Update::Copy("some text".into()));
}

#[test]
fn several_look_at_once_and_each_knows_when_it_ends() {
    let place = Place::new();
    let program = place.program();
    let (one, news_of_one) = place.viewer(SMALL);
    size(&program);
    paint(&program, SMALL, 1);
    sees(&one, &news_of_one, SMALL, 1);
    // The other has another size, which is now that of the program.
    let (other, news_of_other) = place.viewer(LARGE);
    assert_eq!(size(&program), LARGE);
    paint(&program, LARGE, 2);
    sees(&one, &news_of_one, LARGE, 2);
    sees(&other, &news_of_other, LARGE, 2);
    drop(one);
    std::thread::sleep(Duration::from_millis(200));
    paint(&program, LARGE, 3);
    sees(&other, &news_of_other, LARGE, 3);
    program.close();
    update(&news_of_other, |update| *update == Update::Ended(End::Exited));
}

#[test]
fn a_program_that_is_not_there_is_lost() {
    let place = Place::new();
    let (_viewer, from) = place.viewer(SMALL);
    let ended = update(&from, |update| matches!(update, Update::Ended(_)));
    assert!(matches!(ended, Update::Ended(End::Lost(_))), "{ended:?}");
}

#[test]
fn nobody_looks_and_nothing_is_painted() {
    let place = Place::new();
    let program = place.program();
    assert!(!program.paint(SMALL, |_, _| unreachable!()).unwrap());
    let too_large = Size { width: 1 << 20, ..SMALL };
    assert!(program.paint(too_large, |_, _| unreachable!()).is_err());
}

#[test]
fn what_is_heard_is_what_is_made_and_the_program_knows_that_someone_listens() {
    use oiof_opcp::{Destination, Link, Party};
    let place = Place::new();
    let mut options = ProgramOptions::new(json!({"id": PROGRAM, "name": "Program"}));
    (options.desktop, options.sound) = (place.desktop(), Some((48000, 2)));
    let program = Program::publish(options).unwrap();
    // Nobody listens: it goes nowhere.
    program.sound(&[9.0; 20]);
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let (party, _) = Party::publish(place.desktop(), json!({"id": "org.example.Ear"}), Vec::new()).unwrap();
        let of = Destination::program(ProgramId::new(PROGRAM).unwrap());
        let (address, ports) = party.ports(&of).await.unwrap();
        let port = ports.iter().find(|port| oiof_viewing::interface::sound_of(port) == Some((48000, 2))).unwrap();
        let Link::Input(mut ear) = party.connect(&address, port, 0).await.unwrap() else { panic!("it is an output") };
        event(&program, |event| matches!(event, Event::Listening(true)).then_some(()));
        let made: Vec<f32> = (0..2000).map(|value| value as f32 / 2000.0).collect();
        made.chunks(100).for_each(|block| program.sound(block));
        let mut heard = Vec::new();
        while heard.len() < made.len() {
            let delivery = tokio::time::timeout(LONG, ear.next()).await.unwrap().unwrap();
            for item in &delivery.items {
                assert_eq!(item.samples.unwrap().position * 2, heard.len() as u64);
                let bytes = item.data.read().unwrap();
                heard.extend(bytes.as_chunks::<4>().0.iter().map(|bytes| f32::from_le_bytes(*bytes)));
            }
        }
        assert_eq!(heard, made);
        drop(ear);
        event(&program, |event| matches!(event, Event::Listening(false)).then_some(()));
    });
}

#[test]
fn an_input_method_is_offered_where_text_is_written() {
    let place = Place::new();
    let program = place.program();
    let (viewer, from) = place.viewer(SMALL);
    // At first, nowhere.
    update(&from, |update| *update == Update::Caret(None));
    size(&program);
    let area = Area { x: 10.0, y: 20.5, width: 1.0, height: 16.0 };
    program.caret(Some(area));
    update(&from, |update| *update == Update::Caret(Some(area)));
    let composing = InputEvent::Compose { text: "にほ".into(), caret: 2 };
    let done =
        [composing, InputEvent::Compose { text: String::new(), caret: 0 }, InputEvent::Text { text: "日本".into() }];
    for input in done {
        viewer.input(input.clone());
        let came = event(&program, |event| match event {
            Event::Input(input) => Some(input),
            _ => None,
        });
        assert_eq!(came, input);
    }
    program.caret(None);
    update(&from, |update| *update == Update::Caret(None));
}

#[test]
fn all_that_is_copied_comes_or_the_link_says_that_it_does_not() {
    let place = Place::new();
    let program = place.program();
    let (_viewer, from) = place.viewer(SMALL);
    size(&program);
    // The link of what is copied is opened after that of the image.
    std::thread::sleep(Duration::from_millis(200));
    for number in 0..500 {
        program.copy(&number.to_string());
    }
    for number in 0..500 {
        let came = update(&from, |update| matches!(update, Update::Copy(_)));
        assert_eq!(came, Update::Copy(number.to_string()));
    }
}
