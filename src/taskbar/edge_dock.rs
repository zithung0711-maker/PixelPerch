//! Left-edge handle + Liquid Glass popup for Taskbar apps and System tray.
//!
//! Sits flush on the primary monitor's left edge with two stacked buttons
//! (Taskbar apps icon + left-pointing arrow `‹` for System tray). Clicking
//! either button pops out a Liquid Glass popup beside the handle, and closes
//! automatically on focus loss, `Esc`, or clicking the button again.

use std::cell::{Cell, RefCell};
use std::sync::Once;
use std::time::{Duration, Instant};

use windows::Foundation::Numerics::Vector2;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_TOPMOST, IDC_ARROW, LoadCursorW, PostMessageW, RegisterClassExW,
    SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetForegroundWindow, SetWindowPos, ShowWindow, WA_INACTIVE, WM_ACTIVATE,
    WM_CLOSE, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use super::apps_panel::AppsPanel;
use super::tray_panel::TrayPanel;
use crate::config::{Config, Rgba};
use crate::events::EventSender;
use crate::layout::{RectF, RectI};
use crate::monitors::MonitorInfo;
use crate::render::device::RenderDevice;
use crate::render::island::IslandVisual;
use crate::render::shoulder::Edge;
use crate::ui::painter::{TextCache, draw_on};

const CLASS_HANDLE: PCWSTR = w!("PixelPerchLeftEdge");
const CLASS_POPUP: PCWSTR = w!("PixelPerchLeftPopup");

const HANDLE_W: f32 = 30.0;
const HANDLE_H: f32 = 84.0;
const APPS_POPUP_SIZE: (f32, f32) = (380.0, 176.0);
const TRAY_POPUP_SIZE: (f32, f32) = (310.0, 148.0);
const POPUP_GAP: f32 = 8.0;
const POPUP_PAD: f32 = 12.0;
const REOPEN_GUARD: Duration = Duration::from_millis(250);
const WM_MOUSELEAVE: u32 = 0x02A3;

const GLYPH_APPS: char = '\u{E71D}';
const GLYPH_CHEVRON_LEFT: char = '\u{E76B}';

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Which {
    Apps,
    Tray,
}

impl Which {
    fn popup_size(self) -> (f32, f32) {
        match self {
            Which::Apps => APPS_POPUP_SIZE,
            Which::Tray => TRAY_POPUP_SIZE,
        }
    }
}

struct Popup {
    hwnd: HWND,
    which: Which,
    visual: IslandVisual,
    size_dip: (f32, f32),
    scale: f32,
}

struct EdgeDock {
    hwnd: HWND,
    visual: IslandVisual,
    rect: RectI,
    mon: MonitorInfo,
    cfg: Config,
    dev: RenderDevice,
    tx: EventSender,
    text: TextCache,
    visible: bool,
    hover: Option<Which>,
    tracking: bool,
    popup: Option<Popup>,
    last_close: Option<(Which, Instant)>,
    apps: AppsPanel,
    tray: TrayPanel,
}

thread_local! {
    static DOCK: RefCell<Option<EdgeDock>> = const { RefCell::new(None) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

fn register_classes() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let Ok(instance) = GetModuleHandleW(None) else { return };
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let wc_handle = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: cursor,
            lpszClassName: CLASS_HANDLE,
            ..Default::default()
        };
        RegisterClassExW(&wc_handle);

        let wc_popup = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: cursor,
            lpszClassName: CLASS_POPUP,
            ..Default::default()
        };
        RegisterClassExW(&wc_popup);
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if BUSY.get() {
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    }
    let res = DOCK.with_borrow_mut(|slot| {
        let Some(dock) = slot.as_mut() else { return None };
        BUSY.set(true);
        let r = dock.route(hwnd, msg, wp, lp);
        BUSY.set(false);
        r
    });
    res.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wp, lp) })
}

fn handle_rect(mon: &MonitorInfo) -> RectI {
    let s = mon.scale;
    let w = (HANDLE_W * s).round() as i32;
    let h = (HANDLE_H * s).round() as i32;
    let top = mon.rect.top + (mon.rect.height() - h) / 2;
    RectI { left: mon.rect.left, top, right: mon.rect.left + w, bottom: top + h }
}

