//! The C interface of [`oiof_viewing::program`], as `include/oiof_ui.h` describes
//! it.

use oiof_viewing::interface::{Area, At, Button, InputEvent, Modifiers};
use oiof_viewing::program::{Event, Options, Program, Request};
use serde_json::Value;
use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, CStr, CString};
use std::os::fd::AsRawFd;

/// `oiof_ui`.
pub struct Handle {
    program: Program,
    channels: u32,
    requests: BTreeMap<u64, Request>,
    last_request: u64,
    /// What the pointers of the last event point to.
    texts: Vec<CString>,
}

/// `oiof_ui_event`, with its fields in the same order.
#[repr(C)]
#[derive(Debug)]
pub struct EventForC {
    kind: c_int,
    width: u32,
    height: u32,
    scale: f64,
    action: c_int,
    button: c_int,
    x: f64,
    y: f64,
    right: f64,
    down: f64,
    modifiers: u32,
    pressed: bool,
    pasted: bool,
    focused: bool,
    listening: bool,
    key: *const c_char,
    code: *const c_char,
    text: *const c_char,
    caret: u32,
    number: u64,
    operation: *const c_char,
    arguments: *const c_char,
}

const NONE: EventForC = EventForC {
    kind: 0,
    width: 0,
    height: 0,
    scale: 0.0,
    action: 0,
    button: 0,
    x: 0.0,
    y: 0.0,
    right: 0.0,
    down: 0.0,
    modifiers: 0,
    pressed: false,
    pasted: false,
    focused: false,
    listening: false,
    key: std::ptr::null(),
    code: std::ptr::null(),
    text: std::ptr::null(),
    caret: 0,
    number: 0,
    operation: std::ptr::null(),
    arguments: std::ptr::null(),
};

const SHOW: c_int = 1;
const HIDE: c_int = 2;
const POINTER: c_int = 3;
const KEY: c_int = 4;
const TEXT: c_int = 5;
const FOCUS: c_int = 6;
const CAN_PAINT: c_int = 7;
const LISTENING: c_int = 8;
const REQUEST: c_int = 9;
const COMPOSE: c_int = 10;

fn bits(modifiers: Modifiers) -> u32 {
    u32::from(modifiers.shift)
        | u32::from(modifiers.ctrl) << 1
        | u32::from(modifiers.alt) << 2
        | u32::from(modifiers.meta) << 3
}

fn pointer(action: c_int, at: At, button: Option<Button>, modifiers: Modifiers) -> EventForC {
    let button = match button {
        None => 0,
        Some(Button::Left) => 1,
        Some(Button::Middle) => 2,
        Some(Button::Right) => 3,
        Some(Button::Back) => 4,
        Some(Button::Forward) => 5,
    };
    EventForC { kind: POINTER, action, button, x: at.x, y: at.y, modifiers: bits(modifiers), ..NONE }
}

impl Handle {
    /// A C text that lives until the next event.
    fn keep(&mut self, text: &str) -> *const c_char {
        let text = CString::new(text.replace('\0', "")).unwrap_or_default();
        // The text stays where it is when the list grows.
        let start = text.as_ptr();
        self.texts.push(text);
        start
    }

    fn input(&mut self, input: InputEvent) -> EventForC {
        match input {
            InputEvent::Move { at, modifiers } => pointer(0, at, None, modifiers),
            InputEvent::Leave => EventForC { kind: POINTER, action: 1, ..NONE },
            InputEvent::Press { at, button, modifiers } => pointer(2, at, Some(button), modifiers),
            InputEvent::Release { at, button, modifiers } => pointer(3, at, Some(button), modifiers),
            InputEvent::Wheel { at, dx, dy, modifiers } => {
                EventForC { right: dx, down: dy, ..pointer(4, at, None, modifiers) }
            }
            InputEvent::KeyPress(ref key) | InputEvent::KeyRelease(ref key) => EventForC {
                kind: KEY,
                pressed: matches!(input, InputEvent::KeyPress(_)),
                modifiers: bits(key.modifiers),
                key: self.keep(&key.key),
                code: self.keep(&key.code),
                ..NONE
            },
            InputEvent::Text { text } => EventForC { kind: TEXT, text: self.keep(&text), ..NONE },
            InputEvent::Compose { text, caret } => {
                EventForC { kind: COMPOSE, text: self.keep(&text), caret: caret as u32, ..NONE }
            }
            InputEvent::Paste { text } => EventForC { kind: TEXT, pasted: true, text: self.keep(&text), ..NONE },
            InputEvent::Focus { focused } => EventForC { kind: FOCUS, focused, ..NONE },
        }
    }

