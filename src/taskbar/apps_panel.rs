//! The Taskbar apps tab: shows pinned and running taskbar applications in a
//! clean grid inside the expanded island (left-click to focus/minimize/launch,
//! right-click to close the window).

use std::collections::{HashMap, HashSet};

use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;

use super::icons;
use super::pins;
use super::tasks::TaskList;
use super::winwatch;
use crate::config::Rgba;
use crate::events::AppEvent;
use crate::i18n::tr;
use crate::layout::RectF;
use crate::panels::{Ctx, Panel, PanelId};
use crate::ui::hit::{Action, HitRegion};
use crate::ui::painter::{Align, Painter, TextStyle};

const COLS: usize = 6;
const VISIBLE_ROWS: usize = 2;
const ICON_DIP: f32 = 22.0;
const ICON_PX: i32 = 32;
const FOOTER_H: f32 = 18.0;
const GLYPH_APP: char = '\u{E737}';

#[derive(Clone, Debug, PartialEq)]
pub enum AppsAction {
    Click(usize),
}

struct AppItem {
    key: String,
    name: String,
    title: String,
    icon_source: String,
    launch_entry: Option<String>,
    windows: Vec<isize>,
    active: bool,
}

#[derive(Default)]
pub struct AppsPanel {
    pin_entries: Option<Vec<String>>,
    items: Vec<AppItem>,
    bitmaps: HashMap<String, Option<ID2D1Bitmap1>>,
    names: HashMap<String, String>,
    rects: Vec<(usize, RectF)>,
    hover: Option<usize>,
    scroll_row: usize,
}

impl AppsPanel {
    fn ensure_pins(&mut self, ctx: &Ctx) {
        let configured = ctx.cfg.taskbar.pinned.as_ref().filter(|p| !p.is_empty());
        if let Some(p) = configured {
            if self.pin_entries.as_ref() != Some(p) {
                self.pin_entries = Some(p.clone());
            }
            return;
        }
        if self.pin_entries.is_none() {
            self.pin_entries = Some(pins::import_windows_pins());
        }
    }

    fn resolve_name(&mut self, source: &str, fallback_title: &str) -> String {
        if let Some(cached) = self.names.get(source) {
            return cached.clone();
        }
        let resolved = icons::shell_name(source)
            .or_else(|| {
                let stem = source.rsplit(['\\', '/']).next().unwrap_or("");
                let stem = stem.strip_suffix(".exe").unwrap_or(stem);
                (!stem.is_empty()).then(|| stem.to_string())
            })
            .or_else(|| (!fallback_title.trim().is_empty()).then(|| fallback_title.trim().to_string()))
            .unwrap_or_else(|| "App".to_string());
        self.names.insert(source.to_string(), resolved.clone());
        resolved
    }

    fn refresh(&mut self, ctx: &Ctx) {
        self.ensure_pins(ctx);
        let pin_list = self.pin_entries.clone().unwrap_or_default();
        let mut list = TaskList::new();
        list.set_pins(pin_list.iter().map(|e| pins::keys_for(e)).collect());
        for w in winwatch::enum_tasks() {
            list.upsert(w);
        }
        let fg = winwatch::foreground();
        list.set_active(fg);

        let mut next = Vec::new();
        for g in list.groups() {
            let launch_entry = g.pin.and_then(|i| pin_list.get(i).cloned());
            let first_win = g.windows.first().and_then(|&h| list.window(h));
            let icon_source = launch_entry
                .clone()
                .or_else(|| first_win.map(pins::entry_for_window))
                .unwrap_or_default();
            if icon_source.is_empty() {
                continue;
            }
            let title = first_win
                .map(|w| w.title.trim().to_string())
                .filter(|t| !t.is_empty())
                .unwrap_or_default();
            let name = self.resolve_name(&icon_source, &title);
            let title = if title.is_empty() { name.clone() } else { title };
            let active = fg.is_some_and(|f| g.windows.contains(&f));
            next.push(AppItem {
                key: g.key.clone(),
                name,
                title,
                icon_source,
                launch_entry,
                windows: g.windows.clone(),
                active,
            });
        }

        let live_keys: HashSet<String> = next.iter().map(|i| i.key.clone()).collect();
        self.bitmaps.retain(|k, _| live_keys.contains(k));
        for item in &next {
            self.bitmaps
                .entry(item.key.clone())
                .or_insert_with(|| icons::shell_icon(ctx.dev, &item.icon_source, ICON_PX).ok());
        }
        self.items = next;
        self.clamp_scroll();
    }

    fn clamp_scroll(&mut self) {
        let total_rows = self.items.len().div_ceil(COLS);
        let max_row = total_rows.saturating_sub(VISIBLE_ROWS);
        if self.scroll_row > max_row {
            self.scroll_row = max_row;
        }
    }
}

impl Panel for AppsPanel {
    fn id(&self) -> PanelId {
        PanelId::Apps
    }

