//! Moving through the window without a mouse: a highlight that a controller
//! moves from one thing that can be clicked to the next.
//!
//! Everything clickable says where it is while it is drawn ([`Nav::nav`]).
//! A move picks the nearest one in that direction and a press clicks it, so
//! pages need no order of their own. Where scrolling could bring up more
//! ([`Nav::nav_scroll`]), that is tried before the highlight leaves the area. A
//! dialog covers what is under it ([`Nav::nav_layer`]); once it closes, the
//! highlight is back where it was.

use std::cell::RefCell;
use std::collections::VecDeque;

use gpui_kit::component::button::Button;
use gpui_kit::*;

use crate::theme::palette;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// What a controller asks for, done once the next frame says where things are.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ask {
    Move(Dir),
    /// Click what is highlighted.
    Press,
    /// Its context menu.
    Menu,
    /// To the page's first text field.
    Field,
    /// Scroll what is highlighted by this many pixels.
    Scroll(f32),
    /// Scroll it by this part of its visible height.
    ScrollPage(f32),
    /// After a scroll that looked for more in this direction: where the highlight was.
    Look(Dir, f32),
}

/// A thing on screen: the ids around it, and which of those without an id of
/// their own it is.
type SpotId = (GlobalElementId, usize);

#[derive(Debug, Clone)]
struct Spot<Id> {
    id: Id,
    /// The part that can be seen.
    visible: Rect,
    /// All of it.
    full: Rect,
    /// A text field: pressing it needs a keyboard.
    text: bool,
}

/// Bounds in plain numbers.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Rect {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Rect {
    fn width(&self) -> f32 {
        self.right - self.left
    }
    fn height(&self) -> f32 {
        self.bottom - self.top
    }
    fn center(&self) -> (f32, f32) {
        ((self.left + self.right) / 2., (self.top + self.bottom) / 2.)
    }
    fn has(&self, (x, y): (f32, f32)) -> bool {
        (self.left..=self.right).contains(&x) && (self.top..=self.bottom).contains(&y)
    }
    /// `other` is in here and smaller.
    fn holds(&self, other: &Rect) -> bool {
        self != other
            && self.left <= other.left + 1.
            && self.top <= other.top + 1.
            && self.right >= other.right - 1.
            && self.bottom >= other.bottom - 1.
            && self.width() * self.height() > other.width() * other.height() + 1.
    }
    fn bounds(&self) -> Bounds<Pixels> {
        Bounds { origin: point(px(self.left), px(self.top)), size: size(px(self.width()), px(self.height())) }
    }
}

impl From<Bounds<Pixels>> for Rect {
    fn from(b: Bounds<Pixels>) -> Self {
        Rect { left: b.left().into(), top: b.top().into(), right: b.right().into(), bottom: b.bottom().into() }
    }
}

/// How far `to` is from `from` in direction `dir`; `None` when it isn't there.
/// What lies straight ahead comes before what is closer but to the side.
fn distance(from: &Rect, to: &Rect, dir: Dir) -> Option<f32> {
    const SLACK: f32 = 3.;
    // Both seen as if `dir` were down: (start, end) ahead and (start, end) across.
    let turned = |r: &Rect| match dir {
        Dir::Down => (r.top, r.bottom, r.left, r.right),
        Dir::Up => (-r.bottom, -r.top, r.left, r.right),
        Dir::Right => (r.left, r.right, r.top, r.bottom),
        Dir::Left => (-r.right, -r.left, r.top, r.bottom),
    };
    let (_, from_end, from_a, from_b) = turned(from);
    let (to_start, _, to_a, to_b) = turned(to);
    if to_start < from_end - SLACK {
        return None;
    }
    let ahead = (to_start - from_end).max(0.);
    let aside = (to_a - from_b).max(from_a - to_b).max(0.);
    // Going across, a row's neighbours line up; going down, columns only roughly do.
    // Down from something wider, such as a switch across the page, what starts
    // nearest its start comes first, as text is read.
    // (A button reaches a little past the row it lines up with.)
    const EDGE: f32 = 16.;
    let spans = matches!(dir, Dir::Up | Dir::Down) && from_a <= to_a + EDGE && to_b <= from_b + EDGE && to_b - to_a < from_b - from_a;
    let off_center = if spans { (to_a - from_a).max(0.) } else { ((to_a + to_b) - (from_a + from_b)).abs() / 2. };
    Some(ahead + 4. * aside + 0.3 * off_center)
}