    fn for_c(&mut self, event: Event) -> EventForC {
        self.texts.clear();
        match event {
            Event::Show(size) => {
                EventForC { kind: SHOW, width: size.width, height: size.height, scale: size.scale, ..NONE }
            }
            Event::Hide => EventForC { kind: HIDE, ..NONE },
            Event::Input(input) => self.input(input),
            Event::CanPaint => EventForC { kind: CAN_PAINT, ..NONE },
            Event::Listening(listening) => EventForC { kind: LISTENING, listening, ..NONE },
            Event::Request(request) => {
                self.last_request += 1;
                let number = self.last_request;
                let operation = self.keep(&request.operation);
                let arguments = self.keep(&Value::Object(request.arguments.clone()).to_string());
                self.requests.insert(number, request);
                EventForC { kind: REQUEST, number, operation, arguments, ..NONE }
            }
        }
    }
}

/// The text at `text`; none if it is null or not UTF-8.
///
/// # Safety
/// `text` is null or a text that ends in 0.
unsafe fn text<'a>(text: *const c_char) -> Option<&'a str> {
    if text.is_null() {
        return None;
    }
    // SAFETY: the caller promises it.
    unsafe { CStr::from_ptr(text) }.to_str().ok()
}

/// # Safety
/// `manifest` is null or a text that ends in 0.
#[no_mangle]
pub unsafe extern "C" fn oiof_ui_publish(manifest: *const c_char, rate: u32, channels: u32) -> *mut Handle {
    // SAFETY: as this function asks.
    let manifest = unsafe { text(manifest) }.unwrap_or_default();
    let program = serde_json::from_str(manifest).map_err(std::io::Error::from).and_then(|manifest| {
        let mut options = Options::new(manifest);
        options.sound = (rate > 0 && channels > 0).then_some((rate, channels));
        Program::publish(options)
    });
    match program {
        Ok(program) => {
            let handle = Handle { program, channels, requests: BTreeMap::new(), last_request: 0, texts: Vec::new() };
            Box::into_raw(Box::new(handle))
        }
        Err(error) => {
            eprintln!("oiof: it cannot be published: {error}");
            std::ptr::null_mut()
        }
    }
}

/// # Safety
/// `ui` comes from `oiof_ui_publish` and is not closed.
#[no_mangle]
pub unsafe extern "C" fn oiof_ui_ready(ui: *const Handle) -> c_int {
    // SAFETY: as this function asks.
    unsafe { &*ui }.program.ready().as_raw_fd()
}

/// Writes `next` for a program that has `size` bytes for it. One compiled with
/// another version of this has other fields at the end: those it does not know
/// are not written, and those that are not known here are 0.
///
/// # Safety
/// `size` bytes of `event` can be written.
unsafe fn give(next: &EventForC, event: *mut EventForC, size: usize) {
    let known = size.min(std::mem::size_of::<EventForC>());
    // SAFETY: as this function asks, and `next` has `known` bytes.
    unsafe {
        std::ptr::write_bytes(event.cast::<u8>(), 0, size);
        std::ptr::copy_nonoverlapping(std::ptr::from_ref(next).cast::<u8>(), event.cast::<u8>(), known);
    }
}

