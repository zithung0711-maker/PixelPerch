//! The System tray tab: shows Windows system tray icons in a clean card
//! inside the expanded island, forwarding left- and right-clicks to each app.

use std::collections::{HashMap, HashSet};

use windows::Win32::Foundation::{LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, HWND_BROADCAST, PostMessageW, RegisterWindowMessageW};
use windows::core::w;

use super::tray::click::{TrayClick, post_click};
use super::tray::host::{Icon, TrayHost};
use super::tray::parse::TrayId;
use super::tray::{sign_page, split_icons};
use crate::config::Rgba;
use crate::events::AppEvent;
use crate::i18n::tr;
use crate::layout::RectF;
use crate::panels::{Ctx, Panel, PanelId};
use crate::render::image::icon_bitmap;
use crate::ui::hit::{Action, HitRegion};
use crate::ui::painter::{Align, Painter, TextStyle};

const COLS: usize = 7;
const VISIBLE_ROWS: usize = 2;
const ICON_DIP: f32 = 22.0;
const ICON_PX: u32 = 32;
const FOOTER_H: f32 = 18.0;
const GLYPH_TRAY: char = '\u{E74C}';

#[derive(Clone, Debug, PartialEq)]
pub enum TrayAction {
    Click(usize),
}

#[derive(Default)]
pub struct TrayPanel {
    own_tray: Option<TrayHost>,
    icons: Vec<Icon>,
    bitmaps: HashMap<(TrayId, isize), Option<ID2D1Bitmap1>>,
    rects: Vec<(usize, RectF)>,
    hover: Option<usize>,
    scroll_row: usize,
}

impl TrayPanel {
    fn ensure_host(&mut self, ctx: &Ctx) {
        if super::tray_snapshot().is_some() {
            self.own_tray = None;
            return;
        }
        if self.own_tray.is_some() {
            return;
        }
        match TrayHost::start(ctx.tx.clone()) {
            Ok(t) => {
                unsafe {
                    let msg = RegisterWindowMessageW(w!("TaskbarCreated"));
                    let _ = PostMessageW(Some(HWND_BROADCAST), msg, WPARAM(0), LPARAM(0));
                }
                t.adopt_missing_later();
                self.own_tray = Some(t);
            }
            Err(e) => crate::log::debug(&format!("tray panel: host start failed: {e}")),
        }
    }

    fn refresh(&mut self, ctx: &Ctx) {
        let all = if let Some(dock_icons) = super::tray_snapshot() {
            self.own_tray = None;
            dock_icons
        } else {
            self.own_tray.as_ref().map(TrayHost::snapshot).unwrap_or_default()
        };
        let (mut shown, more) = split_icons(&all, |_| false);
        shown.extend(more);
        self.icons = shown;
        let live: HashSet<(TrayId, isize)> = self
            .icons
            .iter()
            .filter_map(|i| Some((i.id, i.icon.as_ref()?.handle().0 as isize)))
            .collect();
        self.bitmaps.retain(|k, _| live.contains(k));
        for icon in &self.icons {
            let Some(h) = icon.icon.as_ref() else { continue };
            let key = (icon.id, h.handle().0 as isize);
            self.bitmaps.entry(key).or_insert_with(|| icon_bitmap(ctx.dev, h.handle(), ICON_PX).ok());
        }
        self.clamp_scroll();
    }

    fn clamp_scroll(&mut self) {
        let total_rows = self.icons.len().div_ceil(COLS);
        let max_row = total_rows.saturating_sub(VISIBLE_ROWS);
        if self.scroll_row > max_row {
            self.scroll_row = max_row;
        }
    }

    fn icon_label(icon: &Icon) -> String {
        let tip = icon.tip.trim();
        if !tip.is_empty() {
            return tip.lines().next().unwrap_or(tip).trim().to_string();
        }
        icon.exe
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&icon.exe)
            .strip_suffix(".exe")
            .unwrap_or(&icon.exe)
            .to_string()
    }

    fn cursor_pos() -> (i32, i32) {
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        (pt.x, pt.y)
    }
}

impl Panel for TrayPanel {
    fn id(&self) -> PanelId {
        PanelId::Tray
    }

    fn on_open(&mut self, ctx: &mut Ctx) {
        self.ensure_host(ctx);
        self.refresh(ctx);
    }

    fn on_close(&mut self, _ctx: &mut Ctx) {
        self.bitmaps.clear();
        self.rects.clear();
        self.hover = None;
    }

