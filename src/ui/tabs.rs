//! The row of panel tabs at the top of the expanded island.

use crate::i18n::tr;
use crate::layout::RectF;
use crate::panels::PanelId;
use crate::ui::hit::{Action, HitRegion};
use crate::config::Rgba;
use crate::ui::painter::{Align, Painter, TextStyle};

pub const TAB_ROW_HEIGHT: f32 = 40.0;
const TAB_SIZE: f32 = 32.0;
const TAB_GAP: f32 = 4.0;

/// Kept free on both sides of the tabs: left-edge popup buttons on the left,
/// and an update button on the right.
const LEFT_SIDE: f32 = 68.0;
const SIDE: f32 = 44.0;

const UPDATE_W: f32 = 64.0;
const ARROW_W: f32 = 24.0;
const INK: Rgba = Rgba(0x10, 0x10, 0x12, 0xFF);

/// Where `tabs` tabs go: the first one's left edge, and how far it is from
/// one to the next. Many move closer together.
fn row(full: RectF, tabs: usize) -> (f32, f32) {
    let n = tabs.max(1) as f32;
    let avail = (full.w - LEFT_SIDE - SIDE).max(1.0);
    let step = (avail / n).min(TAB_SIZE + TAB_GAP);
    (full.x + LEFT_SIDE + (avail - n * step) / 2.0, step)
}

/// The update button's place right of `tabs` tabs: a word, or only an arrow
/// where there is little room.
fn update_place(full: RectF, tabs: usize, word_w: f32) -> RectF {
    let (x, step) = row(full, tabs);
    let free = (full.x + full.w) - (x + tabs.max(1) as f32 * step) - 14.0;
    let wide = word_w.max(UPDATE_W);
    let w = if free >= wide + 4.0 { wide } else { ARROW_W };
    RectF { x: full.x + full.w - 14.0 - w, y: full.y + 11.0, w, h: 24.0 }
}

/// A new version can be put in place.
pub fn draw_update(p: &mut Painter, full: RectF, tabs: usize, hits: &mut Vec<HitRegion>) {
    let st = TextStyle { size: 11.5, weight: 700, color: INK, align: Align::Center, ..TextStyle::default() };
    let word = tr("Update");
    let r = update_place(full, tabs, p.text_width(word, &st).ceil() + 20.0);
    let accent = p.theme.accent;
    p.round_rect(r, r.h / 2.0, accent);
    if r.w < UPDATE_W {
        p.icon('\u{E896}', r, 11.0, INK);
    } else {
        p.text(word, r, &st);
    }
    hits.push(HitRegion { rect: r, action: Action::Update, drag: false });
}

/// Draws the two left-edge popup buttons in the top notch's tab row:
/// `‹` (System tray) and Taskbar apps.
pub fn draw_left_popups(p: &mut Painter, full: RectF, active: Option<crate::taskbar::edge_dock::Which>, hits: &mut Vec<HitRegion>) {
    use crate::taskbar::edge_dock::Which;
    let theme = p.theme.clone();
    let y = full.y + (TAB_ROW_HEIGHT - 26.0) / 2.0 + 1.0;
    let tray_r = RectF { x: full.x + 10.0, y, w: 24.0, h: 26.0 };
    let apps_r = RectF { x: full.x + 36.0, y, w: 24.0, h: 26.0 };
    for (which, rect, glyph) in [(Which::Tray, tray_r, '\u{E76B}'), (Which::Apps, apps_r, '\u{E71D}')] {
        let is_active = active == Some(which);
        if is_active {
            p.round_rect(rect, 7.0, Rgba(0xFF, 0xFF, 0xFF, 0x20));
        }
        p.icon(glyph, rect, 13.5, if is_active { theme.accent } else { theme.subtext });
        hits.push(HitRegion { rect, action: Action::EdgePopup(which), drag: false });
    }
    p.round_rect(RectF { x: full.x + 64.0, y: y + 6.0, w: 1.0, h: 14.0 }, 0.5, Rgba(0xFF, 0xFF, 0xFF, 0x22));
}

