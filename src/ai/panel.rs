//! The AI tab: native Gemini & DeepSeek quick-chat (0 MB overhead, DPAPI keys),
//! one-click frameless sign-in App windows for Google/DeepSeek accounts,
//! and quick links to 14 assistants.

use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_RETURN};

use super::LINKS;
use super::chat::{Provider, ask, clear_key, load_key, open_app_window, save_key};
use crate::clipboard::watch::{Payload, write as write_clipboard};
use crate::config::Rgba;
use crate::controls::system;
use crate::events::AppEvent;
use crate::layout::RectF;
use crate::panels::{Ctx, Panel, PanelId};
use crate::ui::brand::Brands;
use crate::ui::field::Field;
use crate::ui::hit::{Action, HitRegion};
use crate::ui::painter::{Align, Painter, TextStyle};

const COLUMNS: usize = 7;
const GAP: f32 = 6.0;
const RADIUS: f32 = 16.0;
const TILE_ALPHA: u8 = 0x12;
const LOGO: f32 = 26.0;
const LABEL_H: f32 = 15.0;
const SPACE: f32 = 8.0;

const TOP_H: f32 = 24.0;
const INPUT_H: f32 = 30.0;
const PILL_R: f32 = 8.0;
const WHEEL_STEP: f32 = 36.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum AiMode {
    #[default]
    Gemini,
    DeepSeek,
    Links,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AiAction {
    Mode(AiMode),
    Focus,
    Send,
    OpenApp,
    KeyMode,
    Clear,
    Copy,
    Link(usize),
}

#[derive(Default)]
pub struct AiPanel {
    mode: AiMode,
    brands: Brands,
    field: Field,
    entering_key: bool,
    has_gemini_key: bool,
    has_deepseek_key: bool,
    question: String,
    answer: Option<String>,
    error: Option<String>,
    busy: bool,
    job: u64,
    scroll: f32,
    content_h: f32,
    view_h: f32,
}

fn tile(i: usize, n: usize, area: RectF) -> RectF {
    let rows = n.div_ceil(COLUMNS).max(1);
    let w = (area.w - GAP * (COLUMNS - 1) as f32) / COLUMNS as f32;
    let h = (area.h - GAP * (rows - 1) as f32) / rows as f32;
    RectF { x: area.x + (i % COLUMNS) as f32 * (w + GAP), y: area.y + (i / COLUMNS) as f32 * (h + GAP), w, h }
}

fn faint(c: Rgba, a: u8) -> Rgba {
    Rgba(c.0, c.1, c.2, a)
}

fn pill(p: &mut Painter, x: f32, y: f32, h: f32, label: &str, active: bool, accent: Rgba, text: Rgba, hits: &mut Vec<HitRegion>, action: AiAction) -> f32 {
    let st = TextStyle { size: 11.5, weight: if active { 700 } else { 500 }, color: if active { Rgba(0x10, 0x10, 0x12, 0xFF) } else { text }, align: Align::Center, ..TextStyle::default() };
    let w = (p.text_width(label, &st).ceil() + 18.0).max(46.0);
    let r = RectF { x, y, w, h };
    p.round_rect(r, PILL_R, if active { accent } else { faint(text, 0x14) });
    p.text(label, r, &st);
    hits.push(HitRegion { rect: r, action: Action::Ai(action), drag: false });
    x + w + 6.0
}

impl AiPanel {
    fn provider(&self) -> Provider {
        match self.mode {
            AiMode::DeepSeek => Provider::DeepSeek,
            _ => Provider::Gemini,
        }
    }

    fn has_key(&self) -> bool {
        match self.provider() {
            Provider::Gemini => self.has_gemini_key,
            Provider::DeepSeek => self.has_deepseek_key,
        }
    }

    fn refresh_keys(&mut self) {
        self.has_gemini_key = load_key(Provider::Gemini).is_some();
        self.has_deepseek_key = load_key(Provider::DeepSeek).is_some();
    }

    fn submit(&mut self, ctx: &mut Ctx) -> bool {
        let input = self.field.text.trim().to_string();
        if self.entering_key {
            self.entering_key = false;
            self.field.text.clear();
            self.field.release();
            let prov = self.provider();
            if input.is_empty() {
                clear_key(prov);
            } else {
                save_key(prov, &input);
            }
            self.refresh_keys();
            self.error = None;
            return true;
        }
        if input.is_empty() || self.busy {
            return false;
        }
        let prov = self.provider();
        let Some(key) = load_key(prov) else {
            self.entering_key = true;
            self.error = Some(format!("No {} API key saved yet — paste it below or click App to sign in.", prov.name()));
            return true;
        };
        self.field.text.clear();
        self.question = input.clone();
        self.answer = None;
        self.error = None;
        self.scroll = 0.0;
        self.busy = true;
        self.job += 1;
        ask(ctx.tx.clone(), prov, self.job, key, input);
        true
    }

    fn draw_top_bar(&self, p: &mut Painter, bar: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let mut x = bar.x;
        x = pill(p, x, bar.y, bar.h, "Gemini", self.mode == AiMode::Gemini, theme.accent, theme.text, hits, AiAction::Mode(AiMode::Gemini));
        x = pill(p, x, bar.y, bar.h, "DeepSeek", self.mode == AiMode::DeepSeek, theme.accent, theme.text, hits, AiAction::Mode(AiMode::DeepSeek));
        let _ = pill(p, x, bar.y, bar.h, "Links", self.mode == AiMode::Links, theme.accent, theme.text, hits, AiAction::Mode(AiMode::Links));

        if self.mode == AiMode::Links {
            return;
        }
        let mut rx = bar.x + bar.w;
        let mut right_pill = |label: &str, active: bool, action: AiAction| {
            let st = TextStyle { size: 11.0, weight: 600, color: if active { Rgba(0x10, 0x10, 0x12, 0xFF) } else { theme.subtext }, align: Align::Center, ..TextStyle::default() };
            let w = (p.text_width(label, &st).ceil() + 14.0).max(40.0);
            rx -= w;
            let r = RectF { x: rx, y: bar.y, w, h: bar.h };
            p.round_rect(r, PILL_R, if active { theme.accent } else { faint(theme.text, 0x10) });
            p.text(label, r, &st);
            hits.push(HitRegion { rect: r, action: Action::Ai(action), drag: false });
            rx -= 5.0;
        };
        right_pill("App (Login)", false, AiAction::OpenApp);
        let key_label = if self.entering_key { "Cancel" } else if self.has_key() { "Key ✓" } else { "API Key" };
        right_pill(key_label, self.entering_key, AiAction::KeyMode);
        if self.answer.is_some() {
            right_pill("Copy", false, AiAction::Copy);
        }
        if !self.question.is_empty() || self.answer.is_some() || self.error.is_some() {
            right_pill("Clear", false, AiAction::Clear);
        }
    }

    fn draw_chat(&mut self, p: &mut Painter, body: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let chat_r = RectF { h: (body.h - INPUT_H - 8.0).max(40.0), ..body };
        let input_r = RectF { y: body.y + body.h - INPUT_H, h: INPUT_H, ..body };

        p.round_rect(chat_r, 12.0, faint(theme.text, 0x0A));
        let inner = chat_r.inset(10.0);
        self.view_h = inner.h;

        let prov = self.provider();
        p.push_clip(inner);
        if self.entering_key {
            let st = TextStyle { size: 12.0, color: theme.subtext, align: Align::Center, ..TextStyle::default() };
            p.text(&format!("Paste your {} API key below and press Enter (sealed with Windows DPAPI).", prov.name()), inner, &st);
            self.content_h = 0.0;
        } else if self.busy {
            let qst = TextStyle { size: 12.0, weight: 600, color: theme.accent, ..TextStyle::default() };
            p.text(&format!("You: {}", self.question), RectF { h: 18.0, ..inner }, &qst);
            let wst = TextStyle { size: 12.5, color: theme.subtext, ..TextStyle::default() };
            p.text(&format!("{} is thinking…", prov.name()), RectF { y: inner.y + 24.0, h: 20.0, ..inner }, &wst);
            self.content_h = 0.0;
        } else if let Some(ans) = &self.answer {
            let mut y = inner.y - self.scroll;
            if !self.question.is_empty() {
                let qst = TextStyle { size: 11.5, weight: 600, color: theme.accent, ..TextStyle::default() };
                p.text(&format!("You: {}", self.question), RectF { x: inner.x, y, w: inner.w, h: 16.0 }, &qst);
                y += 20.0;
            }
            let ast = TextStyle { size: 12.5, color: theme.text, ellipsis: false, ..TextStyle::default() };
            if let Some(layout) = p.lines(ans, inner.w, &ast) {
                let mut tm = windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS::default();
                let h = unsafe { layout.GetMetrics(&mut tm).ok().map_or(inner.h, |()| tm.height) };
                self.content_h = h + 22.0;
                p.draw_lines(&layout, inner.x, y, theme.text);
            }
        } else if let Some(err) = &self.error {
            let st = TextStyle { size: 12.0, color: Rgba(0xFF, 0x7A, 0x7A, 0xFF), align: Align::Center, ..TextStyle::default() };
            p.text(err, inner, &st);
            self.content_h = 0.0;
        } else {
            let hint = if self.has_key() {
                format!("Ask {} anything below — press Enter to send", prov.name())
            } else {
                format!("Click 'App (Login)' to sign in with your {} account, or 'API Key' for native chat", prov.name())
            };
            let st = TextStyle { size: 12.0, color: theme.subtext, align: Align::Center, ..TextStyle::default() };
            p.text(&hint, inner, &st);
            self.content_h = 0.0;
        }
        p.pop_clip();

        let send_w = 34.0;
        let bar_r = RectF { w: input_r.w - send_w - 6.0, ..input_r };
        let send_r = RectF { x: input_r.x + input_r.w - send_w, w: send_w, ..input_r };
        p.round_rect(bar_r, INPUT_H / 2.0, faint(theme.text, if self.field.active() { 0x1E } else { 0x12 }));
        let placeholder = if self.entering_key {
            format!("Paste {} API key…", prov.name())
        } else {
            format!("Ask {}…", prov.name())
        };
        self.field.draw(p, RectF { x: bar_r.x + 12.0, w: bar_r.w - 20.0, ..bar_r }, &placeholder, 12.5);
        hits.push(HitRegion { rect: bar_r, action: Action::Ai(AiAction::Focus), drag: false });

        let send_active = !self.field.text.trim().is_empty() && !self.busy;
        p.round_rect(send_r, INPUT_H / 2.0, if send_active { theme.accent } else { faint(theme.text, 0x14) });
        let sst = TextStyle {
            size: 13.0,
            weight: 700,
            color: if send_active { Rgba(0x10, 0x10, 0x12, 0xFF) } else { theme.subtext },
            align: Align::Center,
            ..TextStyle::default()
        };
        p.text("↵", send_r, &sst);
        hits.push(HitRegion { rect: send_r, action: Action::Ai(AiAction::Send), drag: false });
    }
}

impl Panel for AiPanel {
    fn id(&self) -> PanelId {
        PanelId::Ai
    }

    fn on_open(&mut self, _ctx: &mut Ctx) {
        self.refresh_keys();
    }

    fn on_close(&mut self, _ctx: &mut Ctx) {
        self.field.release();
        self.brands.clear();
    }

    fn holds_open(&self) -> bool {
        self.field.active()
    }

    fn draw(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        let top = RectF { h: TOP_H, ..area };
        self.draw_top_bar(p, top, hits);
        let body = RectF { y: area.y + TOP_H + 8.0, h: (area.h - TOP_H - 8.0).max(40.0), ..area };
        if self.mode == AiMode::Links {
            let theme = p.theme.clone();
            let name = TextStyle { size: 11.0, weight: 600, color: theme.text, align: Align::Center, ..TextStyle::default() };
            for (i, l) in LINKS.iter().enumerate() {
                let r = tile(i, LINKS.len(), body);
                p.round_rect(r, RADIUS, Rgba(theme.text.0, theme.text.1, theme.text.2, TILE_ALPHA));
                let y = r.y + (r.h - LOGO - SPACE - LABEL_H) / 2.0;
                self.brands.draw(p, l.brand, RectF { x: r.x + (r.w - LOGO) / 2.0, y, w: LOGO, h: LOGO });
                p.text(l.name, RectF { y: y + LOGO + SPACE, h: LABEL_H, ..r }, &name);
                hits.push(HitRegion { rect: r, action: Action::Ai(AiAction::Link(i)), drag: false });
            }
        } else {
            self.draw_chat(p, body, hits);
        }
    }

    fn on_action(&mut self, a: &Action, ctx: &mut Ctx) -> bool {
        let Action::Ai(act) = a else { return false };
        match act {
            AiAction::Mode(m) => {
                if self.mode != *m {
                    self.mode = *m;
                    self.entering_key = false;
                    self.error = None;
                    self.scroll = 0.0;
                    if *m == AiMode::Links {
                        self.field.release();
                    }
                    return true;
                }
                false
            }
            AiAction::Focus => {
                self.field.focus(ctx.hwnd);
                true
            }
            AiAction::Send => self.submit(ctx),
            AiAction::OpenApp => {
                open_app_window(self.provider());
                ctx.tx.send(AppEvent::CloseIsland);
                false
            }
            AiAction::KeyMode => {
                self.entering_key = !self.entering_key;
                self.field.text.clear();
                self.error = None;
                if self.entering_key {
                    self.field.focus(ctx.hwnd);
                }
                true
            }
            AiAction::Clear => {
                self.question.clear();
                self.answer = None;
                self.error = None;
                self.scroll = 0.0;
                true
            }
            AiAction::Copy => {
                if let Some(ans) = &self.answer {
                    let _ = write_clipboard(ctx.hwnd, Payload::Text(ans));
                }
                false
            }
            AiAction::Link(i) => {
                if let Some(l) = LINKS.get(*i) {
                    system::open(l.url);
                    ctx.tx.send(AppEvent::CloseIsland);
                }
                false
            }
        }
    }

    fn on_char(&mut self, c: char, ctx: &mut Ctx) -> bool {
        if self.mode == AiMode::Links || !self.field.active() {
            return false;
        }
        if c == '\r' || c == '\n' {
            return self.submit(ctx);
        }
        let before = self.field.text.clone();
        self.field.type_char(c);
        self.field.text != before
    }

    fn on_key(&mut self, key: VIRTUAL_KEY, _ctx: &mut Ctx) -> bool {
        if self.mode == AiMode::Links || !self.field.active() {
            return false;
        }
        if key == VK_ESCAPE {
            self.field.release();
            self.entering_key = false;
            return true;
        }
        if key == VK_RETURN {
            return false;
        }
        false
    }

    fn on_wheel(&mut self, delta: i32) -> bool {
        if self.mode == AiMode::Links || self.content_h <= self.view_h {
            return false;
        }
        let max = (self.content_h - self.view_h).max(0.0);
        let next = (self.scroll - (delta as f32 / 120.0) * WHEEL_STEP).clamp(0.0, max);
        if (next - self.scroll).abs() > 0.1 {
            self.scroll = next;
            return true;
        }
        false
    }

    fn on_event(&mut self, e: &AppEvent, _ctx: &mut Ctx) -> bool {
        let AppEvent::Ai(reply) = e else { return false };
        if reply.job != self.job {
            return false;
        }
        self.busy = false;
        self.scroll = 0.0;
        match &reply.answer {
            Ok(ans) => {
                self.answer = Some(ans.clone());
                self.error = None;
            }
            Err(err) => {
                self.error = Some(err.clone());
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_assistant_has_a_tile_of_its_own_with_room_for_its_name() {
        let area = RectF { x: 0.0, y: 0.0, w: 528.0, h: 202.0 };
        let body = RectF { y: area.y + TOP_H + 8.0, h: area.h - TOP_H - 8.0, ..area };
        let mut hits = Vec::new();
        crate::ui::painter::shot::take("ai", 528, 202, |p| {
            let mut panel = AiPanel { mode: AiMode::Links, ..AiPanel::default() };
            panel.draw(p, area, &mut hits);
            let st = TextStyle { size: 11.0, weight: 600, ..TextStyle::default() };
            for l in &LINKS {
                assert!(p.text_width(l.name, &st) <= tile(0, LINKS.len(), body).w, "{}", l.name);
                assert!(l.url.starts_with("https://"));
            }
        });
        assert!(hits.iter().filter(|h| matches!(h.action, Action::Ai(AiAction::Link(_)))).count() == LINKS.len());
    }

    #[test]
    fn gemini_chat_mode_draws_mode_pills_app_login_and_input() {
        let area = RectF { x: 0.0, y: 0.0, w: 528.0, h: 202.0 };
        let mut hits = Vec::new();
        crate::ui::painter::shot::take("ai-chat", 528, 202, |p| {
            AiPanel::default().draw(p, area, &mut hits);
        });
        assert!(hits.iter().any(|h| h.action == Action::Ai(AiAction::Mode(AiMode::Gemini))));
        assert!(hits.iter().any(|h| h.action == Action::Ai(AiAction::Mode(AiMode::DeepSeek))));
        assert!(hits.iter().any(|h| h.action == Action::Ai(AiAction::OpenApp)));
        assert!(hits.iter().any(|h| h.action == Action::Ai(AiAction::Focus)));
        assert!(hits.iter().any(|h| h.action == Action::Ai(AiAction::Send)));
    }

    #[test]
    #[ignore = "a picture for the README"]
    fn picture_ai() {
        crate::ui::painter::shot::tab(PanelId::Ai, |p, area, hits| AiPanel::default().draw(p, area, hits));
    }
}