/// # Safety
/// As `oiof_ui_ready`, from one thread; `size` bytes of `event` can be
/// written.
#[no_mangle]
pub unsafe extern "C" fn oiof_ui_next(ui: *mut Handle, event: *mut EventForC, size: usize) -> bool {
    // SAFETY: as this function asks. Only `oiof_ui_sound` can run meanwhile
    // in another thread, and it takes nothing of what changes here.
    let handle = unsafe { &mut *ui };
    let Some(next) = handle.program.next() else { return false };
    let next = handle.for_c(next);
    // SAFETY: as this function asks.
    unsafe { give(&next, event, size) };
    true
}

/// # Safety
/// As `oiof_ui_ready`, from one thread; `whole` is null or can be written.
#[no_mangle]
pub unsafe extern "C" fn oiof_ui_begin(ui: *mut Handle, width: u32, height: u32, whole: *mut bool) -> *mut u32 {
    // SAFETY: as this function asks.
    match unsafe { &*ui }.program.begin(width, height) {
        Ok(Some(memory)) => {
            if !whole.is_null() {
                // SAFETY: as this function asks.
                unsafe { whole.write(memory.whole) };
            }
            memory.start
        }
        Ok(None) => std::ptr::null_mut(),
        Err(error) => {
            eprintln!("oiof: no memory for an image of {width}×{height}: {error}");
            std::ptr::null_mut()
        }
    }
}

/// # Safety
/// As `oiof_ui_ready`, from one thread.
#[no_mangle]
pub unsafe extern "C" fn oiof_ui_end(ui: *mut Handle, top: u32, rows: u32, scale: f64) {
    // SAFETY: as this function asks.
    unsafe { &*ui }.program.end(top, rows, scale);
}

/// # Safety
/// As `oiof_ui_ready`, from one thread; `shape` is null or ends in 0.
#[no_mangle]
pub unsafe extern "C" fn oiof_ui_cursor(ui: *mut Handle, shape: *const c_char) {
    // SAFETY: as this function asks.
    let (handle, shape) = unsafe { (&*ui, text(shape)) };
    handle.program.cursor(shape.unwrap_or("default"));
}

/// # Safety
/// As `oiof_ui_ready`, from one thread.
#[no_mangle]
pub unsafe extern "C" fn oiof_ui_caret(ui: *mut Handle, x: f64, y: f64, width: f64, height: f64) {
    let area = (height > 0.0).then_some(Area { x, y, width, height });
    // SAFETY: as this function asks.
    unsafe { &*ui }.program.caret(area);
}

/// # Safety
/// As `oiof_ui_ready`, from one thread; `copied` is null or ends in 0.
#[no_mangle]
pub unsafe extern "C" fn oiof_ui_copy(ui: *mut Handle, copied: *const c_char) {
    // SAFETY: as this function asks.
    let (handle, copied) = unsafe { (&*ui, text(copied)) };
    if let Some(copied) = copied {
        handle.program.copy(copied);
    }
}

/// # Safety
/// As `oiof_ui_ready`, from any one thread; `values` has `count` samples of
/// as many values as channels.
#[no_mangle]
pub unsafe extern "C" fn oiof_ui_sound(ui: *const Handle, values: *const f32, count: usize) {
    if values.is_null() || count == 0 {
        return;
    }
    // SAFETY: as this function asks; only fields that never change are
    // reached, and not through a reference to the whole, which another thread
    // may be using.
    let (program, channels) =
        unsafe { (&*std::ptr::addr_of!((*ui).program), std::ptr::addr_of!((*ui).channels).read()) };
    // SAFETY: as this function asks.
    program.sound(unsafe { std::slice::from_raw_parts(values, count * channels as usize) });
}

/// # Safety
/// As `oiof_ui_ready`, from one thread; `result` is null or ends in 0.
#[no_mangle]
pub unsafe extern "C" fn oiof_ui_answer(ui: *mut Handle, number: u64, result: *const c_char) {
    // SAFETY: as this function asks.
    let (handle, result) = unsafe { (&mut *ui, text(result)) };
    let Some(request) = handle.requests.remove(&number) else { return };
    match serde_json::from_str(result.unwrap_or_default()) {
        Ok(Value::Object(result)) => request.answer(result),
        _ => request.refuse("the program answered something that is not an object"),
    }
}