/// Draws tab icons centred in the top row (the active one bright with a dot
/// under it) and returns the remaining area.
pub fn draw_tabs(p: &mut Painter, full: RectF, order: &[PanelId], active: PanelId, hits: &mut Vec<HitRegion>) -> RectF {
    let (mut x, step) = row(full, order.len());
    let y = full.y + (TAB_ROW_HEIGHT - TAB_SIZE) / 2.0 + 4.0;
    let theme = p.theme.clone();
    for &id in order {
        let r = RectF { x, y, w: step, h: TAB_SIZE };
        let selected = id == active;
        let color = if selected { theme.text } else { theme.subtext };
        p.icon(id.glyph(), RectF { h: TAB_SIZE - 6.0, ..r }, 15.0, color);
        if selected {
            p.round_rect(RectF { x: r.x + step / 2.0 - 2.0, y: r.y + TAB_SIZE - 6.0, w: 4.0, h: 4.0 }, 1.0, theme.text);
        }
        hits.push(HitRegion { rect: r, action: Action::SelectTab(id), drag: false });
        x += step;
    }
    RectF { x: full.x + 16.0, y: full.y + TAB_ROW_HEIGHT + 6.0, w: full.w - 32.0, h: full.h - TAB_ROW_HEIGHT - 18.0 }
}

/// One wheel notch (Windows' WHEEL_DELTA).
const NOTCH: i32 = 120;

/// Turns wheel and touchpad steps into tab moves: one tab per notch, so a
/// swipe goes as far as the fingers do.
#[derive(Default)]
pub struct TabWheel {
    acc: i32,
}

impl TabWheel {
    /// Adds `delta` (positive: towards the next tab); returns how many tabs
    /// to move.
    pub fn turn(&mut self, delta: i32) -> i32 {
        // Turning back drops what was left of the other way.
        if delta.signum() == -self.acc.signum() {
            self.acc = 0;
        }
        self.acc += delta;
        let steps = self.acc / NOTCH;
        self.acc -= steps * NOTCH;
        steps
    }
}

/// The tab `step` away from `active` among `count`, stopping at the ends.
pub fn step_tab(active: usize, count: usize, step: i32) -> usize {
    (active as i64 + step as i64).clamp(0, count.saturating_sub(1) as i64) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_update_button_stays_clear_of_the_tabs() {
        let full = |w| RectF { x: 0.0, y: 0.0, w, h: 260.0 };
        for (w, n) in [(560.0, 14), (520.0, 14), (800.0, 14), (520.0, 6), (520.0, 1)] {
            let (x, step) = row(full(w), n);
            let r = update_place(full(w), n, UPDATE_W);
            assert!(r.x >= x + n as f32 * step && r.x + r.w <= w, "{w} {n}");
        }
        assert_eq!(update_place(full(560.0), 6, UPDATE_W).w, UPDATE_W);
    }

    #[test]
    fn many_tabs_move_together_and_few_dont_spread() {
        let full = RectF { x: 10.0, y: 0.0, w: 520.0, h: 260.0 };
        let (x, step) = row(full, 14);
        assert!(step > 28.0 && step < TAB_SIZE && x >= 10.0 + SIDE);
        assert_eq!(row(full, 4).1, TAB_SIZE + TAB_GAP);
    }

    #[test]
    fn one_wheel_notch_moves_one_tab_and_stops_at_the_ends() {
        let mut w = TabWheel::default();
        assert_eq!(w.turn(120), 1);
        assert_eq!(step_tab(0, 5, 1), 1);
        assert_eq!(step_tab(4, 5, 1), 4);
        assert_eq!(step_tab(0, 5, -1), 0);
        assert_eq!(step_tab(3, 5, -1), 2);
    }

    #[test]
    fn a_touchpad_swipe_moves_as_far_as_the_fingers_go() {
        let mut w = TabWheel::default();
        // 750 in small steps: six tabs, as six wheel notches would.
        let moved: i32 = (0..30).map(|_| w.turn(-25)).sum();
        assert_eq!(moved, -6);
        // Turning back starts afresh, without the rest of the last swipe.
        let back: i32 = (0..10).map(|_| w.turn(25)).sum();
        assert_eq!(back, 2);
    }

    #[test]
    fn a_fast_wheel_spin_moves_one_tab_per_notch() {
        let mut w = TabWheel::default();
        let moved: i32 = (0..5).map(|_| w.turn(120)).sum();
        assert_eq!(moved, 5);
        // Windows may join a fast spin's notches into one message.
        assert_eq!(w.turn(360), 3);
        assert_eq!(w.turn(-120), -1);
        // A wheel notch right after a touchpad swipe still counts.
        let mut w = TabWheel::default();
        let _: i32 = (0..8).map(|_| w.turn(25)).sum();
        assert_eq!(w.turn(120), 1);
    }

    #[test]
    fn a_small_nudge_moves_no_tab() {
        let mut w = TabWheel::default();
        assert_eq!(w.turn(40) + w.turn(40), 0);
    }
}
