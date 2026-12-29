//! A window on a program that lets itself be seen through OIOF, whichever it
//! is: `oiof-window PROGRAM`.

use oiof_viewing::interface::{At, Button, InputEvent, Key, Modifiers, Size};
use oiof_viewing::viewer::{End, Options, Update, Viewer};
use oiof_viewing::{Desktop, ProgramId};
use std::error::Error;
use std::num::NonZeroU32;
use std::rc::Rc;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy, OwnedDisplayHandle};
use winit::keyboard::{Key as WindowKey, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, Window, WindowId};

/// How many pixels of a touchpad make a line.
const LINE: f64 = 40.0;
/// How many lines a notch of the wheel makes.
const NOTCH: f64 = 3.0;

type Surface = softbuffer::Surface<OwnedDisplayHandle, Rc<Window>>;

struct Showing {
    program: ProgramId,
    proxy: EventLoopProxy<Update>,
    window: Option<(Rc<Window>, Surface)>,
    viewer: Option<Viewer>,
    at: (f64, f64),
    modifiers: Modifiers,
    failure: Option<String>,
}

impl Showing {
    fn open(&mut self, event_loop: &ActiveEventLoop) -> Result<(), Box<dyn Error>> {
        let attributes = Window::default_attributes()
            .with_title(self.program.as_str())
            .with_inner_size(LogicalSize::new(1280.0, 800.0));
        let window = Rc::new(event_loop.create_window(attributes)?);
        let context = softbuffer::Context::new(event_loop.owned_display_handle())?;
        let surface = softbuffer::Surface::new(&context, window.clone())?;
        let options = Options {
            desktop: Desktop::default(),
            from: ProgramId::new("io.github.open_input_output_format.oiof.Window")?,
            program: self.program.clone(),
            instance: None,
            size: size_of(&window),
        };
        let proxy = self.proxy.clone();
        self.viewer = Some(Viewer::open(options, move |update| drop(proxy.send_event(update)))?);
        self.window = Some((window, surface));
        Ok(())
    }

    fn paint(&mut self) -> Result<(), Box<dyn Error>> {
        let (Some((window, surface)), Some(viewer)) = (&mut self.window, &self.viewer) else { return Ok(()) };
        let size = window.inner_size();
        let (Some(width), Some(height)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return Ok(());
        };
        surface.resize(width, height)?;
        let mut buffer = surface.buffer_mut()?;
        viewer.picture().paint(&mut buffer, size.width, size.height);
        window.pre_present_notify();
        buffer.present()?;
        Ok(())
    }

    /// Tells the program what is done with the pointer, at the place where it
    /// is now.
    fn pointer(&self, event: impl FnOnce(At, Modifiers) -> InputEvent) {
        if let (Some(viewer), Some((window, _))) = (&self.viewer, &self.window) {
            let size = window.inner_size();
            let at = {
                let picture = viewer.picture();
                let (x, y) = picture.place(self.at.0, self.at.1, size.width, size.height);
                At { frame: picture.frame, x, y }
            };
            if at.frame > 0 {
                viewer.input(event(at, self.modifiers));
            }
        }
    }

    fn tell(&self, event: InputEvent) {
        if let Some(viewer) = &self.viewer {
            viewer.input(event);
        }
    }
}

fn size_of(window: &Window) -> Size {
    let size = window.inner_size();
    Size { width: size.width.max(1), height: size.height.max(1), scale: window.scale_factor() }
}

fn modifiers_of(state: ModifiersState) -> Modifiers {
    Modifiers { shift: state.shift_key(), ctrl: state.control_key(), alt: state.alt_key(), meta: state.super_key() }
}