fn popup_rect(handle: RectI, mon: &MonitorInfo, size_dip: (f32, f32)) -> RectI {
    let s = mon.scale;
    let w = (size_dip.0 * s).round() as i32;
    let h = (size_dip.1 * s).round() as i32;
    let gap = (POPUP_GAP * s).round() as i32;
    let margin = (8.0 * s).round() as i32;
    let left = (handle.right + gap).min(mon.rect.right - w - margin).max(mon.rect.left);
    let cy = (handle.top + handle.bottom) / 2;
    let top = (cy - h / 2).clamp(mon.rect.top + margin, (mon.rect.bottom - h - margin).max(mon.rect.top + margin));
    RectI { left, top, right: left + w, bottom: top + h }
}

fn button_rects() -> (RectF, RectF) {
    let mid = HANDLE_H / 2.0;
    let top = RectF { x: 2.0, y: 8.0, w: HANDLE_W - 4.0, h: mid - 10.0 };
    let bot = RectF { x: 2.0, y: mid + 2.0, w: HANDLE_W - 4.0, h: mid - 10.0 };
    (top, bot)
}

fn hit_handle(x: f32, y: f32) -> Option<Which> {
    let (top, bot) = button_rects();
    if top.contains(x, y) {
        Some(Which::Apps)
    } else if bot.contains(x, y) {
        Some(Which::Tray)
    } else {
        None
    }
}

fn dip_from_lp(lp: LPARAM, scale: f32) -> (f32, f32) {
    let x = (lp.0 & 0xFFFF) as i16 as f32 / scale;
    let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
    (x, y)
}

impl EdgeDock {
    fn new(cfg: &Config, dev: &RenderDevice, tx: &EventSender, mon: &MonitorInfo, visible: bool) -> windows::core::Result<Self> {
        register_classes();
        let rect = handle_rect(mon);
        let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
        let hwnd = unsafe {
            CreateWindowExW(ex, CLASS_HANDLE, w!("PixelPerch left edge"), WS_POPUP, rect.left, rect.top, rect.width(), rect.height(), None, None, None, None)?
        };
        let mut visual = IslandVisual::new(dev, hwnd)?;
        let theme = cfg.active_theme().clone();
        visual.set_theme(&theme)?;
        let s = mon.scale;
        let tsize = Vector2 { x: rect.width() as f32, y: rect.height() as f32 };
        visual.set_shape(tsize, Vector2::default(), 12.0 * s, Some(Edge::Left), 8.0 * s, false)?;
        visual.resize_content(dev, tsize.x, tsize.y)?;
        visual.set_visible(visible)?;
        unsafe {
            let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }

        let mut dock = Self {
            hwnd,
            visual,
            rect,
            mon: mon.clone(),
            cfg: cfg.clone(),
            dev: dev.clone(),
            tx: tx.clone(),
            text: TextCache::default(),
            visible,
            hover: None,
            tracking: false,
            popup: None,
            last_close: None,
            apps: AppsPanel::default(),
            tray: TrayPanel::default(),
        };
        dock.draw_handle();
        Ok(dock)
    }