    fn draw(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        self.rects.clear();
        let theme = p.theme.clone();
        let card = RectF { x: area.x, y: area.y, w: area.w, h: (area.h - FOOTER_H - 4.0).max(40.0) };
        p.round_rect(card, 12.0, Rgba(0xFF, 0xFF, 0xFF, 0x0C));

        let footer_rect = RectF { x: area.x + 4.0, y: card.y + card.h + 4.0, w: area.w - 8.0, h: FOOTER_H };
        let footer = match self.hover.and_then(|i| self.icons.get(i)) {
            Some(icon) => Self::icon_label(icon),
            None => format!("{} · {}", tr("System tray"), self.icons.len()),
        };
        p.text(
            &footer,
            footer_rect,
            &TextStyle { size: 11.0, weight: 500, color: theme.subtext, align: Align::Center, ..TextStyle::default() },
        );

        if self.icons.is_empty() {
            p.text(
                tr("Loading system tray..."),
                card,
                &TextStyle { size: 12.0, weight: 500, color: theme.subtext, align: Align::Center, ..TextStyle::default() },
            );
            return;
        }

        let pad_x = 12.0;
        let pad_y = 8.0;
        let inner_w = (card.w - pad_x * 2.0).max(COLS as f32);
        let inner_h = (card.h - pad_y * 2.0).max(VISIBLE_ROWS as f32);
        let cell_w = inner_w / COLS as f32;
        let cell_h = inner_h / VISIBLE_ROWS as f32;
        let start = self.scroll_row * COLS;
        let end = (start + COLS * VISIBLE_ROWS).min(self.icons.len());

        for (slot, idx) in (start..end).enumerate() {
            let col = slot % COLS;
            let row = slot / COLS;
            let tile = RectF {
                x: card.x + pad_x + col as f32 * cell_w + 3.0,
                y: card.y + pad_y + row as f32 * cell_h + 2.0,
                w: cell_w - 6.0,
                h: cell_h - 4.0,
            };
            if self.hover == Some(idx) {
                p.round_rect(tile, 10.0, Rgba(0xFF, 0xFF, 0xFF, 0x20));
            }
            let icon = &self.icons[idx];
            let icon_r = RectF {
                x: tile.x + (tile.w - ICON_DIP) / 2.0,
                y: tile.y + (tile.h - ICON_DIP) / 2.0,
                w: ICON_DIP,
                h: ICON_DIP,
            };
            let bmp = icon
                .icon
                .as_ref()
                .and_then(|h| self.bitmaps.get(&(icon.id, h.handle().0 as isize)).and_then(Option::as_ref));
            match bmp {
                Some(b) => p.scaled_image(b, icon_r),
                None => p.icon(GLYPH_TRAY, icon_r, 15.0, theme.text),
            }
            self.rects.push((idx, tile));
            hits.push(HitRegion { rect: tile, action: Action::Tray(TrayAction::Click(idx)), drag: false });
        }
    }

    fn on_action(&mut self, a: &Action, ctx: &mut Ctx) -> bool {
        let Action::Tray(TrayAction::Click(idx)) = a else { return false };
        let Some(icon) = self.icons.get(*idx).cloned() else { return false };
        if let Some(uri) = sign_page(icon.id) {
            crate::controls::system::open(uri);
            return false;
        }
        let ok = post_click(&icon, TrayClick::Left, Self::cursor_pos());
        if !ok {
            if let Some(t) = &self.own_tray {
                let _ = t.remove_dead();
            } else {
                super::sweep_dock_tray();
            }
            self.refresh(ctx);
            return true;
        }
        false
    }

    fn on_right_action(&mut self, a: &Action, ctx: &mut Ctx) -> bool {
        let Action::Tray(TrayAction::Click(idx)) = a else { return false };
        let Some(icon) = self.icons.get(*idx).cloned() else { return false };
        if let Some(uri) = sign_page(icon.id) {
            crate::controls::system::open(uri);
            return false;
        }
        let ok = post_click(&icon, TrayClick::Right, Self::cursor_pos());
        if !ok {
            if let Some(t) = &self.own_tray {
                let _ = t.remove_dead();
            } else {
                super::sweep_dock_tray();
            }
            self.refresh(ctx);
            return true;
        }
        false
    }

    fn on_pointer_move(&mut self, x: f32, y: f32) -> bool {
        let next = self.rects.iter().find(|(_, r)| r.contains(x, y)).map(|(i, _)| *i);
        if next == self.hover {
            return false;
        }
        self.hover = next;
        true
    }

    fn on_wheel(&mut self, delta: i32) -> bool {
        let total_rows = self.icons.len().div_ceil(COLS);
        let max_row = total_rows.saturating_sub(VISIBLE_ROWS);
        let before = self.scroll_row;
        if delta < 0 {
            self.scroll_row = (self.scroll_row + 1).min(max_row);
        } else if delta > 0 {
            self.scroll_row = self.scroll_row.saturating_sub(1);
        }
        self.scroll_row != before
    }

    fn on_event(&mut self, e: &AppEvent, ctx: &mut Ctx) -> bool {
        if matches!(e, AppEvent::TrayChanged) {
            self.refresh(ctx);
            return true;
        }
        false
    }
}
