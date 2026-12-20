//! Controllers: a thread reads them and turns sticks and buttons into
//! [`Command`]s for the window, repeated while a direction is held.

use std::time::{Duration, Instant};

use futures::StreamExt as _;
use futures::channel::mpsc;
use gilrs::{Axis, Button as Pad, EventType, GamepadId, Gilrs};
use gpui_kit::*;

use crate::app::MainView;
use crate::nav::{self, Dir};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    A,
    B,
    X,
    Y,
    L1,
    R1,
    L2,
    R2,
    Menu,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Move(Dir),
    Press(Button),
    /// The right stick, -1 (up) to 1 (down), for one [`TICK`].
    Scroll(f32),
}

/// How often held input is looked at.
pub const TICK: Duration = Duration::from_millis(16);
/// A held direction repeats after this long, then this often.
const REPEAT_AFTER: Duration = Duration::from_millis(380);
const REPEAT_EVERY: Duration = Duration::from_millis(90);
/// How far a stick is pushed to count, and let go to count no longer.
const PUSHED: f32 = 0.55;
const LET_GO: f32 = 0.35;
/// Another controller is ignored this long after one was used: Steam shows
/// a controller a second time, as its own virtual one.
const ONE_AT_A_TIME: Duration = Duration::from_millis(500);

/// What is held, and since when.
#[derive(Default)]
struct Held {
    dpad: Option<Dir>,
    stick: (f32, f32),
    stick_dir: Option<Dir>,
    scroll: f32,
    /// The direction being repeated and when it comes next.
    next: Option<(Dir, Instant)>,
}

impl Held {
    fn event(&mut self, event: &EventType, now: Instant) -> Option<Command> {
        match *event {
            EventType::ButtonPressed(button, _) => match direction(button) {
                Some(dir) => {
                    self.dpad = Some(dir);
                    self.turn(now)
                }
                None => Some(Command::Press(match button {
                    Pad::South => Button::A,
                    Pad::East => Button::B,
                    Pad::West => Button::X,
                    Pad::North => Button::Y,
                    Pad::LeftTrigger => Button::L1,
                    Pad::RightTrigger => Button::R1,
                    Pad::LeftTrigger2 => Button::L2,
                    Pad::RightTrigger2 => Button::R2,
                    Pad::Start => Button::Menu,
                    _ => return None,
                })),
            },
            EventType::ButtonReleased(button, _) if direction(button).is_some() && self.dpad == direction(button) => {
                self.dpad = None;
                self.turn(now)
            }
            EventType::AxisChanged(axis, value, _) => {
                match axis {
                    Axis::LeftStickX => self.stick.0 = value,
                    Axis::LeftStickY => self.stick.1 = value,
                    Axis::RightStickY => self.scroll = if value.abs() < 0.2 { 0. } else { -value },
                    _ => {}
                }
                self.stick_dir = stick_direction(self.stick, self.stick_dir);
                self.turn(now)
            }
            EventType::Disconnected => {
                *self = Held::default();
                None
            }
            _ => None,
        }
    }

    /// The held direction may have changed: a new one counts at once.
    fn turn(&mut self, now: Instant) -> Option<Command> {
        let dir = self.dpad.or(self.stick_dir);
        if dir == self.next.map(|(d, _)| d) {
            return None;
        }
        self.next = dir.map(|d| (d, now + REPEAT_AFTER));
        dir.map(Command::Move)
    }

    fn tick(&mut self, now: Instant) -> Vec<Command> {
        let mut commands = Vec::new();
        if let Some((dir, at)) = &mut self.next
            && now >= *at
        {
            *at = now + REPEAT_EVERY;
            commands.push(Command::Move(*dir));
        }
        if self.scroll != 0. {
            commands.push(Command::Scroll(self.scroll));
        }
        commands
    }

    fn idle(&self) -> bool {
        self.next.is_none() && self.scroll == 0.
    }
}

fn direction(button: Pad) -> Option<Dir> {
    Some(match button {
        Pad::DPadUp => Dir::Up,
        Pad::DPadDown => Dir::Down,
        Pad::DPadLeft => Dir::Left,
        Pad::DPadRight => Dir::Right,
        _ => return None,
    })
}

/// The way a stick points. It keeps `last` until it is clearly let go or
/// pushed another way, so it doesn't flicker between two.
fn stick_direction((x, y): (f32, f32), last: Option<Dir>) -> Option<Dir> {
    let along = |dir| match dir {
        Dir::Up => y,
        Dir::Down => -y,
        Dir::Left => -x,
        Dir::Right => x,
    };
    if let Some(last) = last.filter(|d| along(*d) > LET_GO && along(*d) >= x.abs().max(y.abs()) * 0.7) {
        return Some(last);
    }
    let dir = [Dir::Up, Dir::Down, Dir::Left, Dir::Right].into_iter().max_by(|a, b| along(*a).total_cmp(&along(*b)))?;
    (along(dir) > PUSHED).then_some(dir)
}

/// `send` also gets whether the command only repeats one that is held.
fn read(mut send: impl FnMut(Command, bool) -> bool) {
    let mut gilrs = match Gilrs::new() {
        Ok(g) => g,
        Err(e) => {
            tracing::info!("no controller support: {e}");
            return;
        }
    };
    for (_, pad) in gilrs.gamepads() {
        tracing::info!("controller: {} ({})", pad.name(), pad.os_name());
    }
    let mut held = Held::default();
    let mut used: Option<(GamepadId, Instant)> = None;
    loop {
        let event = gilrs.next_event_blocking((!held.idle()).then_some(TICK));
        let now = Instant::now();
        if let Some(event) = event {
            if let EventType::Connected = event.event {
                let pad = gilrs.gamepad(event.id);
                tracing::info!("controller connected: {} ({})", pad.name(), pad.os_name());
            }
            let other = used.is_some_and(|(id, at)| id != event.id && (now - at < ONE_AT_A_TIME || !held.idle()));
            if !other {
                let command = held.event(&event.event, now);
                if command.is_some() || !held.idle() {
                    used = Some((event.id, now));
                }
                if command.is_some_and(|c| !send(c, false)) {
                    return;
                }
            }
        }
        if !held.tick(now).into_iter().all(|c| send(c, true)) {
            return;
        }
    }
}

