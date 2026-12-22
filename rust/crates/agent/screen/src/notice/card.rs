//! One notice: a small window above all others.

use std::num::NonZeroU32;
use std::rc::Rc;

use softbuffer::{Context, Surface};
use tokio::sync::mpsc::UnboundedSender;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, MouseButton, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, NamedKey};
use winit::window::{CursorIcon, Window, WindowAttributes, WindowId, WindowLevel};

use super::Answer;
use super::draw::{Button, Drawing, Pen, Spot};

/// From the upper edge of the screen, and between two notices.
const GAP: f64 = 8.0;

pub struct Card {
    pub id: u64,
    pub is_question: bool,
    window: Rc<Window>,
    surface: Surface<Rc<Window>, Rc<Window>>,
    text: String,
    scale: f32,
    drawing: Drawing,
    pointer: (f32, f32),
    /// The button that Enter presses.
    chosen: usize,
    is_shown: bool,
    answers: UnboundedSender<Answer>,
}

impl Card {
    pub fn open(
        windows: &ActiveEventLoop,
        pen: &mut Pen,
        id: u64,
        text: String,
        is_question: bool,
        row: usize,
        answers: UnboundedSender<Answer>,
    ) -> Result<Self, String> {
        let monitor = windows
            .primary_monitor()
            .or_else(|| windows.available_monitors().next());
        let scale = monitor.as_ref().map_or(1.0, |it| it.scale_factor());
        let drawing = pen.draw(&text, buttons(is_question), 0, scale as f32);
        let size = PhysicalSize::new(drawing.width, drawing.height);
        let mut look = attributes(is_question)
            .with_title("LabTether Remote View")
            .with_inner_size(size)
            .with_resizable(false)
            .with_decorations(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            // Somebody may be typing.
            .with_active(false);
        if let Some(monitor) = monitor {
            let (corner, room) = (monitor.position(), monitor.size());
            let x = f64::from(room.width.saturating_sub(size.width)) / 2.0;
            let y = if is_question {
                f64::from(room.height.saturating_sub(size.height)) / 3.0
            } else {
                let step = f64::from(size.height) + GAP * scale;
                GAP * scale + step * row as f64
            };
            let corner = (f64::from(corner.x) + x, f64::from(corner.y) + y);
            look = look.with_position(PhysicalPosition::new(corner.0, corner.1));
        }
        let window = windows.create_window(look);
        let window = Rc::new(window.map_err(|error| error.to_string())?);
        let context = Context::new(Rc::clone(&window)).map_err(|error| error.to_string())?;
        let surface = Surface::new(&context, Rc::clone(&window));
        window.request_redraw();
        Ok(Self {
            id,
            is_question,
            surface: surface.map_err(|error| error.to_string())?,
            window,
            text,
            scale: scale as f32,
            drawing,
            pointer: (-1.0, -1.0),
            chosen: 0,
            is_shown: false,
            answers,
        })
    }

    pub fn is(&self, window: WindowId) -> bool {
        self.window.id() == window
    }

    pub fn take(&mut self, event: &WindowEvent, pen: &mut Pen) -> Result<(), String> {
        match event {
            WindowEvent::RedrawRequested => self.show().map_err(|error| error.to_string())?,
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.scale = *scale_factor as f32;
                self.draw(pen);
                let size = PhysicalSize::new(self.drawing.width, self.drawing.height);
                let _ = self.window.request_inner_size(size);
            }
            WindowEvent::Resized(_) => self.window.request_redraw(),
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = (position.x as f32, position.y as f32);
                let icon = match self.under_pointer() {
                    Some(_) => CursorIcon::Pointer,
                    None => CursorIcon::Default,
                };
                self.window.set_cursor(icon);
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                if let Some(answer) = self.under_pointer() {
                    self.say(answer);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => self.key(event, pen),
            WindowEvent::CloseRequested => self.say(Answer::No),
            _ => {}
        }
        Ok(())
    }

    fn key(&mut self, event: &KeyEvent, pen: &mut Pen) {
        if event.state != ElementState::Pressed || event.repeat {
            return;
        }
        match event.logical_key {
            Key::Named(NamedKey::Tab) => {
                self.chosen = (self.chosen + 1) % buttons(self.is_question).len();
                self.draw(pen);
                self.window.request_redraw();
            }
            Key::Named(NamedKey::Enter | NamedKey::Space) => {
                self.say(buttons(self.is_question)[self.chosen].answer);
            }
            Key::Named(NamedKey::Escape) if self.is_question => self.say(Answer::No),
            _ => {}
        }
    }

    fn draw(&mut self, pen: &mut Pen) {
        let buttons = buttons(self.is_question);
        self.drawing = pen.draw(&self.text, buttons, self.chosen, self.scale);
    }

    fn show(&mut self) -> Result<(), softbuffer::SoftBufferError> {
        let size = self.window.inner_size();
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return Ok(());
        };
        self.surface.resize(width, height)?;
        let mut pixels = self.surface.buffer_mut()?;
        self.drawing.copy_to(&mut pixels, size.width);
        self.window.pre_present_notify();
        pixels.present()?;
        if !std::mem::replace(&mut self.is_shown, true) {
            self.say(Answer::Shown);
        }
        Ok(())
    }

    fn under_pointer(&self) -> Option<Answer> {
        let (x, y) = self.pointer;
        let is_inside = |spot: &&Spot| spot.contains(x, y);
        let spot = self.drawing.spots.iter().find(is_inside)?;
        Some(spot.answer)
    }

    fn say(&self, answer: Answer) {
        let _ = self.answers.send(answer);
    }
}

/// The first one is chosen for the keyboard, so Enter never lets somebody in by accident.
const fn buttons(is_question: bool) -> &'static [Button] {
    if is_question {
        &[
            Button {
                label: "Refuse",
                answer: Answer::No,
                is_main: false,
            },
            Button {
                label: "Allow",
                answer: Answer::Yes,
                is_main: true,
            },
        ]
    } else {
        &[Button {
            label: "End",
            answer: Answer::No,
            is_main: false,
        }]
    }
}

/// On X11 the line is on every desktop, like a panel.
#[cfg(target_os = "linux")]
fn attributes(is_question: bool) -> WindowAttributes {
    use winit::platform::x11::{WindowAttributesExtX11, WindowType};

    let kind = if is_question {
        WindowType::Dialog
    } else {
        WindowType::Dock
    };
    Window::default_attributes()
        .with_x11_window_type(vec![kind])
        .with_name("labtether-screen", "LabTether")
}

#[cfg(target_os = "windows")]
fn attributes(_is_question: bool) -> WindowAttributes {
    use winit::platform::windows::WindowAttributesExtWindows;

    Window::default_attributes().with_skip_taskbar(true)
}

#[cfg(target_os = "macos")]
fn attributes(_is_question: bool) -> WindowAttributes {
    use winit::platform::macos::WindowAttributesExtMacOS;

    // The first click counts, although the window is not the active one.
    Window::default_attributes().with_accepts_first_mouse(true)
}