    fn on_open(&mut self, ctx: &mut Ctx) {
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

        let running = self.items.iter().filter(|i| !i.windows.is_empty()).count();
        let footer_rect = RectF { x: area.x + 4.0, y: card.y + card.h + 4.0, w: area.w - 8.0, h: FOOTER_H };
        let footer = match self.hover.and_then(|i| self.items.get(i)) {
            Some(item) => item.title.clone(),
            None => format!("{} · {}", tr("Taskbar apps"), running),
        };
        p.text(
            &footer,
            footer_rect,
            &TextStyle { size: 11.0, weight: 500, color: theme.subtext, align: Align::Center, ..TextStyle::default() },
        );

        if self.items.is_empty() {
            p.text(
                tr("No taskbar apps"),
                card,
                &TextStyle { size: 12.0, weight: 500, color: theme.subtext, align: Align::Center, ..TextStyle::default() },
            );
            return;
        }

        let pad_x = 10.0;
        let pad_y = 6.0;
        let inner_w = (card.w - pad_x * 2.0).max(COLS as f32);
        let inner_h = (card.h - pad_y * 2.0).max(VISIBLE_ROWS as f32);
        let cell_w = inner_w / COLS as f32;
        let cell_h = inner_h / VISIBLE_ROWS as f32;
        let start = self.scroll_row * COLS;
        let end = (start + COLS * VISIBLE_ROWS).min(self.items.len());

        for (slot, idx) in (start..end).enumerate() {
            let col = slot % COLS;
            let row = slot / COLS;
            let tile = RectF {
                x: card.x + pad_x + col as f32 * cell_w + 3.0,
                y: card.y + pad_y + row as f32 * cell_h + 2.0,
                w: cell_w - 6.0,
                h: cell_h - 4.0,
            };
            let item = &self.items[idx];
            let hovered = self.hover == Some(idx);
            if hovered {
                p.round_rect(tile, 10.0, Rgba(0xFF, 0xFF, 0xFF, 0x20));
            } else if item.active {
                p.round_rect(tile, 10.0, Rgba(0xFF, 0xFF, 0xFF, 0x12));
            }

            let icon_r = RectF {
                x: tile.x + (tile.w - ICON_DIP) / 2.0,
                y: tile.y + 6.0,
                w: ICON_DIP,
                h: ICON_DIP,
            };
            match self.bitmaps.get(&item.key).and_then(Option::as_ref) {
                Some(bmp) => p.scaled_image(bmp, icon_r),
                None => p.icon(GLYPH_APP, icon_r, 15.0, theme.text),
            }

            let label_r = RectF { x: tile.x + 3.0, y: icon_r.y + ICON_DIP + 2.0, w: (tile.w - 6.0).max(1.0), h: 14.0 };
            p.text(
                &item.name,
                label_r,
                &TextStyle {
                    size: 10.0,
                    weight: if item.active { 600 } else { 400 },
                    color: if item.windows.is_empty() { theme.subtext } else { theme.text },
                    align: Align::Center,
                    ..TextStyle::default()
                },
            );

            if !item.windows.is_empty() {
                let (pw, col) = if item.active { (16.0, theme.accent) } else { (6.0, theme.subtext) };
                let pill = RectF { x: tile.x + (tile.w - pw) / 2.0, y: tile.y + tile.h - 5.0, w: pw, h: 2.5 };
                p.round_rect(pill, 1.25, col);
            }

            self.rects.push((idx, tile));
            hits.push(HitRegion { rect: tile, action: Action::Apps(AppsAction::Click(idx)), drag: false });
        }
    }

    fn on_action(&mut self, a: &Action, ctx: &mut Ctx) -> bool {
        let Action::Apps(AppsAction::Click(idx)) = a else { return false };
        let Some(item) = self.items.get(*idx) else { return false };
        if let Some(&hwnd) = item.windows.first() {
            if item.active {
                winwatch::minimize(hwnd);
            } else {
                winwatch::activate(hwnd);
            }
        } else if let Some(entry) = &item.launch_entry {
            pins::launch(entry);
        }
        self.refresh(ctx);
        true
    }

    fn on_right_action(&mut self, a: &Action, ctx: &mut Ctx) -> bool {
        let Action::Apps(AppsAction::Click(idx)) = a else { return false };
        let Some(hwnd) = self.items.get(*idx).and_then(|i| i.windows.first().copied()) else {
            return false;
        };
        winwatch::close(hwnd);
        self.refresh(ctx);
        true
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
        let total_rows = self.items.len().div_ceil(COLS);
        let max_row = total_rows.saturating_sub(VISIBLE_ROWS);
        let before = self.scroll_row;
        if delta < 0 {
            self.scroll_row = (self.scroll_row + 1).min(max_row);
        } else if delta > 0 {
            self.scroll_row = self.scroll_row.saturating_sub(1);
        }
        self.scroll_row != before
    }

    fn on_event(&mut self, _e: &AppEvent, _ctx: &mut Ctx) -> bool {
        false
    }
}