/// # Safety
/// As `oiof_ui_ready`, from one thread; `why` is null or ends in 0.
#[no_mangle]
pub unsafe extern "C" fn oiof_ui_refuse(ui: *mut Handle, number: u64, why: *const c_char) {
    // SAFETY: as this function asks.
    let (handle, why) = unsafe { (&mut *ui, text(why)) };
    if let Some(request) = handle.requests.remove(&number) {
        request.refuse(why.unwrap_or_default());
    }
}

/// # Safety
/// `ui` is null, or comes from `oiof_ui_publish` and is not used again.
#[no_mangle]
pub unsafe extern "C" fn oiof_ui_close(ui: *mut Handle) {
    if !ui.is_null() {
        // SAFETY: as this function asks.
        drop(unsafe { Box::from_raw(ui) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};
    use std::process::Command;

    /// Where the C compiler puts the fields of the header.
    fn offsets_in_c(fields: &[&str]) -> Vec<usize> {
        let folder = std::env::temp_dir().join(format!("oiof-ui-c-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let lines: String =
            fields.iter().map(|field| format!("printf(\"%zu\\n\", offsetof(oiof_ui_event, {field}));\n")).collect();
        let source = format!(
            "#include <stdio.h>\n#include \"oiof_ui.h\"\nint main(void) {{\n{lines}\
             printf(\"%zu\\n\", sizeof(oiof_ui_event)); return OIOF_UI_COMPOSE - {COMPOSE}; }}\n"
        );
        std::fs::write(folder.join("offsets.c"), source).unwrap();
        let include = concat!("-I", env!("CARGO_MANIFEST_DIR"), "/include");
        let compiled = Command::new("cc")
            .args(["-std=c99", "-Wall", "-Werror", include, "offsets.c", "-o", "offsets"])
            .current_dir(&folder)
            .status();
        assert!(compiled.unwrap().success());
        let output = Command::new(folder.join("offsets")).output().unwrap();
        assert!(output.status.success(), "the kinds are not the same");
        let _ = std::fs::remove_dir_all(&folder);
        String::from_utf8(output.stdout).unwrap().lines().map(|line| line.parse().unwrap()).collect()
    }

    macro_rules! same_in_c {
        ($($field:ident),*) => {
            assert_eq!(
                offsets_in_c(&[$(stringify!($field)),*]),
                [$(offset_of!(EventForC, $field),)* size_of::<EventForC>()]
            );
        };
    }

    #[test]
    fn an_event_is_the_same_in_c() {
        same_in_c!(
            kind, width, height, scale, action, button, x, y, right, down, modifiers, pressed, pasted, focused,
            listening, key, code, text, caret, number, operation, arguments
        );
    }

    #[test]
    fn a_program_that_knows_fewer_fields_gets_only_those() {
        let next = EventForC { kind: COMPOSE, caret: 3, ..NONE };
        let all = size_of::<EventForC>();
        for (known, caret) in [(offset_of!(EventForC, caret), None), (all, Some(3)), (all + 16, Some(3))] {
            let mut bytes = vec![0xffu8; all + 32];
            // SAFETY: there is room for `known` bytes.
            unsafe { give(&next, bytes.as_mut_ptr().cast(), known) };
            assert_eq!(bytes[..4], COMPOSE.to_ne_bytes());
            assert!(bytes[known..].iter().all(|byte| *byte == 0xff), "it wrote beyond");
            if let Some(caret) = caret {
                let place = offset_of!(EventForC, caret);
                assert_eq!(bytes[place..place + 4], u32::to_ne_bytes(caret));
                assert!(bytes[all..known].iter().all(|byte| *byte == 0));
            }
        }
    }
}