/// The spot to go to from `from`, among those `allowed`. A group's spots
/// (a card's buttons) come before others'; up and down go from one group to
/// the next.
fn nearest<Id>(spots: &[Spot<Id>], groups: &[Rect], from: &Rect, dir: Dir, allowed: impl Fn(&Spot<Id>) -> bool) -> Option<usize> {
    let spots = || spots.iter().enumerate().filter(|(_, s)| allowed(s) && s.visible != *from);
    let best_where = |keep: &dyn Fn(&Spot<Id>) -> bool| {
        spots()
            .filter(|(_, s)| keep(s))
            .filter_map(|(i, s)| Some((i, distance(from, &s.visible, dir)?)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };
    let best = |inside: Option<&Rect>| best_where(&|s| inside.is_none_or(|r| r.holds(&s.visible)));
    let group_of = |r: &Rect| {
        let center = r.center();
        groups.iter().filter(|g| g.has(center)).min_by(|a, b| (a.width() * a.height()).total_cmp(&(b.width() * b.height()))).copied()
    };
    let own = group_of(from);
    if let Some(own) = own
        && let Some(i) = best_where(&|s| own.has(s.visible.center()))
    {
        return Some(i);
    }
    if matches!(dir, Dir::Up | Dir::Down) && !groups.is_empty() {
        // The nearest group, or spot outside one; then what in it is nearest.
        let unit = |s: &Spot<Id>| group_of(&s.visible).unwrap_or(s.visible);
        let next = spots()
            .map(|(_, s)| unit(s))
            .filter(|u| Some(*u) != own)
            .filter_map(|u| Some((u, distance(from, &u, dir)?)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((next, _)) = next {
            return best_where(&|s| unit(s) == next);
        }
    }
    if matches!(dir, Dir::Left | Dir::Right) {
        // Into a row, along its buttons, back out to the row, then beyond it.
        if dir == Dir::Right
            && let Some((i, _)) = spots().filter(|(_, s)| from.holds(&s.visible)).min_by(|a, b| a.1.visible.left.total_cmp(&b.1.visible.left))
        {
            return Some(i);
        }
        let row = spots()
            .filter(|(_, s)| s.visible.holds(from))
            .min_by(|a, b| (a.1.visible.width() * a.1.visible.height()).total_cmp(&(b.1.visible.width() * b.1.visible.height())));
        if let Some((row, s)) = row {
            match best(Some(&s.visible)) {
                Some(i) => return Some(i),
                None if dir == Dir::Left => return Some(row),
                None => {}
            }
        }
    }
    best(None)
}

struct State<Id> {
    /// A controller is being used: the highlight and the button hints show.
    active: bool,
    spots: Vec<Spot<Id>>,
    /// The visible part of every area that can scroll.
    areas: Vec<Rect>,
    /// The visible part of everything whose spots go together.
    groups: Vec<Rect>,
    /// How many dialogs are on top of each other.
    depth: usize,
    /// There was one in the last whole frame.
    dialog: bool,
    /// The first spot of the page's content, where a highlight starts.
    start: usize,
    /// The highlight, per dialog: what it is on and where that was last.
    current: Vec<Option<(Id, Rect)>>,
    asks: VecDeque<Ask>,
    /// Everything was drawn anew, so a spot that isn't there is gone.
    complete: bool,
    /// Something scrolled: the pointer has to follow the highlight.
    follow: bool,
    /// A menu or drop-down list is open and has the controller.
    menu: bool,
}

/// What has to happen outside of drawing.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Act {
    Hover((f32, f32)),
    Click { at: (f32, f32), right: bool, text: bool },
    Wheel { at: (f32, f32), by: f32 },
    /// Draw everything again: a spot is missing, or there is more to do.
    Redraw,
}

impl<Id: Clone + PartialEq> State<Id> {
    const fn new() -> Self {
        State {
            active: false,
            spots: Vec::new(),
            areas: Vec::new(),
            groups: Vec::new(),
            depth: 0,
            dialog: false,
            start: 0,
            current: Vec::new(),
            asks: VecDeque::new(),
            complete: false,
            follow: false,
            menu: false,
        }
    }

    /// A frame begins: everything says where it is again.
    fn begin(&mut self) {
        self.spots.clear();
        self.areas.clear();
        self.groups.clear();
        self.depth = 0;
        self.start = 0;
    }

    /// A dialog begins: what was drawn so far is under it.
    fn layer(&mut self) {
        self.spots.clear();
        self.areas.clear();
        self.groups.clear();
        self.depth += 1;
        self.start = 0;
    }

    fn add(&mut self, spot: Spot<Id>) {
        self.spots.push(spot);
    }

    fn seen(spot: &Spot<Id>) -> bool {
        spot.visible.width() >= 4. && spot.visible.height() >= (spot.full.height() * 0.3).min(8.)
    }

    /// The innermost area that scrolls with what is at `at`.
    fn area(&self, at: &Rect) -> Option<Rect> {
        let center = at.center();
        self.areas.iter().filter(|a| a.has(center)).min_by(|a, b| (a.width() * a.height()).total_cmp(&(b.width() * b.height()))).copied()
    }

    fn spot(&self, id: &Id) -> Option<&Spot<Id>> {
        self.spots.iter().find(|s| s.id == *id && Self::seen(s))
    }

    /// Where the highlight is drawn.
    fn highlight(&self) -> Option<Rect> {
        let (id, _) = self.current.get(self.depth)?.as_ref()?;
        (self.active && !self.menu).then(|| self.spot(id).map(|s| s.visible)).flatten()
    }

    fn wheel(&mut self, at: (f32, f32), by: f32, acts: &mut Vec<Act>) {
        self.follow = true;
        acts.push(Act::Wheel { at, by });
        acts.push(Act::Redraw);
    }

    fn select(&mut self, i: usize, acts: &mut Vec<Act>) {
        let spot = self.spots[i].clone();
        self.current[self.depth] = Some((spot.id.clone(), spot.visible));
        // All of it has to be seen, and a bit of what comes after it.
        let area = self.area(&spot.visible);
        let (above, below) = (spot.visible.top - spot.full.top, spot.full.bottom - spot.visible.bottom);
        if area.is_some_and(|a| spot.full.height() < a.height()) && (above > 1. || below > 1.) {
            let by = if above > 1. { above + 8. } else { -(below + 8.) };
            self.wheel(spot.visible.center(), by, acts);
        } else {
            acts.push(Act::Hover(spot.visible.center()));
        }
    }

    /// All spots of a frame are known: follow the highlight, do what was asked.
    fn end(&mut self) -> Vec<Act> {
        let mut acts = Vec::new();
        let complete = std::mem::take(&mut self.complete);
        self.dialog = self.depth > 0;
        if !self.active {
            self.asks.clear();
            return acts;
        }
        self.current.resize(self.depth + 1, None);
        let ask = complete.then(|| self.asks.pop_front()).flatten();
        let first = (self.start..self.spots.len()).chain(0..self.start).find(|i| Self::seen(&self.spots[*i]));

        if ask == Some(Ask::Field) {
            if let Some(i) = (self.start..self.spots.len()).find(|i| self.spots[*i].text && Self::seen(&self.spots[*i])) {
                self.select(i, &mut acts);
            }
            if !self.asks.is_empty() {
                acts.push(Act::Redraw);
            }
            return acts;
        }

        let Some((id, last)) = self.current[self.depth].clone() else {
            // Only a whole frame shows which one comes first.
            if !complete {
                acts.push(Act::Redraw);
            } else if let Some(i) = first {
                self.select(i, &mut acts);
                // The first push shows the highlight; only a press on what it landed on waits for the next.
                if !self.asks.is_empty() {
                    acts.push(Act::Redraw);
                }
            }
            return acts;
        };
        let spot = self.spot(&id).cloned();
        let at = spot.as_ref().map_or(last, |s| s.visible);
        if let Some(s) = &spot {
            self.current[self.depth] = Some((s.id.clone(), s.visible));
        } else if !complete {
            acts.push(Act::Redraw);
            return acts;
        }
        match ask {
            None | Some(Ask::Field) => {
                // It is gone (removed, filtered out): the closest one instead.
                if spot.is_none() && !self.spots.iter().any(|s| s.id == id) {
                    let (x, y) = at.center();
                    let away = |s: &Spot<Id>| (s.visible.center().0 - x).hypot(s.visible.center().1 - y);
                    let near = self.spots.iter().enumerate().filter(|(_, s)| Self::seen(s)).min_by(|a, b| away(a.1).total_cmp(&away(b.1)));
                    if let Some(i) = near.map(|(i, _)| i) {
                        self.select(i, &mut acts);
                    }
                } else if complete && std::mem::take(&mut self.follow) {
                    acts.extend(spot.map(|s| Act::Hover(s.visible.center())));
                }
            }
            Some(Ask::Press | Ask::Menu) => {
                if let Some(s) = &spot {
                    acts.push(Act::Click { at: s.visible.center(), right: ask == Some(Ask::Menu), text: s.text });
                    acts.push(Act::Redraw);
                }
            }
            Some(Ask::Scroll(by)) => {
                let area = self.scrolled(&at);
                self.wheel(area.center(), by, &mut acts);
            }
            Some(Ask::ScrollPage(part)) => {
                let area = self.scrolled(&at);
                self.wheel(area.center(), part * area.height(), &mut acts);
            }
            Some(Ask::Move(dir)) => self.step(dir, at, None, &mut acts),
            // A few pixels (a list's padding) show nothing more.
            Some(Ask::Look(dir, top)) => self.step(dir, at, Some(spot.is_none() || (at.top - top).abs() > 8.), &mut acts),
        }
        if !self.asks.is_empty() {
            acts.push(Act::Redraw);
        }
        acts
    }

    /// What the right stick scrolls: the highlight's area, else the largest.
    fn scrolled(&self, at: &Rect) -> Rect {
        let largest = || self.areas.iter().max_by(|a, b| (a.width() * a.height()).total_cmp(&(b.width() * b.height()))).copied();
        self.area(at).or_else(largest).unwrap_or(*at)
    }

    /// One step from `from`. `scrolled` says whether a scroll to look for
    /// more moved anything.
    fn step(&mut self, dir: Dir, from: Rect, scrolled: Option<bool>, acts: &mut Vec<Act>) {
        let area = self.area(&from).filter(|_| matches!(dir, Dir::Up | Dir::Down));
        let here = area.and_then(|a| nearest(&self.spots, &self.groups, &from, dir, |s| Self::seen(s) && a.has(s.visible.center())));
        match (here, area, scrolled) {
            (Some(i), _, _) => self.select(i, acts),
            (None, Some(area), None) => {
                let by = (from.height() * 1.5).max(64.).min(area.height() * 0.6);
                self.asks.push_front(Ask::Look(dir, from.top));
                self.wheel(from.center(), if dir == Dir::Down { -by } else { by }, acts);
            }
            // There was more to see: that is this push's step.
            (None, Some(_), Some(true)) => {}
            _ => {
                if let Some(i) = nearest(&self.spots, &self.groups, &from, dir, Self::seen) {
                    self.select(i, acts);
                }
            }
        }
    }
}

thread_local! {
    /// The window's spots. Drawing and input are on one thread.
    static NAV: RefCell<State<SpotId>> = const { RefCell::new(State::new()) };
    /// Our own mouse events are being handled.
    static OURS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Where the real mouse was last.
    static MOUSE: std::cell::Cell<Option<(f32, f32)>> = const { std::cell::Cell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut State<SpotId>) -> R) -> R {
    NAV.with_borrow_mut(f)
}

/// A controller is being used.
pub fn active() -> bool {
    with(|n| n.active)
}

/// A dialog is open.
pub fn in_dialog() -> bool {
    with(|n| n.dialog)
}

/// Something asked for is not done and drawn yet.
pub fn busy() -> bool {
    with(|n| n.active && (n.complete || !n.asks.is_empty()))
}

/// An open menu or drop-down list: it has the keyboard's focus and its own keys.
pub fn menu_is_open(window: &Window) -> bool {
    window.context_stack().iter().any(|c| c.contains("PopupMenu") || c.contains("List"))
}

/// The view is about to be drawn.
pub fn begin_frame() {
    with(State::begin);
}

/// Another page opened: start at its first item.
pub fn restart() {
    with(|n| n.current.clear());
}

/// Ask for something; it is done once everything has been drawn anew.
pub fn ask(ask: Ask, window: &mut Window) {
    with(|n| {
        n.active = true;
        // A held stick must not run on after it is let go.
        if n.asks.len() < 4 {
            n.asks.push_back(ask);
        }
        n.complete = true;
    });
    window.refresh();
}

/// Show the highlight without moving it.
pub fn wake(window: &mut Window) {
    with(|n| {
        n.active = true;
        n.complete = true;
    });
    window.refresh();
}

/// The bounds of the element this is a child of, as `note` gets them.
fn marker(note: impl FnOnce(Bounds<Pixels>, &mut Window) + 'static) -> impl IntoElement {
    canvas(move |bounds, window, _| note(bounds, window), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
}

fn add(bounds: Bounds<Pixels>, pad: f32, text: bool, window: &mut Window) {
    let seen = window.content_mask().bounds.intersect(&bounds);
    let wider = |mut r: Rect| {
        if r.width() > 0. && r.height() > 0. {
            r.left -= pad;
            r.right += pad;
        }
        r
    };
    let (visible, full) = (wider(seen.into()), wider(bounds.into()));
    let id = window.with_global_id("nav".into(), |id, _| id.clone());
    with(|n| {
        let nth = n.spots.iter().filter(|s| s.id.0 == id).count();
        n.add(Spot { id: (id, nth), visible, full, text });
    });
}

pub trait Nav: ParentElement + Sized {
    /// Something a click does something with.
    fn nav(self) -> Self {
        self.child(marker(|bounds, window| add(bounds, 0., false, window)))
    }

    /// Holds a text field.
    fn nav_text(self) -> Self {
        self.child(marker(|bounds, window| add(bounds, 0., true, window)))
    }

    /// Scrolls up and down. (This child scrolls along: the area's height is
    /// that of the clipping, its width its own.)
    fn nav_scroll(self) -> Self {
        self.child(marker(|bounds, window| {
            let (area, own) = (Rect::from(window.content_mask().bounds), Rect::from(bounds));
            let area = Rect { left: area.left.max(own.left), right: area.right.min(own.right), ..area };
            with(|n| n.areas.push(area));
        }))
    }

    /// Its spots go together, as a card's buttons do: the highlight goes
    /// along them before it leaves, and comes to them as one.
    fn nav_group(self) -> Self {
        self.child(marker(|bounds, window| {
            let seen = window.content_mask().bounds.intersect(&bounds);
            with(|n| n.groups.push(seen.into()));
        }))
    }

    /// Covers everything drawn before it. Its first child.
    fn nav_layer(self) -> Self {
        self.child(marker(|_, _| with(State::layer)))
    }

    /// What the page is about: the highlight starts here. Its first child.
    fn nav_start(self) -> Self {
        self.child(marker(|_, _| with(|n| n.start = n.spots.len())))
    }
}

impl<T: ParentElement> Nav for T {}

/// A button with a label.
pub fn button(id: impl Into<ElementId>) -> Button {
    Button::new(id).child(marker(|bounds, window| add(bounds, 6., false, window)))
}

/// A button with only an icon, `side` pixels wide and high. (Any child would
/// make it as wide as one with a label.)
pub fn icon_button(id: impl Into<ElementId>, side: f32) -> Button {
    Button::new(id).child(marker(|bounds, window| add(bounds, 0., false, window))).size(px(side)).px_0()
}

/// A check box, switch or other control that can't have a child of its own.
pub fn control(control: impl IntoElement) -> Div {
    div().child(control).nav()
}

/// [`control`] as wide as its place.
pub fn field(field: impl IntoElement) -> Div {
    div().w_full().child(field).nav()
}

pub fn text_field(field: impl IntoElement) -> Div {
    div().w_full().child(field).nav_text()
}

/// A list that only draws its visible rows.
pub fn list(list: impl IntoElement) -> Div {
    div().size_full().child(list).child(marker(|bounds, window| {
        let area = window.content_mask().bounds.intersect(&bounds).into();
        with(|n| n.areas.push(area));
    }))
}

/// The highlight, over everything else. The window's last child: it is drawn
/// when everything clickable is known.
pub fn highlight() -> impl IntoElement {
    let before = |_: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
        let acts = with(State::end);
        if !acts.is_empty() {
            window.defer(cx, move |window, cx| acts.into_iter().for_each(|act| perform(act, window, cx)));
        }
        if active() {
            // Only known once the frame is done.
            window.defer(cx, |window, _| {
                let menu = menu_is_open(window);
                if with(|n| std::mem::replace(&mut n.menu, menu)) != menu {
                    window.refresh();
                }
            });
        }
        with(|n| n.highlight())
    };
    let paint = |_: Bounds<Pixels>, at: Option<Rect>, window: &mut Window, _: &mut App| {
        if let Some(at) = at {
            // A gap between the ring and the control, which may be the same colour.
            let ring = at.bounds().dilate(px(4.));
            let color = palette().primary;
            window.paint_quad(quad(ring, px(8.), color.opacity(0.10), px(2.), color, BorderStyle::Solid));
        }
        window.on_mouse_event(|event: &MouseMoveEvent, phase, window, _| {
            if phase == DispatchPhase::Capture && !OURS.get() {
                mouse_moved(event.position, window);
            }
        });
    };
    deferred(canvas(before, paint).absolute().top_0().left_0().size_full()).with_priority(10_000)
}

/// The real mouse takes over once it really moves.
fn mouse_moved(to: Point<Pixels>, window: &mut Window) {
    let to = (f32::from(to.x), f32::from(to.y));
    let from = MOUSE.replace(Some(to));
    if active() && from.is_some_and(|from| (to.0 - from.0).hypot(to.1 - from.1) > 2.) {
        with(|n| n.active = false);
        window.refresh();
    }
}

fn perform(act: Act, window: &mut Window, cx: &mut App) {
    let at = |(x, y): (f32, f32)| point(px(x), px(y));
    let modifiers = Modifiers::default();
    OURS.set(true);
    match act {
        Act::Redraw => {
            with(|n| n.complete = true);
            window.refresh();
        }
        Act::Hover(to) => {
            window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position: at(to), pressed_button: None, modifiers }), cx);
        }
        Act::Wheel { at: to, by } => {
            let delta = ScrollDelta::Pixels(point(px(0.), px(by)));
            let event = ScrollEvent { position: at(to), delta, modifiers, touch_phase: TouchPhase::Moved, source: ScrollSource::Pointer };
            window.dispatch_event(PlatformInput::Scroll(event), cx);
        }
        Act::Click { at: to, right, text } => {
            let (position, button) = (at(to), if right { MouseButton::Right } else { MouseButton::Left });
            window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers }), cx);
            window.dispatch_event(PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false }), cx);
            window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 }), cx);
            if text && !right {
                crate::gamepad::show_keyboard();
            }
        }
    }
    OURS.set(false);
}