/// Debug builds: commands by name on the standard input, one per line, to
/// try the window without a controller (`VORTEX_RS_PAD_STDIN=1`).
#[cfg(debug_assertions)]
fn read_names(mut send: impl FnMut(Command) -> bool) {
    for line in std::io::stdin().lines().map_while(Result::ok) {
        let command = match line.trim().to_lowercase().as_str() {
            "up" => Command::Move(Dir::Up),
            "down" => Command::Move(Dir::Down),
            "left" => Command::Move(Dir::Left),
            "right" => Command::Move(Dir::Right),
            "a" => Command::Press(Button::A),
            "b" => Command::Press(Button::B),
            "x" => Command::Press(Button::X),
            "y" => Command::Press(Button::Y),
            "l1" => Command::Press(Button::L1),
            "r1" => Command::Press(Button::R1),
            "l2" => Command::Press(Button::L2),
            "r2" => Command::Press(Button::R2),
            "menu" => Command::Press(Button::Menu),
            "scroll" => Command::Scroll(1.),
            _ => continue,
        };
        if !send(command) {
            return;
        }
    }
}

/// Read controllers for as long as the window is open.
pub fn start(window: &mut Window, cx: &mut Context<MainView>) {
    let (send, mut commands) = mpsc::unbounded();
    #[cfg(debug_assertions)]
    if std::env::var_os("VORTEX_RS_PAD_STDIN").is_some() {
        let send = send.clone();
        std::thread::spawn(move || read_names(|c| send.unbounded_send(c).is_ok()));
    }
    let started = std::thread::Builder::new().name("controllers".into()).spawn(move || {
        // A held stick must not run on after it is let go.
        read(|c, again| (again && !send.is_empty()) || send.unbounded_send(c).is_ok())
    });
    if let Err(e) = started {
        tracing::warn!("no controller support: {e}");
    }
    cx.spawn_in(window, async move |view, cx| {
        while let Some(command) = commands.next().await {
            // A press may open a menu, which then gets what comes after it.
            let since = Instant::now();
            while nav::busy() && since.elapsed() < Duration::from_secs(1) {
                cx.background_executor().timer(Duration::from_millis(5)).await;
            }
            if view.update_in(cx, |view, window, cx| view.controller(command, window, cx)).is_err() {
                return;
            }
        }
    })
    .detach();
}

/// The window is the one a controller is meant for. Gaming Mode gives input
/// only to the program in front, and has no active window.
pub fn is_for(window: &Window) -> bool {
    let played = cfg!(debug_assertions) && std::env::var_os("VORTEX_RS_PAD_STDIN").is_some();
    window.is_window_active() || played || std::env::var_os("GAMESCOPE_WAYLAND_DISPLAY").is_some()
}

/// Steam's on-screen keyboard, for a controller without keys of its own.
pub fn show_keyboard() {
    if cfg!(target_os = "linux")
        && let Err(e) = vortex_core::ipc::open_url("steam://open/keyboard")
    {
        tracing::debug!("no on-screen keyboard: {e}");
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Command, Held, stick_direction};
    use crate::nav::Dir;

    fn later(from: Instant, ms: u64) -> Instant {
        from + Duration::from_millis(ms)
    }

    #[test]
    fn a_held_direction_repeats_until_it_is_let_go() {
        let t = Instant::now();
        let mut held = Held { dpad: Some(Dir::Down), ..Default::default() };
        assert_eq!(held.turn(t), Some(Command::Move(Dir::Down)));
        assert!(!held.idle());
        assert!(held.tick(later(t, 100)).is_empty());
        assert_eq!(held.tick(later(t, 400)), [Command::Move(Dir::Down)]);
        assert!(held.tick(later(t, 450)).is_empty());
        assert_eq!(held.tick(later(t, 500)), [Command::Move(Dir::Down)]);
        held.dpad = None;
        assert_eq!(held.turn(later(t, 510)), None);
        assert!(held.idle() && held.tick(later(t, 900)).is_empty());
    }

    #[test]
    fn a_stick_points_one_way_at_a_time() {
        assert_eq!(stick_direction((0.1, 0.3), None), None, "barely touched");
        assert_eq!(stick_direction((0.1, 0.9), None), Some(Dir::Up));
        assert_eq!(stick_direction((0.1, -0.9), None), Some(Dir::Down));
        assert_eq!(stick_direction((-0.8, 0.2), None), Some(Dir::Left));
        // Diagonal: it stays what it was.
        assert_eq!(stick_direction((0.72, 0.68), Some(Dir::Up)), Some(Dir::Up));
        assert_eq!(stick_direction((0.9, 0.3), Some(Dir::Up)), Some(Dir::Right));
        assert_eq!(stick_direction((0., 0.4), Some(Dir::Up)), Some(Dir::Up), "on its way back");
        assert_eq!(stick_direction((0., 0.2), Some(Dir::Up)), None);
    }

    #[test]
    fn the_right_stick_scrolls_while_it_is_held() {
        let mut held = Held { scroll: -0.5, ..Default::default() };
        assert_eq!(held.tick(Instant::now()), [Command::Scroll(-0.5)]);
        held.scroll = 0.;
        assert!(held.idle());
    }
}
