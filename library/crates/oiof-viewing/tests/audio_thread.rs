//! What the thread of the audio calls asks for no memory, also while someone
//! listens.

use oiof_opcp::{Destination, Link, Party};
use oiof_viewing::program::{Options, Program};
use oiof_viewing::{Desktop, Env, ProgramId};
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

struct Counting;

thread_local! {
    static ASKED: Cell<usize> = const { Cell::new(0) };
}

fn count() {
    let _ = ASKED.try_with(|asked| asked.set(asked.get() + 1));
}

// SAFETY: it is the one of the system; it only counts.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: as this function asks.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        count();
        // SAFETY: as this function asks.
        unsafe { System.dealloc(memory, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

#[test]
fn giving_sound_asks_for_no_memory() {
    let place = std::env::temp_dir().join(format!("oiof-audio-{}", std::process::id()));
    std::fs::create_dir(&place).unwrap();
    std::fs::set_permissions(&place, std::fs::Permissions::from_mode(0o700)).unwrap();
    let desktop = || {
        let mut env = Env::from_process();
        env.runtime_dir = Some(place.clone());
        Desktop::new(env)
    };
    let mut options = Options::new(json!({"id": "org.example.Program"}));
    (options.desktop, options.sound) = (desktop(), Some((48000, 2)));
    let program = Program::publish(options).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let (party, _) = Party::publish(desktop(), json!({"id": "org.example.Ear"}), Vec::new()).unwrap();
        let of = Destination::program(ProgramId::new("org.example.Program").unwrap());
        let (address, ports) = party.ports(&of).await.unwrap();
        let port = ports.iter().find(|port| port.name == "sound").unwrap();
        let Link::Input(mut ear) = party.connect(&address, port, 0).await.unwrap() else { panic!("it is an output") };
        // It listens once something of what is made comes.
        let heard = tokio::spawn(async move { ear.next().await.is_ok() });
        let asked = std::thread::scope(|scope| {
            let audio = scope.spawn(|| {
                let made = [0.5f32; 512];
                program.sound(&made);
                let before = ASKED.get();
                for _ in 0..200 {
                    program.sound(&made);
                    std::thread::sleep(Duration::from_millis(1));
                }
                ASKED.get() - before
            });
            audio.join().unwrap()
        });
        assert!(heard.await.unwrap(), "nothing was heard");
        assert_eq!(asked, 0);
    });
    drop(program);
    let _ = std::fs::remove_dir_all(&place);
}
