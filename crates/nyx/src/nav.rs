//! Back and forward through the views Nyx has shown, like a browser: the mouse's side buttons,
//! the keyboard's Back and Forward keys, and Alt+Left / Alt+Right.

use crate::Live;
use slint::winit_030::winit::event::{ElementState, MouseButton, WindowEvent};
use slint::winit_030::winit::keyboard::{Key, NamedKey};
use slint::winit_030::{EventResult, WinitWindowAccessor};
use std::cell::Cell;
use std::rc::Rc;

/// A place in the app: the page, and on the Disks and Settings pages where within it.
#[derive(Clone, Copy, Debug)]
struct View {
    page: i32,
    disk_detail: bool,
    disk_sel: i32,
    section: i32,
}

/// the Disks and Settings pages
const DISKS: i32 = 4;
const SETTINGS: i32 = 9;

impl PartialEq for View {
    fn eq(&self, o: &Self) -> bool {
        self.page == o.page
            && (self.page != DISKS || (self.disk_detail == o.disk_detail && (!self.disk_detail || self.disk_sel == o.disk_sel)))
            && (self.page != SETTINGS || self.section == o.section)
    }
}

#[derive(Default)]
pub struct History {
    back: Vec<View>,
    fwd: Vec<View>,
    cur: Option<View>,
    /// -1 back, 1 forward, set by the input hook and handled on the next frame
    pub step: Rc<Cell<i8>>,
    /// a file dropped on the window, to find what is using it
    pub dropped: Rc<std::cell::RefCell<Option<std::path::PathBuf>>>,
}

fn read(live: &Live) -> View {
    View { page: live.get_page(), disk_detail: live.get_disk_detail(), disk_sel: live.get_disk_sel(), section: live.get_s_section() }
}

fn write(live: &Live, v: View) {
    live.set_page(v.page);
    if v.page == DISKS {
        live.set_disk_sel(v.disk_sel);
        live.set_disk_detail(v.disk_detail);
    }
    if v.page == SETTINGS {
        live.set_s_section(v.section);
    }
}

impl History {
    /// Every frame: moves back or forward if asked, and records a view the user went to.
    pub fn tick(&mut self, live: &Live) {
        match self.step.replace(0) {
            -1 => self.go(live, true),
            1 => self.go(live, false),
            _ => {}
        }
        let v = read(live);
        match self.cur {
            None => self.cur = Some(v),
            Some(c) if c != v => {
                self.back.push(c);
                if self.back.len() > 100 {
                    self.back.remove(0);
                }
                self.fwd.clear();
                self.cur = Some(v);
            }
            _ => {}
        }
    }

    fn go(&mut self, live: &Live, back: bool) {
        let Some(cur) = self.cur else { return };
        let (from, to) = if back { (&mut self.back, &mut self.fwd) } else { (&mut self.fwd, &mut self.back) };
        if let Some(v) = from.pop() {
            to.push(cur);
            write(live, v);
            self.cur = Some(v);
        }
    }

    /// Listens for the side buttons and keys on the window.
    pub fn hook(&self, window: &slint::Window) {
        let step = self.step.clone();
        let dropped = self.dropped.clone();
        let alt = Cell::new(false);
        window.on_winit_window_event(move |_, ev| {
            match ev {
                WindowEvent::DroppedFile(p) => *dropped.borrow_mut() = Some(p.clone()),
                WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Back, .. } => step.set(-1),
                WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Forward, .. } => step.set(1),
                WindowEvent::ModifiersChanged(m) => alt.set(m.state().alt_key()),
                WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => match &event.logical_key {
                    Key::Named(NamedKey::BrowserBack) => step.set(-1),
                    Key::Named(NamedKey::BrowserForward) => step.set(1),
                    Key::Named(NamedKey::ArrowLeft) if alt.get() => step.set(-1),
                    Key::Named(NamedKey::ArrowRight) if alt.get() => step.set(1),
                    _ => return EventResult::Propagate,
                },
                _ => return EventResult::Propagate,
            }
            EventResult::PreventDefault
        });
    }
}