#[cfg(test)]
mod tests {
    use super::{Act, Ask, Dir, Rect, Spot, State, nearest};

    fn spot(id: &'static str, left: f32, top: f32, width: f32, height: f32) -> Spot<&'static str> {
        let r = Rect { left, top, right: left + width, bottom: top + height };
        Spot { id, visible: r, full: r, text: false }
    }

    fn go(spots: &[Spot<&'static str>], from: &str, dir: Dir) -> Option<&'static str> {
        go_in(spots, &[], from, dir)
    }

    fn go_in(spots: &[Spot<&'static str>], groups: &[Rect], from: &str, dir: Dir) -> Option<&'static str> {
        let from = spots.iter().find(|s| s.id == from).unwrap().visible;
        nearest(spots, groups, &from, dir, |_| true).map(|i| spots[i].id)
    }

    /// A menu on the left, three table rows with two buttons each.
    fn table() -> Vec<Spot<&'static str>> {
        let mut spots = vec![spot("menu-a", 0., 40., 180., 30.), spot("menu-b", 0., 80., 180., 30.)];
        for (i, [row, on, more]) in [["r1", "r1-on", "r1-more"], ["r2", "r2-on", "r2-more"], ["r3", "r3-on", "r3-more"]].into_iter().enumerate() {
            let top = 100. + 40. * i as f32;
            spots.extend([spot(row, 200., top, 800., 40.), spot(on, 210., top + 8., 80., 24.), spot(more, 960., top + 8., 24., 24.)]);
        }
        spots
    }

    #[test]
    fn rows_and_their_buttons() {
        let t = table();
        assert_eq!(go(&t, "r1", Dir::Down), Some("r2"));
        assert_eq!(go(&t, "r3", Dir::Up), Some("r2"));
        // Into the row, along it, and back out.
        assert_eq!(go(&t, "r1", Dir::Right), Some("r1-on"));
        assert_eq!(go(&t, "r1-on", Dir::Right), Some("r1-more"));
        assert_eq!(go(&t, "r1-more", Dir::Right), None);
        assert_eq!(go(&t, "r1-more", Dir::Left), Some("r1-on"));
        assert_eq!(go(&t, "r1-on", Dir::Left), Some("r1"));
        // Down a column of buttons.
        assert_eq!(go(&t, "r1-more", Dir::Down), Some("r2-more"));
        assert_eq!(go(&t, "r3-more", Dir::Up), Some("r2-more"));
        // Out to the menu and back.
        assert_eq!(go(&t, "r1", Dir::Left), Some("menu-b"));
        assert_eq!(go(&t, "menu-b", Dir::Right), Some("r1"));
        assert_eq!(go(&t, "menu-a", Dir::Down), Some("menu-b"));
    }

    fn frame(n: &mut State<&'static str>, areas: &[Rect], spots: &[Spot<&'static str>]) -> Vec<Act> {
        n.begin();
        n.areas = areas.to_vec();
        for s in spots {
            n.add(s.clone());
        }
        n.complete = true;
        n.end()
    }

    fn on(n: &State<&'static str>) -> &'static str {
        n.current[n.depth].as_ref().map_or("", |c| c.0)
    }

    /// Cards with a button at the top right and more along the bottom
    /// (the Games page), under the page's own buttons.
    #[test]
    fn a_card_keeps_its_buttons_together() {
        let card = |top: f32, height: f32| Rect { left: 1120., top, right: 1680., bottom: top + height };
        let groups = [card(120., 110.), card(240., 130.), card(380., 110.)];
        let spots = [
            spot("import", 1365., 60., 145., 20.),
            spot("scan", 1515., 60., 165., 20.),
            spot("c1-manage", 1607., 135., 58., 22.),
            spot("c1-folder", 1133., 190., 127., 22.),
            spot("c2-manage", 1607., 252., 58., 22.),
            spot("c2-folder", 1133., 330., 127., 22.),
            spot("c2-open", 1274., 330., 106., 22.),
            spot("c3-manage", 1607., 392., 58., 22.),
            spot("c3-folder", 1133., 450., 127., 22.),
        ];
        let go = |from, dir| go_in(&spots, &groups, from, dir);
        assert_eq!(go("import", Dir::Down), Some("c1-manage"), "the first card, not a button further down");
        assert_eq!(go("c2-open", Dir::Right), Some("c2-manage"), "its own card's, not the next one's");
        assert_eq!(go("c2-folder", Dir::Up), Some("c2-manage"));
        assert_eq!(go("c2-manage", Dir::Down), Some("c2-open"));
        assert_eq!(go("c2-open", Dir::Down), Some("c3-folder"));
        assert_eq!(go("c2-manage", Dir::Up), Some("c1-manage"));
        assert_eq!(go("c3-manage", Dir::Right), None);
    }

    /// The file picker: places, the "Up" button, then a list of files.
    /// (Buttons reach 6 pixels to each side, past the list's rows.)
    #[test]
    fn up_from_a_list_comes_to_the_button_above_it() {
        let spots = [
            spot("home", 131., 622., 60., 24.),
            spot("downloads", 189., 622., 102., 24.),
            spot("up", 125., 657., 57., 22.),
            spot("first", 136., 697., 582., 22.),
            spot("second", 136., 722., 582., 22.),
        ];
        assert_eq!(go(&spots, "second", Dir::Up), Some("first"));
        assert_eq!(go(&spots, "first", Dir::Up), Some("up"));
        assert_eq!(go(&spots, "up", Dir::Up), Some("home"));
        // The list is at its top: the push leaves it.
        let list = Rect { left: 131., top: 690., right: 723., bottom: 990. };
        let mut n = State::new();
        n.active = true;
        n.current = vec![Some(("first", spots[3].visible))];
        n.asks.push_back(Ask::Move(Dir::Up));
        frame(&mut n, &[list], &spots);
        frame(&mut n, &[list], &spots);
        assert_eq!(on(&n), "up");
    }

    #[test]
    fn down_from_a_whole_row_comes_to_the_first_below() {
        // A switch across the page, then a button, then two side by side (Settings).
        let spots = [
            spot("switch", 0., 0., 640., 24.),
            spot("handle", 0., 140., 170., 26.),
            spot("menu", 0., 175., 190., 26.),
            spot("steam", 196., 175., 100., 26.),
        ];
        assert_eq!(go(&spots, "switch", Dir::Down), Some("handle"));
        assert_eq!(go(&spots, "handle", Dir::Down), Some("menu"));
        assert_eq!(go(&spots, "steam", Dir::Up), Some("handle"));
    }

    #[test]
    fn the_first_push_only_shows_the_highlight() {
        let mut n = State::new();
        assert!(frame(&mut n, &[], &table()).is_empty(), "nothing without a controller");
        n.active = true;
        n.asks.push_back(Ask::Move(Dir::Down));
        frame(&mut n, &[], &table());
        assert_eq!(on(&n), "menu-a");
        assert!(n.asks.is_empty());
        n.asks.push_back(Ask::Press);
        let acts = frame(&mut n, &[], &table());
        assert_eq!(acts[0], Act::Click { at: (90., 55.), right: false, text: false });
    }

    #[test]
    fn the_search_field_is_reached_at_once() {
        let mut spots = table();
        spots.push(Spot { text: true, ..spot("search", 200., 60., 200., 30.) });
        let mut n = State::new();
        n.active = true;
        n.asks.push_back(Ask::Field);
        frame(&mut n, &[], &spots);
        assert_eq!(on(&n), "search");
    }

    #[test]
    fn a_menu_hides_the_highlight() {
        let mut n = State::new();
        n.active = true;
        frame(&mut n, &[], &table());
        assert!(n.highlight().is_some());
        n.menu = true;
        assert!(n.highlight().is_none());
    }

    #[test]
    fn a_list_scrolls_before_the_highlight_leaves_it() {
        let list = Rect { left: 200., top: 100., right: 1000., bottom: 220. };
        let footer = spot("footer", 200., 230., 100., 30.);
        let rows = |names: [&'static str; 3]| {
            let mut spots: Vec<_> = names.into_iter().enumerate().map(|(i, r)| spot(r, 200., 100. + 40. * i as f32, 800., 40.)).collect();
            spots.push(footer.clone());
            spots
        };
        let mut n = State::new();
        n.active = true;
        n.current = vec![Some(("r3", rows(["r1", "r2", "r3"])[2].visible))];
        n.asks.push_back(Ask::Move(Dir::Down));
        let acts = frame(&mut n, &[list], &rows(["r1", "r2", "r3"]));
        assert!(matches!(acts[0], Act::Wheel { by, .. } if by < 0.), "{acts:?}");
        assert_eq!(on(&n), "r3");
        // The list moved: the next row is there.
        frame(&mut n, &[list], &rows(["r2", "r3", "r4"]));
        assert_eq!(on(&n), "r4");
        // At its end nothing moves: on to what comes after the list.
        n.asks.push_back(Ask::Move(Dir::Down));
        frame(&mut n, &[list], &rows(["r2", "r3", "r4"]));
        assert_eq!(on(&n), "r4");
        frame(&mut n, &[list], &rows(["r2", "r3", "r4"]));
        assert_eq!(on(&n), "footer");
    }

    /// A short list in a tall box (the file picker): its padding lets it
    /// move a few pixels, which shows nothing more.
    #[test]
    fn a_list_that_barely_moves_is_left_on_the_same_push() {
        let list = Rect { left: 200., top: 100., right: 1000., bottom: 400. };
        let rows = |shift: f32| vec![spot("r1", 200., 104. - shift, 800., 30.), spot("r2", 200., 134. - shift, 800., 30.), spot("footer", 200., 410., 100., 30.)];
        let mut n = State::new();
        n.active = true;
        n.current = vec![Some(("r2", rows(0.)[1].visible))];
        n.asks.push_back(Ask::Move(Dir::Down));
        let acts = frame(&mut n, &[list], &rows(0.));
        assert!(matches!(acts[0], Act::Wheel { .. }), "{acts:?}");
        frame(&mut n, &[list], &rows(3.));
        assert_eq!(on(&n), "footer");
    }

    #[test]
    fn a_dialog_takes_the_highlight_and_gives_it_back() {
        let mut n = State::new();
        n.active = true;
        n.current = vec![Some(("r2", table()[5].visible))];
        n.begin();
        table().into_iter().for_each(|s| n.add(s));
        n.layer();
        n.add(spot("ok", 500., 300., 80., 30.));
        n.complete = true;
        n.end();
        assert_eq!((n.depth, on(&n)), (1, "ok"));
        assert!(n.spots.iter().all(|s| s.id == "ok"), "what is under it can't be reached");
        frame(&mut n, &[], &table());
        assert_eq!((n.depth, on(&n)), (0, "r2"));
    }

    #[test]
    fn what_is_gone_hands_the_highlight_to_its_neighbour() {
        let mut n = State::new();
        n.active = true;
        n.current = vec![Some(("r3", table()[8].visible))];
        let left: Vec<_> = table().into_iter().filter(|s| !s.id.starts_with("r3")).collect();
        // Not everything was drawn: look again first.
        n.begin();
        left.iter().for_each(|s| n.add(s.clone()));
        assert_eq!(n.end(), [Act::Redraw]);
        assert_eq!(on(&n), "r3");
        frame(&mut n, &[], &left);
        assert_eq!(on(&n), "r2");
    }

    #[test]
    fn a_half_hidden_row_is_brought_into_view() {
        let list = Rect { left: 200., top: 100., right: 1000., bottom: 160. };
        let mut half = spot("r2", 200., 140., 800., 40.);
        half.visible.bottom = 160.;
        let mut n = State::new();
        n.active = true;
        n.current = vec![Some(("r1", spot("r1", 200., 100., 800., 40.).visible))];
        n.asks.push_back(Ask::Move(Dir::Down));
        let acts = frame(&mut n, &[list], &[spot("r1", 200., 100., 800., 40.), half]);
        assert_eq!(on(&n), "r2");
        assert!(matches!(acts[0], Act::Wheel { by, .. } if by == -28.), "{acts:?}");
    }
}