impl ApplicationHandler<Update> for Showing {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            if let Err(error) = self.open(event_loop) {
                self.failure = Some(error.to_string());
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, update: Update) {
        match update {
            Update::Image => {
                if let Some((window, _)) = &self.window {
                    window.request_redraw();
                }
            }
            Update::Cursor(shape) => {
                if let Some((window, _)) = &self.window {
                    window.set_cursor_visible(shape != "none");
                    window.set_cursor(shape.parse::<CursorIcon>().unwrap_or_default());
                }
            }
            Update::Caret(area) => {
                if let Some((window, _)) = &self.window {
                    window.set_ime_allowed(area.is_some());
                    if let (Some(area), Some(viewer)) = (area, &self.viewer) {
                        let size = window.inner_size();
                        let (x, y, scale) = viewer.picture().shown_at(area.x, area.y, size.width, size.height);
                        let room = PhysicalSize::new(area.width * scale, area.height * scale);
                        window.set_ime_cursor_area(PhysicalPosition::new(x, y), room);
                    }
                }
            }
            // It has no clipboard.
            Update::Copy(_) => {}
            Update::Ended(End::Exited) => event_loop.exit(),
            Update::Ended(end) => {
                self.failure = Some(format!("{} is not seen any more: {end:?}", self.program.as_str()));
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => {
                if let Err(error) = self.paint() {
                    self.failure = Some(error.to_string());
                    event_loop.exit();
                }
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                if let (Some((window, _)), Some(viewer)) = (&self.window, &self.viewer) {
                    viewer.resize(size_of(window));
                    window.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(now) => self.modifiers = modifiers_of(now.state()),
            WindowEvent::Focused(focused) => self.tell(InputEvent::Focus { focused }),
            WindowEvent::CursorLeft { .. } => self.tell(InputEvent::Leave),
            WindowEvent::CursorMoved { position, .. } => {
                self.at = (position.x, position.y);
                self.pointer(|at, modifiers| InputEvent::Move { at, modifiers });
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => Button::Left,
                    MouseButton::Middle => Button::Middle,
                    MouseButton::Right => Button::Right,
                    MouseButton::Back => Button::Back,
                    MouseButton::Forward => Button::Forward,
                    MouseButton::Other(_) => return,
                };
                self.pointer(|at, modifiers| match state {
                    ElementState::Pressed => InputEvent::Press { at, button, modifiers },
                    ElementState::Released => InputEvent::Release { at, button, modifiers },
                });
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(right, down) => (f64::from(-right) * NOTCH, f64::from(-down) * NOTCH),
                    MouseScrollDelta::PixelDelta(moved) => (-moved.x / LINE, -moved.y / LINE),
                };
                self.pointer(|at, modifiers| InputEvent::Wheel { at, dx, dy, modifiers });
            }
            WindowEvent::Ime(Ime::Preedit(text, caret)) => {
                let end = caret.map_or(text.len(), |(_, end)| end);
                let caret = text.char_indices().take_while(|(index, _)| *index < end).count();
                self.tell(InputEvent::Compose { text, caret });
            }
            WindowEvent::Ime(Ime::Commit(text)) => self.tell(InputEvent::Text { text }),
            WindowEvent::Ime(Ime::Disabled) => self.tell(InputEvent::Compose { text: String::new(), caret: 0 }),
            WindowEvent::KeyboardInput { event, .. } => {
                // Its names are those of W3C.
                let name = match &event.logical_key {
                    // Where W3C says Meta, it says Super.
                    WindowKey::Named(NamedKey::Super) => "Meta".into(),
                    WindowKey::Named(NamedKey::Space) => " ".into(),
                    WindowKey::Named(named) => format!("{named:?}"),
                    WindowKey::Character(text) => text.to_string(),
                    _ => "Unidentified".into(),
                };
                let code = match event.physical_key {
                    PhysicalKey::Code(code) => format!("{code:?}"),
                    PhysicalKey::Unidentified(_) => String::new(),
                };
                let modifiers = self.modifiers;
                let key = Key { key: name, code, modifiers };
                if event.state == ElementState::Released {
                    return self.tell(InputEvent::KeyRelease(key));
                }
                self.tell(InputEvent::KeyPress(key));
                let writes = !modifiers.ctrl && !modifiers.alt && !modifiers.meta;
                let text = event.text.filter(|text| writes && !text.chars().any(char::is_control));
                if let Some(text) = text {
                    self.tell(InputEvent::Text { text: text.to_string() });
                }
            }
            _ => {}
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let program = std::env::args().nth(1).ok_or("usage: oiof-window PROGRAM")?;
    let event_loop = EventLoop::with_user_event().build()?;
    let mut showing = Showing {
        program: ProgramId::new(program)?,
        proxy: event_loop.create_proxy(),
        window: None,
        viewer: None,
        at: (0.0, 0.0),
        modifiers: Modifiers::default(),
        failure: None,
    };
    event_loop.run_app(&mut showing)?;
    showing.failure.map_or(Ok(()), |failure| Err(failure.into()))
}