    fn update(&mut self, cfg: &Config, dev: &RenderDevice, tx: &EventSender, mon: &MonitorInfo, visible: bool) {
        self.cfg = cfg.clone();
        self.dev = dev.clone();
        self.tx = tx.clone();
        let next_rect = handle_rect(mon);
        let moved = next_rect != self.rect || (mon.scale - self.mon.scale).abs() > 0.001;
        self.mon = mon.clone();
        self.rect = next_rect;
        if moved {
            unsafe {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), next_rect.left, next_rect.top, next_rect.width(), next_rect.height(), SWP_NOACTIVATE);
            }
            let s = mon.scale;
            let tsize = Vector2 { x: next_rect.width() as f32, y: next_rect.height() as f32 };
            let _ = self.visual.set_shape(tsize, Vector2::default(), 12.0 * s, Some(Edge::Left), 8.0 * s, false);
            let _ = self.visual.resize_content(dev, tsize.x, tsize.y);
        }
        let theme = cfg.active_theme().clone();
        let _ = self.visual.set_theme(&theme);
        if self.visible != visible {
            self.visible = visible;
            let _ = self.visual.set_visible(visible);
            unsafe {
                let _ = ShowWindow(self.hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
            if !visible {
                self.close_popup();
            }
        }
        self.draw_handle();
        if let Some(p) = &mut self.popup {
            let _ = p.visual.set_theme(&theme);
            self.draw_popup();
        }
    }

    fn draw_handle(&self) {
        let theme = self.cfg.active_theme().clone();
        let active = self.popup.as_ref().map(|p| p.which);
        let hover = self.hover;
        let _ = draw_on(self.visual.content_surface(), &self.dev.dwrite, &self.text, &theme, self.mon.scale, |p| {
            let (top, bot) = button_rects();
            for (which, rect, glyph) in [(Which::Apps, top, GLYPH_APPS), (Which::Tray, bot, GLYPH_CHEVRON_LEFT)] {
                let is_active = active == Some(which);
                let is_hover = hover == Some(which);
                if is_active {
                    p.round_rect(rect, 8.0, Rgba(0xFF, 0xFF, 0xFF, 0x24));
                } else if is_hover {
                    p.round_rect(rect, 8.0, Rgba(0xFF, 0xFF, 0xFF, 0x16));
                }
                let col = if is_active { theme.accent } else if is_hover { theme.text } else { theme.subtext };
                p.icon(glyph, rect, 13.0, col);
            }
            p.round_rect(RectF { x: 8.0, y: HANDLE_H / 2.0 - 0.5, w: HANDLE_W - 16.0, h: 1.0 }, 0.5, Rgba(0xFF, 0xFF, 0xFF, 0x1E));
        });
    }

    fn open_popup(&mut self, which: Which) {
        if let Some((last_w, when)) = self.last_close.take()
            && last_w == which
            && when.elapsed() < REOPEN_GUARD
        {
            return;
        }
        if self.popup.as_ref().is_some_and(|p| p.which == which) {
            self.close_popup();
            return;
        }
        self.close_popup();

        let size_dip = which.popup_size();
        let r = popup_rect(self.rect, &self.mon, size_dip);
        let s = self.mon.scale;
        let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP;
        let Ok(hwnd) = (unsafe {
            CreateWindowExW(ex, CLASS_POPUP, w!("PixelPerch popup"), WS_POPUP, r.left, r.top, r.width(), r.height(), None, None, None, None)
        }) else {
            return;
        };
        let Ok(mut visual) = IslandVisual::new(&self.dev, hwnd) else {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        };
        let theme = self.cfg.active_theme().clone();
        let _ = visual.set_theme(&theme);
        let tsize = Vector2 { x: r.width() as f32, y: r.height() as f32 };
        let _ = visual.set_shape(tsize, Vector2::default(), 14.0 * s, None, 0.0, false);
        let _ = visual.resize_content(&self.dev, tsize.x, tsize.y);

        match which {
            Which::Apps => self.apps.refresh(&self.cfg, &self.dev),
            Which::Tray => self.tray.open(&self.dev, &self.tx),
        }

        self.popup = Some(Popup { hwnd, which, visual, size_dip, scale: s });
        self.draw_popup();
        self.draw_handle();
        let origin = Vector2 { x: 0.0, y: tsize.y / 2.0 };
        if let Some(p) = &self.popup {
            let _ = p.visual.pop(origin, true);
        }
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    fn close_popup(&mut self) {
        if let Some(p) = self.popup.take() {
            self.last_close = Some((p.which, Instant::now()));
            drop(p.visual);
            unsafe {
                let _ = DestroyWindow(p.hwnd);
            }
            self.apps.clear_gpu();
            self.tray.clear_gpu();
            self.draw_handle();
        }
    }

    fn draw_popup(&mut self) {
        let Some(p) = &self.popup else { return };
        let theme = self.cfg.active_theme().clone();
        let area = RectF {
            x: POPUP_PAD,
            y: POPUP_PAD,
            w: (p.size_dip.0 - 2.0 * POPUP_PAD).max(1.0),
            h: (p.size_dip.1 - 2.0 * POPUP_PAD).max(1.0),
        };
        let which = p.which;
        let scale = p.scale;
        let _ = draw_on(p.visual.content_surface(), &self.dev.dwrite, &self.text, &theme, scale, |painter| match which {
            Which::Apps => self.apps.draw(painter, area),
            Which::Tray => self.tray.draw(painter, area),
        });
    }

    fn route(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if hwnd == self.hwnd {
            return self.route_handle(msg, lp);
        }
        if self.popup.as_ref().is_some_and(|p| p.hwnd == hwnd) {
            return self.route_popup(msg, wp, lp);
        }
        None
    }

    fn route_handle(&mut self, msg: u32, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_MOUSEMOVE => {
                if !self.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: self.hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    self.tracking = true;
                }
                let (x, y) = dip_from_lp(lp, self.mon.scale);
                let next = hit_handle(x, y);
                if next != self.hover {
                    self.hover = next;
                    self.draw_handle();
                }
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                if self.hover.take().is_some() {
                    self.draw_handle();
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                let (x, y) = dip_from_lp(lp, self.mon.scale);
                if let Some(which) = hit_handle(x, y) {
                    self.open_popup(which);
                }
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    fn route_popup(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let Some(p) = &self.popup else { return None };
        let which = p.which;
        let scale = p.scale;
        match msg {
            WM_ACTIVATE if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE => {
                let _ = unsafe { PostMessageW(Some(p.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                Some(LRESULT(0))
            }
            WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => {
                self.close_popup();
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                self.close_popup();
                Some(LRESULT(0))
            }
            WM_MOUSEMOVE => {
                let (x, y) = dip_from_lp(lp, scale);
                let dirty = match which {
                    Which::Apps => self.apps.pointer_move(x, y),
                    Which::Tray => self.tray.pointer_move(x, y),
                };
                if dirty {
                    self.draw_popup();
                }
                Some(LRESULT(0))
            }
            WM_MOUSEWHEEL => {
                let delta = (wp.0 >> 16) as i16 as i32;
                let dirty = match which {
                    Which::Apps => self.apps.wheel(delta),
                    Which::Tray => self.tray.wheel(delta),
                };
                if dirty {
                    self.draw_popup();
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                let right = msg == WM_RBUTTONUP;
                let (x, y) = dip_from_lp(lp, scale);
                match which {
                    Which::Apps => {
                        let (redraw, close) = self.apps.click(x, y, right, &self.cfg, &self.dev);
                        if close {
                            self.close_popup();
                        } else if redraw {
                            self.draw_popup();
                        }
                    }
                    Which::Tray => {
                        if self.tray.click(x, y, right, &self.dev) {
                            self.draw_popup();
                        }
                    }
                }
                Some(LRESULT(0))
            }
            _ => None,
        }
    }
}

impl Drop for EdgeDock {
    fn drop(&mut self) {
        self.close_popup();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

pub fn sync(cfg: &Config, dev: &RenderDevice, tx: &EventSender, mon: &MonitorInfo, visible: bool) {
    if BUSY.get() {
        return;
    }
    DOCK.with_borrow_mut(|slot| match slot.as_mut() {
        Some(dock) => dock.update(cfg, dev, tx, mon, visible),
        None => match EdgeDock::new(cfg, dev, tx, mon, visible) {
            Ok(dock) => *slot = Some(dock),
            Err(e) => crate::log::debug(&format!("edge_dock: create failed: {e}")),
        },
    });
}

pub fn on_tray_changed() {
    if BUSY.get() {
        return;
    }
    DOCK.with_borrow_mut(|slot| {
        let Some(dock) = slot.as_mut() else { return };
        if dock.popup.as_ref().is_some_and(|p| p.which == Which::Tray) {
            dock.tray.refresh(&dock.dev);
            dock.draw_popup();
        }
    });
}

pub fn shutdown() {
    if BUSY.get() {
        return;
    }
    DOCK.with_borrow_mut(|slot| {
        drop(slot.take());
    });
}
